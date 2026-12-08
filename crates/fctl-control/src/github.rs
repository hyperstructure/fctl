//! GitHub App client: app JWTs, installation tokens, repositories, and
//! the GitHub sign-in that shows what someone may connect of an account.
//!
//! Sessions get installation tokens for their project's repositories, valid
//! for an hour: one that can write (the primary repository and the other
//! writable ones) and one that can only read. Hosts ask for fresh ones
//! through the runner connection.
//!
//! The same client speaks for the app review agents post their reviews as,
//! where the instance has one ([`review_app`]): only its JWT and tokens
//! differ.

use crate::config::GithubConfig;
use crate::crypto;
use crate::error::{AppError, AppResult, internal, not_configured, unavailable};
use base64::Engine;
use fctl_domain::base_branch;
use fctl_domain::github::Seen;
use fctl_domain::repos::{self, ReadScope, TokenPlan};
use fctl_domain::threads;
use fctl_proto::api::GithubRepo;
use fctl_proto::runner::GithubCredential;
use fctl_proto::session::{GithubAccess, RepoRef};
use fctl_proto::{ApiError, ErrorCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use worker::{Fetch, Headers, Method, Request, RequestInit};

const API: &str = "https://api.github.com";
/// Where people sign in to GitHub.
const WEB: &str = "https://github.com";

thread_local! {
    /// app id and owner (lowercase) → the app's installation there, and
    /// when it was found, per isolate.
    static INSTALLATIONS: RefCell<HashMap<String, (Found, i64)>> = RefCell::new(HashMap::new());
    /// installation id → the token the control plane looks pull requests up
    /// with, per isolate, while it has a while left.
    static LOOKUP_TOKENS: RefCell<HashMap<u64, GithubCredential>> = RefCell::new(HashMap::new());
}

/// How long a cached lookup token must still be valid to be used.
const TOKEN_MARGIN_MS: i64 = 5 * 60 * 1000;

pub struct Github<'a> {
    cfg: &'a GithubConfig,
    now: i64,
}

#[derive(Deserialize)]
struct TokenResponse {
    token: String,
    expires_at: String,
}

#[derive(Deserialize)]
struct Installation {
    id: u64,
    account: Option<Account>,
    #[serde(default)]
    repository_selection: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct Account {
    login: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    id: Option<u64>,
}

/// The installation of the GitHub App on a login, and GitHub's id of the
/// account that has the login now.
#[derive(Clone, Copy, Debug)]
pub struct Found {
    pub id: u64,
    pub account_id: Option<u64>,
}

/// An installation of the GitHub App: on which account, and how much of it.
#[derive(Clone, Debug)]
pub struct InstallationInfo {
    pub id: u64,
    /// The account's login, as GitHub spells it.
    pub account: String,
    pub account_id: Option<u64>,
    /// `Organization` or `User`.
    pub account_type: Option<String>,
    /// `all` or `selected`.
    pub repository_selection: Option<String>,
    pub created_at: Option<i64>,
}

impl Installation {
    fn info(self) -> Option<InstallationInfo> {
        let account = self.account?;
        Some(InstallationInfo {
            id: self.id,
            account: account.login,
            account_id: account.id,
            account_type: account.kind,
            repository_selection: self.repository_selection,
            created_at: self.created_at.as_deref().and_then(parse_rfc3339_ms),
        })
    }
}

#[derive(Deserialize)]
struct RepoJson {
    name: String,
    full_name: String,
    private: bool,
    default_branch: Option<String>,
    description: Option<String>,
    pushed_at: Option<String>,
    owner: Account,
}

#[derive(Deserialize)]
struct RepoList {
    repositories: Vec<RepoJson>,
}

/// A repository as someone signed in to GitHub sees it.
#[derive(Deserialize)]
struct SeenJson {
    id: u64,
    name: String,
    #[serde(default)]
    permissions: Option<SeenPermissions>,
}

#[derive(Deserialize)]
struct SeenPermissions {
    #[serde(default)]
    admin: bool,
}

#[derive(Deserialize)]
struct SeenList {
    repositories: Vec<SeenJson>,
}

#[derive(Deserialize)]
struct InstallationList {
    installations: Vec<Installation>,
}

/// Who someone signed in to GitHub as.
#[derive(Clone, Debug, Deserialize)]
pub struct Viewer {
    pub login: String,
    pub id: u64,
}

#[derive(Deserialize)]
struct UserToken {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// A session's tokens (see [`TokenPlan`]).
#[derive(Default)]
pub struct SessionTokens {
    pub write: Option<GithubCredential>,
    pub read: Option<GithubCredential>,
    /// Listed repositories the installation cannot reach, left out of the
    /// tokens.
    pub unreachable: Vec<String>,
    /// Listed repositories the session's workspace may not use, left out
    /// too (`*` for an owner-wide grant).
    pub refused: Vec<String>,
}

pub fn from_config(cfg: &crate::config::Config, now: i64) -> AppResult<Github<'_>> {
    cfg.github
        .as_ref()
        .map(|g| Github { cfg: g, now })
        .ok_or_else(|| not_configured("No GitHub App is configured on this instance"))
}

/// The app review agents post their reviews as where it's installed
/// (`crate::config::Config::github_review`), when the instance has one.
pub fn review_app(cfg: &crate::config::Config, now: i64) -> Option<Github<'_>> {
    cfg.github.as_ref()?;
    cfg.github_review.as_ref().map(|g| Github { cfg: g, now })
}

impl<'a> Github<'a> {
    pub fn default_owner(&self) -> Option<&str> {
        self.cfg.default_owner.as_deref()
    }

    /// The app's slug: its bot is `<slug>[bot]`.
    pub fn slug(&self) -> &str {
        &self.cfg.slug
    }

    /// An app JWT (RS256, valid 9 minutes, backdated 60 s for clock skew).
    async fn app_jwt(&self) -> AppResult<String> {
        let iat = self.now / 1000 - 60;
        let header = crypto::b64url(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = crypto::b64url(
            json!({ "iat": iat, "exp": iat + 540, "iss": self.cfg.app_id })
                .to_string()
                .as_bytes(),
        );
        let signing_input = format!("{header}.{claims}");
        let sig = crypto::rs256_sign(
            &self.cfg.private_key_pem,
            signing_input.as_bytes(),
            self.cfg.key_var,
        )
        .await?;
        Ok(format!("{signing_input}.{}", crypto::b64url(&sig)))
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        auth: &str,
        body: Option<Value>,
    ) -> AppResult<(u16, Value)> {
        let headers = Headers::new();
        headers.set("Authorization", auth)?;
        headers.set("Accept", "application/vnd.github+json")?;
        headers.set("X-GitHub-Api-Version", "2022-11-28")?;
        headers.set("User-Agent", "fctl-control")?;
        let mut init = RequestInit::new();
        init.with_method(method).with_headers(headers);
        if let Some(b) = body {
            init.with_body(Some(b.to_string().into()));
        }
        let req = Request::new_with_init(&format!("{API}{path}"), &init)?;
        let mut res = Fetch::Request(req).send().await?;
        let status = res.status_code();
        let text = res.text().await.unwrap_or_default();
        let value = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok((status, value))
    }

    async fn app_call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> AppResult<(u16, Value)> {
        let jwt = self.app_jwt().await?;
        self.call(method, path, &format!("Bearer {jwt}"), body)
            .await
    }

    /// The installation on an account (organization or user), by its
    /// login, and the id of the account that has the login now. Forbidden
    /// where GitHub says the app isn't installed there; unavailable where
    /// it failed to say.
    pub async fn installation(&self, owner: &str) -> AppResult<Found> {
        let key = format!("{}:{}", self.cfg.app_id, owner.to_lowercase());
        if let Some(found) = INSTALLATIONS.with(|m| {
            m.borrow()
                .get(&key)
                .filter(|(_, at)| self.now - at < 10 * 60 * 1000)
                .map(|(found, _)| *found)
        }) {
            return Ok(found);
        }
        // Another answer than "not found" (a failure, a rate limit) doesn't
        // say the app isn't installed there.
        let mut unanswered_by = None;
        for path in [
            format!("/orgs/{owner}/installation"),
            format!("/users/{owner}/installation"),
        ] {
            let (status, v) = self.app_call(Method::Get, &path, None).await?;
            if status == 200 {
                let inst: Installation = serde_json::from_value(v)?;
                let found = Found {
                    id: inst.id,
                    account_id: inst.account.and_then(|a| a.id),
                };
                INSTALLATIONS.with(|m| m.borrow_mut().insert(key.clone(), (found, self.now)));
                return Ok(found);
            }
            if status != 404 {
                unanswered_by = Some((status, v));
            }
        }
        if let Some((status, v)) = unanswered_by {
            return Err(unanswered(status, &v));
        }
        Err(AppError(ApiError::new(
            ErrorCode::Forbidden,
            format!(
                "The {} GitHub App is not installed on {owner}",
                self.cfg.slug
            ),
        )))
    }

    /// The installation id for an account (organization or user).
    pub async fn installation_id(&self, owner: &str) -> AppResult<u64> {
        Ok(self.installation(owner).await?.id)
    }

    /// An installation by its id, while it exists.
    pub async fn installation_by_id(&self, id: u64) -> AppResult<Option<InstallationInfo>> {
        let (status, v) = self
            .app_call(Method::Get, &format!("/app/installations/{id}"), None)
            .await?;
        match status {
            200 => Ok(serde_json::from_value::<Installation>(v)?.info()),
            404 => Ok(None),
            _ => Err(unavailable("GitHub did not answer")),
        }
    }

    /// Every installation of the app.
    pub async fn installation_list(&self) -> AppResult<Vec<InstallationInfo>> {
        let mut out = Vec::new();
        for page in 1..=10 {
            let (status, v) = self
                .app_call(
                    Method::Get,
                    &format!("/app/installations?per_page=100&page={page}"),
                    None,
                )
                .await?;
            if status != 200 {
                return Err(unavailable("GitHub did not list the app's installations"));
            }
            let list: Vec<Installation> = serde_json::from_value(v)?;
            let n = list.len();
            out.extend(list.into_iter().filter_map(Installation::info));
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }

    /// The installation on `owner`, when the app is installed there.
    pub async fn installation_on(&self, owner: &str) -> AppResult<Option<InstallationInfo>> {
        for path in [
            format!("/orgs/{owner}/installation"),
            format!("/users/{owner}/installation"),
        ] {
            let (status, v) = self.app_call(Method::Get, &path, None).await?;
            if status == 200 {
                let inst: Installation = serde_json::from_value(v)?;
                return Ok(inst.info());
            }
        }
        Ok(None)
    }

    /// The installation on `owner`, when the app is installed there, as
    /// [`Self::installation_on`] finds it, but failing when GitHub doesn't
    /// say.
    pub async fn account_installation(&self, owner: &str) -> AppResult<Option<InstallationInfo>> {
        for path in [
            format!("/orgs/{owner}/installation"),
            format!("/users/{owner}/installation"),
        ] {
            let (status, v) = self.app_call(Method::Get, &path, None).await?;
            match status {
                200 => return Ok(serde_json::from_value::<Installation>(v)?.info()),
                404 => {}
                _ => return Err(unanswered(status, &v)),
            }
        }
        Ok(None)
    }

    /// What keeps fctl from signing in to GitHub as the app, asked once a
    /// call it signed failed: fctl can't sign with its private key, or
    /// GitHub refuses it (401). `None` when GitHub takes it, or doesn't say.
    pub async fn key_problem(&self) -> Option<String> {
        let jwt = match self.app_jwt().await {
            Ok(jwt) => jwt,
            Err(e) if e.0.code == ErrorCode::NotConfigured => return Some(e.0.message),
            Err(_) => return None,
        };
        match self
            .call(Method::Get, "/app", &format!("Bearer {jwt}"), None)
            .await
        {
            Ok((401, v)) => Some(format!(
                "GitHub refused the key in {} ({})",
                self.cfg.key_var,
                v.get("message").and_then(Value::as_str).unwrap_or("401")
            )),
            _ => None,
        }
    }

    /// The webhook events the app is subscribed to (`GET /app`'s
    /// `events`): `None` when GitHub doesn't say.
    pub async fn subscribed(&self) -> AppResult<Option<Vec<String>>> {
        let (status, v) = self.app_call(Method::Get, "/app", None).await?;
        if status != 200 {
            return Ok(None);
        }
        Ok(v.get("events").and_then(Value::as_array).map(|events| {
            events
                .iter()
                .filter_map(|e| e.as_str().map(str::to_owned))
                .collect()
        }))
    }

    /// The installation that reaches `repo`, when the app is installed on
    /// its account with it among the repositories it reaches.
    pub async fn installation_of(&self, repo: &RepoRef) -> AppResult<Option<InstallationInfo>> {
        let (status, v) = self
            .app_call(
                Method::Get,
                &format!("/repos/{}/{}/installation", repo.owner, repo.name),
                None,
            )
            .await?;
        match status {
            200 => Ok(serde_json::from_value::<Installation>(v)?.info()),
            404 => Ok(None),
            _ => Err(unanswered(status, &v)),
        }
    }

    /// The names of the repositories installation `inst` reaches, in
    /// lowercase: `None` when they are more than its first 1,000.
    pub async fn reached_names(&self, inst: u64) -> AppResult<Option<HashSet<String>>> {
        #[derive(Deserialize)]
        struct Named {
            name: String,
        }
        #[derive(Deserialize)]
        struct NamedList {
            repositories: Vec<Named>,
        }
        let token = self.installation_token(inst, None, None).await?;
        let mut out = HashSet::new();
        for page in 1..=10 {
            let (status, v) = self
                .call(
                    Method::Get,
                    &format!("/installation/repositories?per_page=100&page={page}"),
                    &format!("token {}", token.token),
                    None,
                )
                .await?;
            if status != 200 {
                self.revoke_installation_token(&token).await;
                return Err(unavailable(
                    "GitHub did not list the installation's repositories",
                ));
            }
            let list: NamedList = serde_json::from_value(v)?;
            let n = list.repositories.len();
            out.extend(list.repositories.into_iter().map(|r| r.name.to_lowercase()));
            if n < 100 {
                self.revoke_installation_token(&token).await;
                return Ok(Some(out));
            }
        }
        self.revoke_installation_token(&token).await;
        Ok(None)
    }

    /// The repositories an installation reaches.
    pub async fn repos_of(&self, inst: u64) -> AppResult<Vec<GithubRepo>> {
        let token = self.installation_token(inst, None, None).await?;
        let mut out = Vec::new();
        for page in 1..=10 {
            let (status, v) = self
                .call(
                    Method::Get,
                    &format!("/installation/repositories?per_page=100&page={page}"),
                    &format!("token {}", token.token),
                    None,
                )
                .await?;
            if status != 200 {
                break;
            }
            let list: RepoList = serde_json::from_value(v)?;
            let n = list.repositories.len();
            out.extend(list.repositories.into_iter().map(to_repo));
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }

    /// The repositories an installation reaches, by id: none when they are
    /// more than its first 3,000, which offer nobody every repository
    /// (`fctl_domain::github::offer`).
    pub async fn reached(&self, inst: u64) -> AppResult<Vec<u64>> {
        #[derive(Deserialize)]
        struct Reached {
            id: u64,
        }
        #[derive(Deserialize)]
        struct ReachedList {
            repositories: Vec<Reached>,
        }
        let token = self.installation_token(inst, None, None).await?;
        let mut out = Vec::new();
        for page in 1..=30 {
            let (status, v) = self
                .call(
                    Method::Get,
                    &format!("/installation/repositories?per_page=100&page={page}"),
                    &format!("token {}", token.token),
                    None,
                )
                .await?;
            if status != 200 {
                return Err(unavailable(
                    "GitHub did not list the installation's repositories",
                ));
            }
            let list: ReachedList = serde_json::from_value(v)?;
            let n = list.repositories.len();
            out.extend(list.repositories.into_iter().map(|r| r.id));
            if n < 100 {
                return Ok(out);
            }
        }
        Ok(Vec::new())
    }

    // ───────────────────────── signing in to GitHub ─────────────────────────

    /// The app's OAuth client.
    fn client(&self) -> AppResult<(&str, &str)> {
        self.cfg.client().ok_or_else(|| {
            not_configured("Connecting GitHub accounts takes the GitHub App's client ID and secret")
        })
    }

    /// Where people sign in to GitHub with the app, which sends them back
    /// to `redirect_uri` with a code and `state` (PKCE: `challenge`).
    pub fn authorize_url(
        &self,
        redirect_uri: &str,
        state: &str,
        challenge: &str,
    ) -> AppResult<String> {
        let (client_id, _) = self.client()?;
        let mut url = url::Url::parse(&format!("{WEB}/login/oauth/authorize"))
            .map_err(crate::error::internal)?;
        url.query_pairs_mut()
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("state", state)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("allow_signup", "false");
        Ok(url.into())
    }

    /// Trades the code GitHub sent back for a user access token, which
    /// acts as the person within the app's permissions; `None` when GitHub
    /// refuses the code. fctl uses it once and revokes it ([`Self::revoke`]).
    pub async fn exchange(
        &self,
        code: &str,
        redirect_uri: &str,
        verifier: &str,
    ) -> AppResult<Option<String>> {
        let (client_id, client_secret) = self.client()?;
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", client_id)
            .append_pair("client_secret", client_secret)
            .append_pair("code", code)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("code_verifier", verifier)
            .finish();
        let headers = Headers::new();
        headers.set("Accept", "application/json")?;
        headers.set("Content-Type", "application/x-www-form-urlencoded")?;
        headers.set("User-Agent", "fctl-control")?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(form.into()));
        let req = Request::new_with_init(&format!("{WEB}/login/oauth/access_token"), &init)?;
        let mut res = Fetch::Request(req).send().await?;
        let status = res.status_code();
        let text = res.text().await.unwrap_or_default();
        // GitHub answers a refused code with 200 and an error.
        let answer: Option<UserToken> = serde_json::from_str(&text).ok();
        match answer {
            Some(UserToken {
                access_token: Some(token),
                ..
            }) if status == 200 => Ok(Some(token)),
            other => {
                worker::console_error!(
                    "GitHub refused a sign-in code: {status} {}",
                    other.and_then(|t| t.error).unwrap_or_default()
                );
                Ok(None)
            }
        }
    }

    /// Who a user access token is for.
    pub async fn viewer(&self, token: &str) -> AppResult<Viewer> {
        let (status, v) = self
            .call(Method::Get, "/user", &format!("Bearer {token}"), None)
            .await?;
        if status != 200 {
            return Err(unavailable("GitHub did not say who signed in"));
        }
        Ok(serde_json::from_value(v)?)
    }

    /// The installations of the app that the person a user access token is
    /// for can see: those on their own account, and those that reach a
    /// repository they can see. Nobody learns from it where else the app
    /// is installed.
    pub async fn user_installations(&self, token: &str) -> AppResult<Vec<InstallationInfo>> {
        let mut out = Vec::new();
        for page in 1..=10 {
            let (status, v) = self
                .call(
                    Method::Get,
                    &format!("/user/installations?per_page=100&page={page}"),
                    &format!("Bearer {token}"),
                    None,
                )
                .await?;
            if status != 200 {
                return Err(unavailable(
                    "GitHub did not list the installations you can see",
                ));
            }
            let list: InstallationList = serde_json::from_value(v)?;
            let n = list.installations.len();
            out.extend(
                list.installations
                    .into_iter()
                    .filter_map(Installation::info),
            );
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }

    /// The repositories of installation `inst` that the person a user
    /// access token is for can see, and whether they are an admin of each:
    /// none when they can't see the installation.
    pub async fn seen(&self, token: &str, inst: u64) -> AppResult<Vec<Seen>> {
        let mut out = Vec::new();
        for page in 1..=30 {
            let (status, v) = self
                .call(
                    Method::Get,
                    &format!("/user/installations/{inst}/repositories?per_page=100&page={page}"),
                    &format!("Bearer {token}"),
                    None,
                )
                .await?;
            if status == 404 {
                break;
            }
            if status != 200 {
                return Err(unavailable(
                    "GitHub did not list the repositories you can see there",
                ));
            }
            let list: SeenList = serde_json::from_value(v)?;
            let n = list.repositories.len();
            out.extend(list.repositories.into_iter().map(|r| Seen {
                id: r.id,
                name: r.name,
                admin: r.permissions.is_some_and(|p| p.admin),
            }));
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }

    /// Revokes a user access token: fctl keeps none.
    pub async fn revoke(&self, token: &str) -> AppResult<()> {
        let (client_id, client_secret) = self.client()?;
        let basic = base64::engine::general_purpose::STANDARD
            .encode(format!("{client_id}:{client_secret}"));
        let (status, _) = self
            .call(
                Method::Delete,
                &format!("/applications/{client_id}/token"),
                &format!("Basic {basic}"),
                Some(json!({ "access_token": token })),
            )
            .await?;
        if status != 204 {
            worker::console_error!("revoking a GitHub sign-in: {status}");
        }
        Ok(())
    }

    /// Asks for a token; GitHub's refusal comes back as `Ok(Err((status, message)))`.
    async fn mint(
        &self,
        installation_id: u64,
        repos: Option<&[&str]>,
        permissions: Option<Value>,
    ) -> AppResult<Result<GithubCredential, (u16, String)>> {
        let mut body = serde_json::Map::new();
        if let Some(r) = repos {
            body.insert("repositories".into(), json!(r));
        }
        if let Some(p) = permissions {
            body.insert("permissions".into(), p);
        }
        let (status, v) = self
            .app_call(
                Method::Post,
                &format!("/app/installations/{installation_id}/access_tokens"),
                Some(Value::Object(body)),
            )
            .await?;
        if status != 201 {
            let msg = v
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_owned();
            worker::console_error!("installation token failed: {status} {msg}");
            return Ok(Err((status, msg)));
        }
        let t: TokenResponse = serde_json::from_value(v)?;
        let expires_at = parse_rfc3339_ms(&t.expires_at).unwrap_or(self.now + 55 * 60 * 1000);
        Ok(Ok(GithubCredential {
            token: t.token,
            expires_at,
        }))
    }

    /// A token for one installation, optionally narrowed to repositories and permissions.
    pub async fn installation_token(
        &self,
        installation_id: u64,
        repos: Option<&[&str]>,
        permissions: Option<Value>,
    ) -> AppResult<GithubCredential> {
        self.mint(installation_id, repos, permissions)
            .await?
            .map_err(|(_, msg)| refused(&msg))
    }

    /// Tokens for a session's repositories, whose agent may do `access` on
    /// GitHub in those it may write to. A listed repository the
    /// installation cannot reach (it left the installation, was renamed or
    /// deleted) is left out and reported, so one stale entry does not stop
    /// every session; the caller decides about the primary repository.
    pub async fn session_tokens(
        &self,
        inst: u64,
        plan: &TokenPlan,
        access: GithubAccess,
        issues: fctl_domain::tickets::IssueTokens,
    ) -> AppResult<SessionTokens> {
        let mut listed = plan.write.clone();
        if let ReadScope::Repos(names) = &plan.read {
            listed.extend(names.iter().cloned());
        }
        let mut reach = Reach {
            listed,
            reachable: None,
            unreachable: Vec::new(),
        };
        let write = self
            .listed_token(
                inst,
                &plan.write,
                repos::permissions(access, issues.write),
                &mut reach,
            )
            .await?;
        let read = match &plan.read {
            ReadScope::None => None,
            ReadScope::All => Some(
                self.installation_token(inst, None, Some(repos::read_permissions(issues.read)))
                    .await?,
            ),
            ReadScope::Repos(names) => {
                self.listed_token(
                    inst,
                    names,
                    repos::read_permissions(issues.read),
                    &mut reach,
                )
                .await?
            }
        };
        Ok(SessionTokens {
            write,
            read,
            unreachable: reach.unreachable,
            refused: Vec::new(),
        })
    }

    /// A token for `names`, without the ones the installation cannot reach.
    async fn listed_token(
        &self,
        inst: u64,
        names: &[String],
        permissions: Value,
        reach: &mut Reach,
    ) -> AppResult<Option<GithubCredential>> {
        if names.is_empty() {
            return Ok(None);
        }
        let all: Vec<&str> = names.iter().map(String::as_str).collect();
        let msg = match self
            .mint(inst, Some(&all), Some(permissions.clone()))
            .await?
        {
            Ok(token) => return Ok(Some(token)),
            // "There is at least one repository that does not exist or is
            // not accessible to the parent installation."
            Err((422, msg)) => msg,
            Err((_, msg)) => return Err(refused(&msg)),
        };
        let reachable = match &reach.reachable {
            Some(r) => r,
            None => reach
                .reachable
                .insert(self.reachable(inst, &reach.listed).await?),
        };
        let (keep, gone): (Vec<&str>, Vec<&str>) = all
            .iter()
            .partition(|n| reachable.contains(&n.to_lowercase()));
        if gone.is_empty() {
            return Err(refused(&msg));
        }
        reach
            .unreachable
            .extend(gone.iter().map(|n| (*n).to_owned()));
        if keep.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            self.installation_token(inst, Some(&keep), Some(permissions))
                .await?,
        ))
    }

    /// Which of `names` (on the installation's account) the installation can
    /// reach, lowercase.
    async fn reachable(&self, inst: u64, names: &[String]) -> AppResult<HashSet<String>> {
        let wanted: HashSet<String> = names.iter().map(|n| n.to_lowercase()).collect();
        let token = self.installation_token(inst, None, None).await?;
        let mut found = HashSet::new();
        for page in 1..=30 {
            let (status, v) = self
                .call(
                    Method::Get,
                    &format!("/installation/repositories?per_page=100&page={page}"),
                    &format!("token {}", token.token),
                    None,
                )
                .await?;
            if status != 200 {
                return Err(unavailable(
                    "GitHub did not list the installation's repositories",
                ));
            }
            let list: RepoList = serde_json::from_value(v)?;
            let n = list.repositories.len();
            found.extend(
                list.repositories
                    .into_iter()
                    .map(|r| r.name.to_lowercase())
                    .filter(|name| wanted.contains(name)),
            );
            if n < 100 || found.len() == wanted.len() {
                break;
            }
        }
        Ok(found)
    }

    /// A token of installation `inst` for the control plane's own lookups,
    /// minted once while it stays valid.
    async fn lookup_token(&self, inst: u64) -> AppResult<String> {
        let cached = LOOKUP_TOKENS.with(|m| {
            m.borrow()
                .get(&inst)
                .filter(|t| t.expires_at - self.now > TOKEN_MARGIN_MS)
                .map(|t| t.token.clone())
        });
        if let Some(token) = cached {
            return Ok(token);
        }
        let fresh = self.installation_token(inst, None, None).await?;
        let token = fresh.token.clone();
        LOOKUP_TOKENS.with(|m| m.borrow_mut().insert(inst, fresh));
        Ok(token)
    }

    /// Looks pull requests up, one to `fctl_domain::webhooks::MAX_LOOKUP`
    /// of one account, with one query (`fctl_domain::webhooks::query`) that
    /// asks `fields` of each, through installation `inst`, or else the one
    /// on that account, and returns GitHub's answer, or `None` when GitHub
    /// gave up on it, as it does on a query that takes more than ten seconds
    /// (502 or 504): asking about fewer at once may get an answer
    /// (`fctl_domain::webhooks::fewer`). Fails when GitHub gives no answer
    /// otherwise: it refused or failed, or the installation's rate limit ran
    /// out.
    pub async fn pull_requests(
        &self,
        inst: Option<u64>,
        prs: &[(RepoRef, u64)],
        fields: fctl_domain::webhooks::Fields,
    ) -> AppResult<Option<Value>> {
        let Some((repo, number)) = prs.first() else {
            return Err(internal("no pull requests to look up"));
        };
        let which = match prs.len() {
            1 => format!("{}#{number}", repo.full_name()),
            n => format!("{}#{number} and {} more", repo.full_name(), n - 1),
        };
        let inst = match inst {
            Some(i) => i,
            None => self.installation_id(&repo.owner).await?,
        };
        let token = self.lookup_token(inst).await?;
        let (status, answer) = self
            .call(
                Method::Post,
                "/graphql",
                &format!("token {token}"),
                Some(fctl_domain::webhooks::query(prs, fields)),
            )
            .await?;
        if status == 401 {
            LOOKUP_TOKENS.with(|m| m.borrow_mut().remove(&inst));
        }
        if status != 200 {
            worker::console_error!("looking up {which}: GitHub answered {status}");
            if matches!(status, 502 | 504) {
                return Ok(None);
            }
            return Err(unavailable("GitHub did not answer"));
        }
        // NOT_FOUND names a pull request or repository GitHub doesn't have.
        if let Some(errors) = answer.get("errors") {
            worker::console_error!("looking up {which}: {errors}");
        }
        if answer.get("data").is_none_or(Value::is_null) {
            return Err(unavailable("GitHub did not answer"));
        }
        Ok(Some(answer))
    }

    /// A GraphQL query through installation `inst`, with the token the
    /// control plane looks things up with: GitHub's answer, which may hold
    /// `errors`.
    pub async fn lookup(&self, inst: u64, body: Value) -> AppResult<Value> {
        let token = self.lookup_token(inst).await?;
        let (status, answer) = self
            .call(
                Method::Post,
                "/graphql",
                &format!("token {token}"),
                Some(body),
            )
            .await?;
        if status == 401 {
            LOOKUP_TOKENS.with(|m| m.borrow_mut().remove(&inst));
        }
        if status != 200 {
            worker::console_error!("a GraphQL lookup: GitHub answered {status}");
            return Err(unavailable("GitHub did not answer"));
        }
        if let Some(errors) = answer.get("errors") {
            worker::console_error!("a GraphQL lookup: {errors}");
        }
        Ok(answer)
    }

    /// The GitHub App whose slug is `slug`, as installation `inst` sees it
    /// (`GET /apps/{slug}`): `None` where GitHub shows it none, as it shows
    /// no other account's private apps.
    pub async fn app(&self, inst: u64, slug: &str) -> AppResult<Option<Value>> {
        let token = self.lookup_token(inst).await?;
        let (status, answer) = self
            .call(
                Method::Get,
                &format!("/apps/{slug}"),
                &format!("token {token}"),
                None,
            )
            .await?;
        if status == 401 {
            LOOKUP_TOKENS.with(|m| m.borrow_mut().remove(&inst));
        }
        match status {
            200 => Ok(Some(answer)),
            404 => Ok(None),
            _ => {
                worker::console_error!("looking up the app {slug}: GitHub answered {status}");
                Err(unavailable("GitHub did not answer"))
            }
        }
    }

    /// Review thread `id`, as installation `inst` sees it: the pull
    /// request it is on, and whether it is resolved. `None` when GitHub has
    /// no thread by that id there.
    pub async fn review_thread(&self, inst: u64, id: &str) -> AppResult<Option<threads::Found>> {
        let token = self.lookup_token(inst).await?;
        let (status, answer) = self
            .call(
                Method::Post,
                "/graphql",
                &format!("token {token}"),
                Some(threads::lookup(id)),
            )
            .await?;
        if status == 401 {
            LOOKUP_TOKENS.with(|m| m.borrow_mut().remove(&inst));
        }
        if status != 200 {
            worker::console_error!("looking up a review thread: GitHub answered {status}");
            return Err(unavailable("GitHub did not answer"));
        }
        Ok(threads::found(&answer))
    }

    /// Resolves review thread `id` of `repo`, or opens it again, and says
    /// whether it is resolved now. GitHub asks for a token that may write
    /// `repo`'s contents, which could push: this one is for `repo` alone,
    /// does this alone and is revoked after it, and never leaves the
    /// control plane.
    pub async fn resolve_thread(
        &self,
        inst: u64,
        repo: &RepoRef,
        id: &str,
        unresolve: bool,
    ) -> AppResult<bool> {
        let token = self
            .installation_token(
                inst,
                Some(&[repo.name.as_str()]),
                Some(repos::resolve_permissions()),
            )
            .await?;
        let auth = format!("token {}", token.token);
        let answer = self
            .call(
                Method::Post,
                "/graphql",
                &auth,
                Some(threads::resolve(id, unresolve)),
            )
            .await;
        // An hour left on it, which nothing needs.
        if let Err(e) = self
            .call(Method::Delete, "/installation/token", &auth, None)
            .await
        {
            worker::console_error!("revoking a token: {}", e.0.message);
        }
        let (status, answer) = answer?;
        if status != 200 {
            worker::console_error!("resolving a review thread: GitHub answered {status}");
            return Err(unavailable("GitHub did not answer"));
        }
        threads::resolved(&answer).map_err(|message| {
            AppError(ApiError::new(
                ErrorCode::Forbidden,
                format!("GitHub didn't change the review thread: {message}"),
            ))
        })
    }

    // ───────────────────────────── reviews ─────────────────────────────

    /// A token for a review's repository alone, which posts its review,
    /// edits fctl's earlier findings, adds its reaction and writes its
    /// check. `Ok((token, None))`; without checks when the installation
    /// hasn't granted the app to write them, with why. It never leaves the
    /// control plane: revoke it with [`Self::revoke_installation_token`].
    pub async fn review_token(
        &self,
        inst: u64,
        repo: &RepoRef,
    ) -> AppResult<(GithubCredential, Option<String>)> {
        self.try_review_token(inst, repo)
            .await?
            .map_err(|(_, msg)| refused(&msg))
    }

    /// [`Self::review_token`], with GitHub's refusal as
    /// `Ok(Err((status, message)))`: 404 for an installation that is gone,
    /// 403 for a suspended one, 422 for one that doesn't reach `repo`.
    pub async fn try_review_token(
        &self,
        inst: u64,
        repo: &RepoRef,
    ) -> AppResult<Result<(GithubCredential, Option<String>), (u16, String)>> {
        let names = [repo.name.as_str()];
        match self
            .mint(inst, Some(&names), Some(repos::review_permissions(true)))
            .await?
        {
            Ok(token) => return Ok(Ok((token, None))),
            // "The permissions requested are not granted to this installation."
            Err((422, _)) => {}
            Err(refusal) => return Ok(Err(refusal)),
        }
        let token = match self
            .mint(inst, Some(&names), Some(repos::review_permissions(false)))
            .await?
        {
            Ok(token) => token,
            Err(refusal) => return Ok(Err(refusal)),
        };
        Ok(Ok((
            token,
            Some(format!(
                "The {} GitHub App can't write checks on {}: its installation there needs the Checks permission (read and write), which the app's owners add and the account accepts.",
                self.cfg.slug, repo.owner
            )),
        )))
    }

    /// Revokes an installation token the control plane minted for itself.
    pub async fn revoke_installation_token(&self, token: &GithubCredential) {
        let auth = format!("token {}", token.token);
        match self
            .call(Method::Delete, "/installation/token", &auth, None)
            .await
        {
            Ok((204, _)) => {}
            Ok((status, _)) => worker::console_error!("revoking a token: GitHub answered {status}"),
            Err(e) => worker::console_error!("revoking a token: {}", e.0.message),
        }
    }

    /// A REST call with `token`: GitHub's status and answer.
    pub async fn with_token(
        &self,
        token: &GithubCredential,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> AppResult<(u16, Value)> {
        self.call(method, path, &format!("token {}", token.token), body)
            .await
    }

    /// A GraphQL query or mutation with `token`: GitHub's answer, which may
    /// hold `errors`. Fails when GitHub gives no answer.
    pub async fn graphql(&self, token: &GithubCredential, body: Value) -> AppResult<Value> {
        let (status, answer) = self
            .with_token(token, Method::Post, "/graphql", Some(body))
            .await?;
        if status != 200 {
            worker::console_error!("GitHub's GraphQL API answered {status}");
            return Err(unavailable("GitHub did not answer"));
        }
        if let Some(errors) = answer.get("errors") {
            worker::console_error!("GitHub's GraphQL API: {errors}");
        }
        Ok(answer)
    }

    /// Creates a review's check on its commit: its id, or why GitHub
    /// refused.
    pub async fn create_check(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        body: Value,
    ) -> AppResult<Result<u64, String>> {
        let (status, v) = self
            .with_token(
                token,
                Method::Post,
                &format!("/repos/{}/{}/check-runs", repo.owner, repo.name),
                Some(body),
            )
            .await?;
        Ok(match v.get("id").and_then(Value::as_u64) {
            Some(id) if status == 201 => Ok(id),
            _ => Err(github_message(status, &v)),
        })
    }

    /// Changes a review's check. GitHub's status and why it refused.
    pub async fn update_check(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        id: u64,
        body: Value,
    ) -> AppResult<Result<(), (u16, String)>> {
        let (status, v) = self
            .with_token(
                token,
                Method::Patch,
                &format!("/repos/{}/{}/check-runs/{id}", repo.owner, repo.name),
                Some(body),
            )
            .await?;
        Ok(if status == 200 {
            Ok(())
        } else {
            Err((status, github_message(status, &v)))
        })
    }

    /// The check named `name` on commit `sha` of `repo` that one of the
    /// apps `apps` created with `external_id`: its id and that app, where
    /// GitHub has one, for a check whose id the control plane didn't keep
    /// as it created it. Any app's token reads them all. GitHub's status
    /// and why it refused otherwise.
    pub async fn find_check<'b>(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        sha: &str,
        name: &str,
        external_id: &str,
        apps: &[&'b str],
    ) -> AppResult<Result<Option<(u64, &'b str)>, (u16, String)>> {
        let name: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
        let (status, v) = self
            .with_token(
                token,
                Method::Get,
                &format!(
                    "/repos/{}/{}/commits/{sha}/check-runs?check_name={name}&filter=all&per_page=100",
                    repo.owner, repo.name
                ),
                None,
            )
            .await?;
        if status != 200 {
            return Ok(Err((status, github_message(status, &v))));
        }
        Ok(Ok(fctl_domain::reviews::found_check(&v, apps, external_id)))
    }

    /// Reacts to a pull request (`eyes`: a review picked it up). GitHub
    /// keeps one reaction of each kind per account, so doing it again
    /// changes nothing.
    pub async fn react(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        number: u64,
        content: &str,
    ) -> AppResult<Result<(), String>> {
        let (status, v) = self
            .with_token(
                token,
                Method::Post,
                &format!(
                    "/repos/{}/{}/issues/{number}/reactions",
                    repo.owner, repo.name
                ),
                Some(json!({ "content": content })),
            )
            .await?;
        Ok(if status == 200 || status == 201 {
            Ok(())
        } else {
            Err(github_message(status, &v))
        })
    }

    /// The files a pull request changes, each with its patch (`None` where
    /// GitHub shows none: binary or huge files), up to GitHub's 3,000.
    pub async fn pull_files(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        number: u64,
    ) -> AppResult<std::collections::BTreeMap<String, Option<String>>> {
        let mut files = std::collections::BTreeMap::new();
        for page in 1..=30 {
            let (status, v) = self
                .with_token(
                    token,
                    Method::Get,
                    &format!(
                        "/repos/{}/{}/pulls/{number}/files?per_page=100&page={page}",
                        repo.owner, repo.name
                    ),
                    None,
                )
                .await?;
            if status != 200 {
                return Err(unavailable(&format!(
                    "GitHub didn't list the pull request's files: {}",
                    github_message(status, &v)
                )));
            }
            let list = v.as_array().cloned().unwrap_or_default();
            for f in &list {
                if let Some(path) = f.get("filename").and_then(Value::as_str) {
                    files.insert(
                        path.to_owned(),
                        f.get("patch").and_then(Value::as_str).map(str::to_owned),
                    );
                }
            }
            if list.len() < 100 {
                break;
            }
        }
        Ok(files)
    }

    /// Comments on a pull request (a review's summary): the comment's id
    /// and page, or GitHub's status and why it refused.
    pub async fn comment(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        number: u64,
        body: &str,
    ) -> AppResult<Result<(u64, String), (u16, String)>> {
        let (status, v) = self
            .with_token(
                token,
                Method::Post,
                &format!(
                    "/repos/{}/{}/issues/{number}/comments",
                    repo.owner, repo.name
                ),
                Some(json!({ "body": body })),
            )
            .await?;
        let id = v.get("id").and_then(Value::as_u64);
        let url = v.get("html_url").and_then(Value::as_str);
        Ok(match (id, url) {
            (Some(id), Some(url)) if status == 201 => Ok((id, url.to_owned())),
            _ => Err((status, github_message(status, &v))),
        })
    }

    /// Changes the text of a comment on a pull request. Says why GitHub
    /// refused.
    pub async fn edit_comment(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        id: u64,
        body: &str,
    ) -> AppResult<Result<(), String>> {
        let (status, v) = self
            .with_token(
                token,
                Method::Patch,
                &format!("/repos/{}/{}/issues/comments/{id}", repo.owner, repo.name),
                Some(json!({ "body": body })),
            )
            .await?;
        Ok(if status == 200 {
            Ok(())
        } else {
            Err(github_message(status, &v))
        })
    }

    /// Deletes a comment on a pull request. Says why GitHub refused.
    pub async fn delete_comment(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        id: u64,
    ) -> AppResult<Result<(), String>> {
        let (status, v) = self
            .with_token(
                token,
                Method::Delete,
                &format!("/repos/{}/{}/issues/comments/{id}", repo.owner, repo.name),
                None,
            )
            .await?;
        Ok(if status == 204 || status == 404 {
            Ok(())
        } else {
            Err(github_message(status, &v))
        })
    }

    /// Posts a review (`fctl_domain::reviews::review_request`): its page
    /// and its id, or GitHub's status and why it refused.
    pub async fn post_review(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        number: u64,
        body: Value,
    ) -> AppResult<Result<(String, Option<u64>), (u16, String)>> {
        let (status, v) = self
            .with_token(
                token,
                Method::Post,
                &format!("/repos/{}/{}/pulls/{number}/reviews", repo.owner, repo.name),
                Some(body),
            )
            .await?;
        Ok(match v.get("html_url").and_then(Value::as_str) {
            Some(url) if status == 200 => Ok((url.to_owned(), v.get("id").and_then(Value::as_u64))),
            _ => Err((status, github_message(status, &v))),
        })
    }

    /// The comments of review `id` on lines of the pull request, as GitHub
    /// lists them (`fctl_domain::reviews::spots` reads them), or why it
    /// didn't. A review of fctl's has at most 25.
    pub async fn review_comments(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        number: u64,
        id: u64,
    ) -> AppResult<Result<Value, String>> {
        let (status, v) = self
            .with_token(
                token,
                Method::Get,
                &format!(
                    "/repos/{}/{}/pulls/{number}/reviews/{id}/comments?per_page=100",
                    repo.owner, repo.name
                ),
                None,
            )
            .await?;
        Ok(if status == 200 {
            Ok(v)
        } else {
            Err(github_message(status, &v))
        })
    }

    /// A pull request as GitHub has it now, its description and how much
    /// it changes among it (`fctl_domain::reviews::description` reads
    /// them), or GitHub's status and why it didn't say.
    pub async fn pull_request(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        number: u64,
    ) -> AppResult<Result<Value, (u16, String)>> {
        let (status, v) = self
            .with_token(
                token,
                Method::Get,
                &format!("/repos/{}/{}/pulls/{number}", repo.owner, repo.name),
                None,
            )
            .await?;
        Ok(if status == 200 {
            Ok(v)
        } else {
            Err((status, github_message(status, &v)))
        })
    }

    /// Replaces a pull request's description. GitHub's status and why it
    /// refused.
    pub async fn edit_description(
        &self,
        token: &GithubCredential,
        repo: &RepoRef,
        number: u64,
        body: &str,
    ) -> AppResult<Result<(), (u16, String)>> {
        let (status, v) = self
            .with_token(
                token,
                Method::Patch,
                &format!("/repos/{}/{}/pulls/{number}", repo.owner, repo.name),
                Some(json!({ "body": body })),
            )
            .await?;
        Ok(if status == 200 {
            Ok(())
        } else {
            Err((status, github_message(status, &v)))
        })
    }

    /// Resolves review threads of `repo`, with one token that can write its
    /// contents, as GitHub asks, which does this alone, never leaves the
    /// control plane and is revoked after. Each thread's result, in order.
    pub async fn resolve_threads(
        &self,
        inst: u64,
        repo: &RepoRef,
        ids: &[String],
    ) -> AppResult<Vec<Result<bool, String>>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let token = self
            .installation_token(
                inst,
                Some(&[repo.name.as_str()]),
                Some(repos::resolve_permissions()),
            )
            .await?;
        let mut results = Vec::with_capacity(ids.len());
        for id in ids {
            let r = match self.graphql(&token, threads::resolve(id, false)).await {
                Ok(answer) => threads::resolved(&answer),
                Err(e) => Err(e.0.message),
            };
            results.push(r);
        }
        self.revoke_installation_token(&token).await;
        Ok(results)
    }

    // ───────────────────────────── follow-ups ─────────────────────────────

    /// What GitHub says of `login`'s permission on `repo`
    /// (`fctl_domain::follow_ups::can_write` reads it), through
    /// installation `inst`, or why it says nothing.
    pub async fn permission(
        &self,
        inst: u64,
        repo: &RepoRef,
        login: &str,
    ) -> AppResult<Result<Value, String>> {
        // Letters, digits and hyphens, and an underscore before an
        // enterprise's shortcode (`ada_acme`, an Enterprise Managed User).
        if login.is_empty()
            || !login
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Ok(Err(format!("{login:?} isn't a person's GitHub login")));
        }
        self.looked_up(
            inst,
            &format!(
                "/repos/{}/{}/collaborators/{login}/permission",
                repo.owner, repo.name
            ),
        )
        .await
    }

    /// The comments on lines of review `id` of `repo`'s pull request
    /// `number` (`fctl_domain::follow_ups::review_comments` reads them),
    /// through installation `inst`, or why GitHub listed none.
    pub async fn review_comments_of(
        &self,
        inst: u64,
        repo: &RepoRef,
        number: u64,
        id: u64,
    ) -> AppResult<Result<Value, String>> {
        self.looked_up(
            inst,
            &format!(
                "/repos/{}/{}/pulls/{number}/reviews/{id}/comments?per_page=100",
                repo.owner, repo.name
            ),
        )
        .await
    }

    /// A REST read through installation `inst`, with the token the control
    /// plane looks things up with: GitHub's answer, or why it refused.
    async fn looked_up(&self, inst: u64, path: &str) -> AppResult<Result<Value, String>> {
        let token = self.lookup_token(inst).await?;
        let (status, v) = self
            .call(Method::Get, path, &format!("token {token}"), None)
            .await?;
        if status == 401 {
            LOOKUP_TOKENS.with(|m| m.borrow_mut().remove(&inst));
        }
        Ok(if status == 200 {
            Ok(v)
        } else {
            Err(github_message(status, &v))
        })
    }

    /// Reacts to a comment or review (`node`, its node id) with `content`
    /// (`EYES`: fctl passed it on), with a token for `repo` alone that may
    /// write its issues and pull requests, revoked after, which never
    /// leaves the control plane. GitHub keeps one reaction of each kind per
    /// account, so doing it again changes nothing. Says why GitHub refused.
    pub async fn react_to(
        &self,
        inst: u64,
        repo: &RepoRef,
        node: &str,
        content: &str,
    ) -> AppResult<Result<(), String>> {
        let token = self
            .installation_token(
                inst,
                Some(&[repo.name.as_str()]),
                Some(repos::reaction_permissions()),
            )
            .await?;
        let answer = self
            .graphql(
                &token,
                json!({
                    "query": "mutation($id: ID!, $content: ReactionContent!) { addReaction(input: { subjectId: $id, content: $content }) { reaction { content } } }",
                    "variables": { "id": node, "content": content },
                }),
            )
            .await;
        self.revoke_installation_token(&token).await;
        let answer = answer?;
        Ok(
            match answer
                .pointer("/data/addReaction/reaction")
                .filter(|r| !r.is_null())
            {
                Some(_) => Ok(()),
                None => Err(answer
                    .pointer("/errors/0/message")
                    .and_then(Value::as_str)
                    .unwrap_or("GitHub added no reaction")
                    .to_owned()),
            },
        )
    }

    async fn installation_call(
        &self,
        owner: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> AppResult<(u16, Value)> {
        let inst = self.installation_id(owner).await?;
        let token = self.installation_token(inst, None, None).await?;
        self.call(method, path, &format!("token {}", token.token), body)
            .await
    }

    pub async fn get_repo(&self, repo: &RepoRef) -> AppResult<GithubRepo> {
        let (status, v) = self
            .installation_call(
                &repo.owner,
                Method::Get,
                &format!("/repos/{}/{}", repo.owner, repo.name),
                None,
            )
            .await?;
        if status == 404 {
            return Err(self.no_repo(repo));
        }
        if status != 200 {
            return Err(unavailable("GitHub did not answer"));
        }
        Ok(to_repo(serde_json::from_value(v)?))
    }

    /// Whether `repo` has branch `branch`, as installation `inst` sees it
    /// (`fctl_domain::base_branch`).
    pub async fn branch(
        &self,
        inst: u64,
        repo: &RepoRef,
        branch: &str,
    ) -> AppResult<base_branch::Found> {
        let answer = self.lookup(inst, base_branch::lookup(repo, branch)).await?;
        match base_branch::found(&answer) {
            Some(base_branch::Found::NoRepository) => Err(self.no_repo(repo)),
            Some(found) => Ok(found),
            None => Err(unavailable("GitHub did not answer")),
        }
    }

    /// GitHub shows the app no repository `repo`.
    fn no_repo(&self, repo: &RepoRef) -> AppError {
        AppError(ApiError::validation(
            "repo",
            format!(
                "{} was not found, or the {} app cannot access it",
                repo.full_name(),
                self.cfg.slug
            ),
        ))
    }

    /// Creates a repository in `owner` (an organization the app is installed on).
    pub async fn create_repo(
        &self,
        owner: &str,
        name: &str,
        private: bool,
        description: Option<&str>,
    ) -> AppResult<GithubRepo> {
        let body = json!({
            "name": name,
            "private": private,
            "description": description,
            "auto_init": true,
            "has_wiki": false,
        });
        let (status, v) = self
            .installation_call(
                owner,
                Method::Post,
                &format!("/orgs/{owner}/repos"),
                Some(body),
            )
            .await?;
        if status == 422 {
            return Err(AppError(ApiError::validation(
                "create_repo.name",
                v.pointer("/errors/0/message")
                    .and_then(Value::as_str)
                    .unwrap_or("GitHub rejected this repository name"),
            )));
        }
        if status != 201 {
            let msg = v
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(internal(format!("create repo: {status} {msg}")));
        }
        Ok(to_repo(serde_json::from_value(v)?))
    }
}

/// The listed repositories of a session, and which the installation reaches.
struct Reach {
    listed: Vec<String>,
    reachable: Option<HashSet<String>>,
    unreachable: Vec<String>,
}

fn refused(msg: &str) -> AppError {
    unavailable(&format!("GitHub refused a token: {msg}"))
}

/// GitHub's answer (`status`, `v`) to a lookup that takes only 200 or 404.
fn unanswered(status: u16, v: &Value) -> AppError {
    unavailable(&format!("GitHub answered {}", github_message(status, v)))
}

/// What GitHub said when it refused a request: its message, and the first
/// of its errors' when it gives them.
fn github_message(status: u16, v: &Value) -> String {
    let message = v
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("no message");
    match v.pointer("/errors/0").map(|e| {
        e.as_str()
            .map(str::to_owned)
            .or_else(|| e.get("message").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| e.to_string())
    }) {
        Some(detail) => format!("{message} ({status}: {detail})"),
        None => format!("{message} ({status})"),
    }
}

fn to_repo(r: RepoJson) -> GithubRepo {
    GithubRepo {
        owner: r.owner.login,
        name: r.name,
        full_name: r.full_name,
        private: r.private,
        default_branch: r.default_branch.unwrap_or_else(|| "main".to_owned()),
        description: r.description,
        pushed_at: r.pushed_at,
        project_id: None,
    }
}

/// `2026-10-17T14:00:00Z` → milliseconds.
pub fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let d = js_sys::Date::parse(s);
    (!d.is_nan()).then_some(d as i64)
}
