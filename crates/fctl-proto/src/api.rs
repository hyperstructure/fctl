//! REST request and response bodies for `/api/v1`.
//!
//! Conventions: JSON in and out; errors are [`crate::ApiError`] with an HTTP
//! status from [`crate::ErrorCode::http_status`]; times are [`crate::Millis`];
//! list endpoints return objects (`{"sessions": [...]}`) so they can grow.

use crate::event::SessionEvent;
use crate::runner::{ClaudeCredentialKind, DriverInfo, RunnerClaudeToken, SandboxLimits};
use crate::session::{
    GithubAccess, InstanceRole, Memory, Project, ProjectIcon, ProjectRole, ProjectSettings,
    PullRequestRef, RepoAccess, RepoRef, Retrospective, RetrospectiveOutcome, Session,
    SessionQuestion, SessionRef, SessionRole, SessionStatus, UserRef, WorkspaceColor, WorkspaceRef,
    WorkspaceRole,
};
use crate::{
    AccessRequestId, AdminTokenId, AllowId, AttachmentId, CredentialId, DeliveryId,
    EnrollmentTokenId, IdentityId, InviteId, LoginJobId, MemoryId, Millis, PasskeyId, ProjectId,
    PushDeviceId, RetrospectiveId, RunnerId, ScheduleId, ScheduleRunId, SessionId, TokenId, UserId,
    WorkspaceId, WorkspaceInviteId,
};
use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;
use std::collections::BTreeMap;

// ───────────────────────────── instance ─────────────────────────────

/// `GET /api/v1/instance` (public): what the sign-in page needs to know.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct InstanceInfo {
    pub name: String,
    pub version: String,
    /// No owner yet: the setup link must be used first.
    pub setup_required: bool,
    pub features: Features,
    /// How people sign in here: the providers' buttons, the domains whose
    /// people sign in with one only, and whether signing in makes
    /// accounts. Absent from control planes before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub sign_in: Option<SignInInfo>,
}

/// What the sign-in page shows ([`InstanceInfo::sign_in`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SignInInfo {
    /// The providers people sign in with, in the order the page shows
    /// their buttons.
    pub providers: Vec<SignInProvider>,
    /// Domains whose people sign in with a provider only
    /// ([`InstanceSettings::sign_in`]): an address at one turns the page's
    /// form into that provider's button.
    pub rules: Vec<SignInRule>,
    /// Signing in makes accounts where the allowlist admits the address
    /// ([`InstanceSettings::self_sign_up`]). Off, the page tells people
    /// without an account to ask an admin.
    pub self_sign_up: bool,
    /// This request comes from outside the networks the instance takes
    /// sign-ins from ([`InstanceSettings::networks`]): the page says so,
    /// as only the primary instance owner signs in from here. Absent from
    /// control planes before it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub outside: bool,
}

/// A provider people sign in with: Google, or (later) another OpenID
/// Connect provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SignInProvider {
    /// As tokens, identities and rules name it: `google`.
    pub id: String,
    /// What its button says after "Continue with": `Google`.
    pub name: String,
    /// The path its sign-in starts at (`/api/v1/auth/google/start`), which
    /// takes `intent` (`login` or `link`), `return_to` and `login_hint`.
    pub start: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Features {
    /// "Continue with Google" is configured.
    pub google: bool,
    /// Transactional email is configured (resets and invites are emailed).
    pub email: bool,
    /// A GitHub App is configured.
    pub github: bool,
    /// The GitHub App's webhook is on (`GITHUB_WEBHOOK_SECRET`): GitHub
    /// keeps sessions' pull requests current, and what happens to them can
    /// start review agents and bring agents back to them
    /// ([`crate::session::FollowUps`]). Absent from control planes before
    /// it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub github_webhook: bool,
    /// Admins let projects publish screenshots ([`InstanceSettings`]).
    #[serde(default)]
    pub publish_screenshots: bool,
    /// People without an account ask for early access from the sign-in
    /// page ([`RequestAccessRequest`]), and admins invite them from the
    /// list ([`AccessRequestList`]): where the deployment turns it on
    /// (`FCTL_EARLY_ACCESS`), as app.fctl.sh's does.
    #[serde(default)]
    pub early_access: bool,
    /// The instance has a Linear app (`LINEAR_CLIENT_ID` and its secret):
    /// workspaces connect Linear workspaces, and projects choose Linear as
    /// their ticket tracker. Absent from control planes before it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub linear: bool,
    /// It takes Linear's webhook (`LINEAR_WEBHOOK_SECRET`): what people
    /// delegate to fctl in Linear starts sessions.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub linear_webhook: bool,
    /// Instance admins make admin tokens ([`AdminToken`]), which programs
    /// provision people with: where the deployment turns them on
    /// (`FCTL_ADMIN_TOKENS`), as a self-hosted instance's may, never
    /// app.fctl.sh's. Absent from control planes before them.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub admin_tokens: bool,
    /// Workspaces' service accounts start sessions only for the people who
    /// allowed them to ([`InstanceSettings::service_account_consent`]).
    /// True from control planes before service accounts, which have none.
    #[serde(default = "yes")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub service_account_consent: bool,
    /// The instance has a Slack app (`SLACK_CLIENT_ID` and its secret):
    /// workspaces connect Slack workspaces, where people start and steer
    /// agents. Absent from control planes before it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub slack: bool,
    /// Slack's events reach it (`SLACK_SIGNING_SECRET`, or `SLACK_APP_TOKEN`
    /// for Socket Mode): what people ask fctl's app in Slack starts
    /// sessions.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub slack_events: bool,
}

fn yes() -> bool {
    true
}

/// `POST /api/v1/setup`: create the owner account with the setup token.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SetupRequest {
    pub token: String,
    pub email: String,
    /// First and last name; or `name`, the full name (older clients).
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub name: Option<String>,
    pub password: String,
}

// ───────────────────────────── users and auth ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum UserStatus {
    Active,
    Disabled,
}

impl UserStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Disabled => "disabled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(Self::Active),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }
}

/// Where someone's picture came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AvatarSource {
    /// They uploaded it.
    Upload,
    /// Their Google account's, copied as they linked it or signed up with
    /// it.
    Google,
    /// Their Gravatar's, copied while they have no picture of their own
    /// ([`Me::gravatar`]).
    Gravatar,
}

impl AvatarSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Upload => "upload",
            Self::Google => "google",
            Self::Gravatar => "gravatar",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "upload" => Some(Self::Upload),
            "google" => Some(Self::Google),
            "gravatar" => Some(Self::Gravatar),
            _ => None,
        }
    }
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct User {
    pub id: UserId,
    pub email: String,
    /// The full name everyone sees.
    pub name: String,
    /// First names, all of them ("Carl Oscar"): what greetings and agents
    /// call them, unless they chose `preferred_name`.
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    /// What they asked to be called ("Carl Oscar", "Bob"): agents call
    /// them this, and greetings use it. Absent: their first names.
    pub preferred_name: Option<String>,
    pub avatar_url: Option<String>,
    pub role: InstanceRole,
    pub status: UserStatus,
    /// Whether the account can sign in with a password.
    pub has_password: bool,
    /// Whether the account has two-factor sign-in: an authenticator app.
    #[serde(default)]
    pub two_factor: bool,
    /// How many passkeys the account signs in with.
    #[serde(default)]
    pub passkeys: u32,
    pub created_at: Millis,
    pub last_login_at: Option<Millis>,
    /// When they last signed in in a browser or started a session
    /// themselves (not one a review agent, a schedule or a limited token
    /// started for them).
    pub last_active_at: Option<Millis>,
    /// Its other email addresses, which also sign in to it (for instance
    /// admins; empty elsewhere).
    #[serde(default)]
    pub emails: Vec<String>,
    /// How many workspaces it is a member of (for instance admins).
    #[serde(default)]
    pub workspaces: u32,
    /// The providers whose accounts sign in to it (`google`), once each
    /// (for instance admins; empty elsewhere, and from control planes
    /// before it).
    #[serde(default)]
    pub providers: Vec<String>,
}

impl User {
    pub fn to_ref(&self) -> UserRef {
        UserRef {
            id: self.id.clone(),
            name: self.name.clone(),
            avatar_url: self.avatar_url.clone(),
        }
    }
}

/// A linked external account.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct Identity {
    pub id: IdentityId,
    /// `google`.
    pub provider: String,
    pub email: Option<String>,
    /// The domain of `email`, where the provider vouched for it at its last
    /// sign-in (Google: one it hosts). Only then does it sign in where a
    /// domain requires the provider ([`SignInRule`]).
    pub domain: Option<String>,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    pub created_at: Millis,
}

/// `GET /api/v1/auth/me`.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct Me {
    pub user: User,
    pub identities: Vec<Identity>,
    pub claude: Vec<ClaudeCredentialInfo>,
    /// The address the commits of sessions you start credit you with, in a
    /// `Co-authored-by` trailer. Only you see it here; absent when you have
    /// none, and then commits don't name you.
    pub commit_email: Option<String>,
    /// Two-factor sign-in: what you have set up, and what the instance
    /// requires.
    #[serde(default)]
    pub two_factor: TwoFactor,
    /// The passkeys you sign in with.
    #[serde(default)]
    pub passkeys: Vec<Passkey>,
    /// Your email addresses, the primary one first. You sign in with any of
    /// them, and each workspace knows you by one.
    #[serde(default)]
    pub emails: Vec<EmailAddress>,
    /// Where your picture (`user.avatar_url`) came from: absent when you
    /// have none, or it is one from before fctl recorded that.
    pub avatar_source: Option<AvatarSource>,
    /// Whether you show your Gravatar while you have no picture of your
    /// own (on unless you turn it off: [`UpdateMeRequest::gravatar`]). fctl
    /// looks it up by your primary address, keeps a copy and looks again
    /// once a day. Absent where the instance's admins turned Gravatar off
    /// ([`InstanceSettings::gravatar`]).
    pub gravatar: Option<bool>,
    /// Whether you keep your Claude token out of sandboxes (off unless you
    /// turn it on: [`UpdateMeRequest::claude_stand_in`]). Claude then gets
    /// a stand-in that Anthropic refuses
    /// ([`crate::runner::CLAUDE_STAND_IN`]), and the host of the runner a
    /// session runs on puts your token in as Claude's requests leave for the
    /// Anthropic API, so that agents can neither read your token nor send it
    /// anywhere. It applies to the sessions that start after you change it.
    #[serde(default)]
    pub claude_stand_in: bool,
    /// The access token of the request, when it is one. A limited one sees
    /// only `user` and this here: the rest stays empty.
    pub token: Option<TokenInfo>,
    /// How often you can export your data, and when you can next. Absent
    /// for limited tokens, and from control planes before it.
    pub export: Option<DataExport>,
    /// The provider you sign in with only, where the instance requires one
    /// of the people at a domain of one of your addresses
    /// ([`InstanceSettings::sign_in`]). Absent where none does.
    pub sign_in: Option<SignInRequirement>,
    /// How long your sign-ins last and whether you make access tokens, as
    /// the instance's admins set them. Absent for limited tokens, and from
    /// control planes before it.
    pub sessions: Option<SessionPolicy>,
}

/// How someone signs in, as a domain of one of their addresses requires
/// ([`Me::sign_in`]).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SignInRequirement {
    /// The provider's id (`google`) and name (`Google`).
    pub provider: String,
    pub provider_name: String,
    /// Their domains it requires it of (`acme.com`): they sign in with it
    /// as an address at one of these.
    pub domains: Vec<String>,
    /// A passkey alone signs them in too.
    pub passkeys: bool,
    /// They are the primary instance owner: their password and passkeys
    /// sign them in whatever the rule says, as the instance's way in while
    /// the provider is down.
    pub exempt: bool,
}

/// Exporting your data (`GET /api/v1/me/export`), which the instance allows
/// once in each [`InstanceSettings::export_interval_hours`].
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct DataExport {
    /// The hours between two exports: 0 when there is no wait.
    pub interval_hours: u32,
    /// When you last exported your data: when the download started.
    pub last_at: Option<Millis>,
    /// When you can export it again; absent when you can now.
    pub next_at: Option<Millis>,
}

/// One of your email addresses. Each was invited to the instance on its
/// own; accepting an invitation while signed in connects it to your account.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct EmailAddress {
    pub email: String,
    /// The account's address: where fctl writes to you (password resets,
    /// sign-in alerts), and what instance admins see first.
    pub primary: bool,
    /// The address the commits of sessions you start in the workspaces you
    /// are a member as this address credit you with (`Co-authored-by`).
    /// Absent: those commits don't name you.
    pub commit_email: Option<String>,
    /// The workspaces you are a member as this address: the ones that see it.
    pub workspaces: Vec<WorkspaceRef>,
    pub added_at: Millis,
}

/// `PATCH /api/v1/me/emails/{email}`: absent fields stay as they are.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateEmailRequest {
    /// The commit email for this address; an empty one removes it.
    pub commit_email: Option<String>,
    /// `true` makes it the account's primary address.
    pub primary: Option<bool>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SignupRequest {
    pub email: String,
    /// First and last name; or `name`, the full name (older clients).
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub name: Option<String>,
    pub password: String,
    /// The token from an invitation link.
    pub invite: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

/// Returned by setup, signup, login, password reset and the second factor
/// (`POST /auth/two-factor/verify`). The web session is set as a cookie.
/// When the account has two-factor sign-in, login and password reset
/// answer with `two_factor` instead of `me`: the sign-in waits for a code,
/// and its challenge is set as a cookie.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AuthResponse {
    /// Who signed in; absent while the sign-in waits for its second factor.
    pub me: Option<Me>,
    /// The sign-in waits for a code: who it is for and what finishes it.
    pub two_factor: Option<TwoFactorChallenge>,
    /// Where to go next: the page a Google sign-in started from.
    pub next: Option<String>,
    /// Signed in with a recovery code: how many are left.
    pub recovery_codes_left: Option<u32>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateMeRequest {
    /// First and last name (send both; an empty last name clears it).
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    /// The full name alone, from older clients: the parts become unknown.
    pub name: Option<String>,
    /// What agents call you (`User.preferred_name`); an empty one leaves
    /// them your first names.
    pub preferred_name: Option<String>,
    /// `""` removes your picture, and turns `gravatar` off. `PUT
    /// /api/v1/me/avatar` uploads one: an address is refused, unless it is
    /// the one you have.
    pub avatar_url: Option<String>,
    /// The address commits credit you with (`Me.commit_email`); an empty
    /// one removes it.
    pub commit_email: Option<String>,
    /// `true` shows your Gravatar while you have no picture of your own
    /// (`Me.gravatar`), looking it up at once; `false` stops that, and
    /// removes the picture if it is your Gravatar. Removing your picture
    /// (`DELETE /api/v1/me/avatar`) turns it off too.
    pub gravatar: Option<bool>,
    /// `true` keeps your Claude token out of sandboxes (`Me.claude_stand_in`);
    /// `false` gives it to them again, which takes confirming it's you where
    /// the instance asks for that.
    pub claude_stand_in: Option<bool>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ChangePasswordRequest {
    /// Required when the account already has a password.
    pub current_password: Option<String>,
    pub new_password: String,
}

/// `GET /api/v1/me/deletion`: what deleting your account would delete.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AccountDeletion {
    /// Why the account cannot be deleted now; absent when it can.
    pub blocked: Option<String>,
    /// The projects of the workspaces only you are a member of: deleted,
    /// with their sessions.
    pub projects: Vec<DeletedProject>,
    /// Sessions you started in workspaces others are members of: they stay
    /// with their projects, attributed to a deleted user.
    pub kept_sessions: u32,
    /// Workspaces only you are a member of: deleted.
    #[serde(default)]
    pub workspaces: Vec<WorkspaceRef>,
    /// Workspaces you are the primary admin of, with others in them: the
    /// role passes to their longest-standing admin, or member.
    #[serde(default)]
    pub handovers: Vec<Handover>,
}

/// Who becomes a workspace's primary admin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Handover {
    pub workspace: WorkspaceRef,
    pub to: UserRef,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeletedProject {
    pub slug: String,
    pub name: String,
    pub sessions: u32,
}

/// `POST /api/v1/me/delete`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeleteAccountRequest {
    /// The account's email address, typed to confirm.
    pub email: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ForgotPasswordRequest {
    pub email: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ResetPasswordRequest {
    pub token: String,
    pub new_password: String,
}

// ───────────────────────────── two-factor sign-in ─────────────────────────────

/// Two-factor sign-in, as `Me.two_factor` reports it: a code from an
/// authenticator app after the password, and after Google when the person
/// or the instance asks for that. Recovery codes stand in for the app.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(default)]
pub struct TwoFactor {
    /// When the authenticator app was set up; absent without one.
    pub authenticator_since: Option<Millis>,
    /// When a code from it last signed you in.
    pub authenticator_used_at: Option<Millis>,
    /// The name its person gave it, such as "1Password"; absent until they
    /// name it, and again once they replace the app.
    pub authenticator_name: Option<String>,
    /// Recovery codes not used yet.
    pub recovery_codes: u32,
    /// Google sign-ins ask for a code too, because you chose that.
    pub google: bool,
    /// Google sign-ins ask everyone with two-factor for a code
    /// ([`InstanceSettings::two_factor_google`]).
    pub google_required: bool,
    /// The instance requires two-factor of this account: it signs in with
    /// a password, or with Google once Google sign-ins ask for codes.
    pub required: bool,
    /// Required, and neither an authenticator app nor a passkey is set up:
    /// until one is, the account can only set one up (requests fail with
    /// `two_factor_setup_required`).
    pub setup_required: bool,
    /// Sign-ins with a password ask for a second factor: there is an
    /// authenticator app, or the instance requires one and the account's
    /// passkeys are it.
    pub on: bool,
}

/// What can finish a sign-in that waits for its second factor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SecondFactor {
    /// A code from the authenticator app.
    Totp,
    /// One of the account's recovery codes.
    RecoveryCode,
    /// One of the account's passkeys.
    Passkey,
}

/// Why a sign-in waits for its second factor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ChallengeReason {
    /// The password was right.
    Password,
    /// Google signed the person in.
    Google,
    /// A reset link chose a new password, which takes effect with the code.
    PasswordReset,
}

impl ChallengeReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Google => "google",
            Self::PasswordReset => "password_reset",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Password, Self::Google, Self::PasswordReset]
            .into_iter()
            .find(|r| r.as_str() == s)
    }
}

/// A sign-in that waits for its second factor (`AuthResponse.two_factor`,
/// `GET /api/v1/auth/two-factor/challenge`). The browser holds it in the
/// `__Host-fctl-2fa` cookie for ten minutes.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct TwoFactorChallenge {
    /// Who is signing in.
    pub name: String,
    pub email: String,
    pub avatar_url: Option<String>,
    pub reason: ChallengeReason,
    /// What can finish it.
    pub methods: Vec<SecondFactor>,
    pub expires_at: Millis,
    /// After too many wrong codes: codes are taken again from then on.
    pub locked_until: Option<Millis>,
}

/// `POST /api/v1/auth/two-factor/verify`: finishes the waiting sign-in, with
/// a code or a passkey.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(default)]
pub struct VerifyTwoFactorRequest {
    /// A code from the authenticator app (six digits) or a recovery code.
    pub code: Option<String>,
    /// A passkey's answer to `POST /api/v1/auth/two-factor/passkey`'s
    /// options.
    pub passkey: Option<PasskeyAssertion>,
}

/// `GET /api/v1/auth/verify`: whether sensitive actions ask you to confirm
/// it's you first, and what you can confirm it with.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(default)]
pub struct Verification {
    /// The instance asks for it
    /// ([`InstanceSettings::verify_sensitive_actions`]), and you have a
    /// passkey or an authenticator app to confirm it's you with.
    pub required: bool,
    /// The browser, CLI or token that asks counts as confirmed now, by the
    /// server's clock: sensitive actions don't ask it until
    /// `verified_until`.
    pub verified: bool,
    /// Until when the browser, CLI or token that asks counts as confirmed:
    /// 15 minutes after it last confirmed it's you, or signed in with a
    /// passkey or a second factor. Absent when it doesn't.
    pub verified_until: Option<Millis>,
    /// What you can confirm it's you with.
    pub methods: Vec<SecondFactor>,
    /// After too many wrong codes: codes from the app are taken again from
    /// then on.
    pub locked_until: Option<Millis>,
}

/// `POST /api/v1/auth/verify`: confirms it's you before sensitive actions,
/// with a code or a passkey. The answer is the [`Verification`] after it.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(default)]
pub struct VerifyRequest {
    /// A code from the authenticator app (six digits) or a recovery code.
    pub code: Option<String>,
    /// A passkey's answer to `POST /api/v1/auth/verify/passkey`'s options.
    pub passkey: Option<PasskeyAssertion>,
}

/// `POST /api/v1/me/two-factor/authenticator`: starts setting up an
/// authenticator app.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(default)]
pub struct StartAuthenticatorRequest {
    /// Replacing the app you have takes a code from it, or a recovery code.
    pub code: Option<String>,
}

/// A new secret for an authenticator app. Nothing changes until a code from
/// the app confirms it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AuthenticatorSetup {
    /// The secret in base32, for apps that can't scan.
    pub secret: String,
    /// The `otpauth://totp/…` link, which the QR code holds and phones open
    /// in their authenticator app.
    pub uri: String,
    /// The link as a QR code: one string per row, `1` for a dark module
    /// and `0` for a light one, without the quiet zone around it.
    pub qr: Vec<String>,
    /// Sent back with the first code; holds the secret, sealed for you.
    pub setup: String,
    pub expires_at: Millis,
    /// Confirming takes your password: this browser signed in more than 15
    /// minutes ago, or the request came with a CLI or access token.
    pub password_required: bool,
}

/// `POST /api/v1/me/two-factor/authenticator/confirm`: turns the new
/// authenticator app on, in place of the old one if there was one.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ConfirmAuthenticatorRequest {
    /// `AuthenticatorSetup.setup`.
    pub setup: String,
    /// The code the app shows now.
    pub code: String,
    /// When `AuthenticatorSetup.password_required`.
    pub password: Option<String>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AuthenticatorAdded {
    pub me: Me,
    /// New recovery codes, shown once: when there were none. Replacing the
    /// app keeps the ones you have.
    pub recovery_codes: Option<Vec<String>>,
}

/// Turning two-factor off (`POST /api/v1/me/two-factor/authenticator/remove`)
/// and new recovery codes (`POST /api/v1/me/two-factor/recovery-codes`)
/// take a current code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TwoFactorCodeRequest {
    /// A code from the authenticator app, or a recovery code.
    pub code: String,
}

/// New recovery codes, shown once; the old ones stop working.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RecoveryCodes {
    pub codes: Vec<String>,
    pub me: Me,
}

/// `PATCH /api/v1/me/two-factor`.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateTwoFactorRequest {
    /// Google sign-ins ask for a code too.
    pub google: Option<bool>,
    /// Names the authenticator app (`TwoFactor.authenticator_name`); an
    /// empty name takes its name away.
    pub authenticator_name: Option<String>,
}

// ───────────────────────────── passkeys ─────────────────────────────

/// A passkey: signs its person in with their fingerprint, face or screen
/// lock, without a password or code. Where two-factor is required, it is
/// also a second factor.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct Passkey {
    pub id: PasskeyId,
    pub name: String,
    /// Who keeps it, by the authenticator's model, when that is known:
    /// "1Password", "Apple Passwords", "Windows Hello".
    pub provider: Option<String>,
    /// It syncs between its person's devices through its provider.
    pub synced: bool,
    /// The WebAuthn credential id (base64url), for the browser's signals
    /// that keep providers' lists current.
    pub credential_id: String,
    pub created_at: Millis,
    pub last_used_at: Option<Millis>,
}

/// How a passkey's options name a credential (`PublicKeyCredentialDescriptor`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct PasskeyDescriptor {
    /// `public-key`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The credential id, base64url.
    pub id: String,
    pub transports: Option<Vec<String>>,
}

/// The site a passkey belongs to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PasskeyRp {
    /// The app's host name.
    pub id: String,
    pub name: String,
}

/// Whom a passkey signs in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PasskeyUser {
    /// The user handle, base64url: the account's id, never their email.
    pub id: String,
    /// The email address, which passkey providers list it by.
    pub name: String,
    pub display_name: String,
}

/// An algorithm a new passkey may use (`PublicKeyCredentialParameters`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PasskeyAlgorithm {
    #[serde(rename = "type")]
    pub kind: String,
    /// COSE: -7 ES256, -8 EdDSA, -257 RS256.
    pub alg: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PasskeyAuthenticatorSelection {
    /// `required`: a passkey, which the authenticator finds by itself.
    pub resident_key: String,
    pub require_resident_key: bool,
    /// `required`: the device checks who it is.
    pub user_verification: String,
}

/// `POST /api/v1/me/passkeys/options`: what `navigator.credentials.create`
/// takes to make a passkey, in WebAuthn's JSON form
/// (`PublicKeyCredential.parseCreationOptionsFromJSON`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PasskeyCreationOptions {
    pub rp: PasskeyRp,
    pub user: PasskeyUser,
    /// base64url; works once, for ten minutes.
    pub challenge: String,
    pub pub_key_cred_params: Vec<PasskeyAlgorithm>,
    /// Milliseconds.
    pub timeout: u32,
    /// The passkeys the account has, so that an authenticator doesn't make
    /// a second.
    pub exclude_credentials: Vec<PasskeyDescriptor>,
    pub authenticator_selection: PasskeyAuthenticatorSelection,
    /// `none`: fctl asks nobody which authenticator this is.
    pub attestation: String,
}

/// What `navigator.credentials.get` takes to sign in with a passkey, in
/// WebAuthn's JSON form (`PublicKeyCredential.parseRequestOptionsFromJSON`):
/// `POST /api/v1/auth/passkey/options`, and as a second factor
/// `POST /api/v1/auth/two-factor/passkey`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PasskeyRequestOptions {
    /// base64url; works once, for ten minutes.
    pub challenge: String,
    pub rp_id: String,
    pub timeout: u32,
    /// Empty when signing in: any of the person's passkeys for this site.
    pub allow_credentials: Vec<PasskeyDescriptor>,
    pub user_verification: String,
}

/// A new passkey's answer (`AuthenticatorAttestationResponseJSON`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(rename_all = "camelCase")]
pub struct PasskeyAttestationResponse {
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: String,
    pub attestation_object: String,
    /// How the browser reaches the authenticator: `internal`, `hybrid`,
    /// `usb`…
    pub transports: Option<Vec<String>>,
}

/// What `navigator.credentials.create` returned, in its JSON form
/// (`RegistrationResponseJSON`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(rename_all = "camelCase")]
pub struct PasskeyRegistration {
    pub id: String,
    pub raw_id: String,
    pub response: PasskeyAttestationResponse,
    pub authenticator_attachment: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
}

/// A passkey's signature (`AuthenticatorAssertionResponseJSON`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(rename_all = "camelCase")]
pub struct PasskeyAssertionResponse {
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: String,
    pub authenticator_data: String,
    pub signature: String,
    /// The account the passkey belongs to (`PasskeyUser.id`).
    pub user_handle: Option<String>,
}

/// What `navigator.credentials.get` returned, in its JSON form
/// (`AuthenticationResponseJSON`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(rename_all = "camelCase")]
pub struct PasskeyAssertion {
    pub id: String,
    pub raw_id: String,
    pub response: PasskeyAssertionResponse,
    pub authenticator_attachment: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
}

/// `POST /api/v1/me/passkeys/options`. Making a passkey takes, unless this
/// browser signed in within the last 15 minutes, what a sign-in with the
/// password takes: a code from the authenticator app for an account that
/// has one, a sign-in where passkeys are the second factor, else the
/// password.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
#[serde(default)]
pub struct PasskeyOptionsRequest {
    pub password: Option<String>,
    pub code: Option<String>,
}

/// `POST /api/v1/me/passkeys`: keeps the passkey just made.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AddPasskeyRequest {
    pub credential: PasskeyRegistration,
    /// Its name when its provider doesn't say: the device, such as "Chrome
    /// on macOS".
    pub name: Option<String>,
}

/// `PATCH /api/v1/me/passkeys/{id}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UpdatePasskeyRequest {
    pub name: String,
}

/// `POST /api/v1/auth/passkey`: signs in with a passkey.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PasskeySignInRequest {
    pub credential: PasskeyAssertion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    /// A browser session.
    Web,
    /// Issued to the CLI through the device flow.
    Cli,
    /// A personal access token.
    Pat,
}

impl TokenKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Cli => "cli",
            Self::Pat => "pat",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "web" => Some(Self::Web),
            "cli" => Some(Self::Cli),
            "pat" => Some(Self::Pat),
            _ => None,
        }
    }
}

/// What a limited access token does in fctl, within what its person may
/// (`Read` < `Run` < `Full`).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TokenAccess {
    /// Reads projects and sessions, as a viewer: their transcripts,
    /// changes, memory and retrospectives. Changes nothing, starts nothing.
    Read,
    /// Also starts sessions, messages and interrupts their agents, stops
    /// and resumes the sessions its person started, and keeps projects'
    /// memory, as an editor.
    Run,
    /// Everything its person may do in its projects.
    #[default]
    Full,
}

impl TokenAccess {
    pub const ALL: [Self; 3] = [Self::Read, Self::Run, Self::Full];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Run => "run",
            Self::Full => "full",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "read" => Some(Self::Read),
            "run" => Some(Self::Run),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

/// What a limited access token may do. A token without one does everything
/// its person may, as tokens did before; one with one reaches projects and
/// sessions only, never the account, workspaces' people and settings,
/// other tokens or administration.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct TokenScope {
    pub access: TokenAccess,
    /// Where it reaches: absent, every project its person sees, those to
    /// come too.
    pub places: Option<TokenPlaces>,
    /// The most the agents of the sessions it starts, messages or resumes
    /// may do on GitHub (`CreateSessionRequest::github_access`). Absent:
    /// push; one this version doesn't know reads as `read`.
    #[serde(default, deserialize_with = "crate::session::least_if_unknown")]
    pub github_access: Option<GithubAccess>,
}

/// The projects a limited access token reaches.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TokenPlaces {
    /// Workspaces whose every project it reaches, those made later too.
    pub workspaces: Vec<TokenPlace>,
    /// Projects it reaches.
    pub projects: Vec<TokenPlace>,
}

/// A workspace or project a token reaches, as it is now.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct TokenPlace {
    pub id: String,
    /// Absent once it is gone or its person no longer sees it: the token
    /// reaches nothing there.
    pub slug: Option<String>,
    pub name: Option<String>,
    /// A project's workspace, by name.
    pub workspace: Option<String>,
}

/// A web session, CLI token or personal access token (never the secret).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct TokenInfo {
    pub id: TokenId,
    pub kind: TokenKind,
    pub name: Option<String>,
    pub created_at: Millis,
    pub last_used_at: Option<Millis>,
    pub expires_at: Option<Millis>,
    pub user_agent: Option<String>,
    /// The token used for this request.
    pub current: bool,
    /// What an access token is limited to. Absent: it does everything its
    /// person may (browser sessions and the CLI's sign-ins always do).
    pub scope: Option<TokenScope>,
    /// How the sign-in it comes from was made: `password`, `passkey`, or a
    /// provider's id (`google`). A CLI's sign-in takes the method of the
    /// browser that approved it, and an access token that of the sign-in
    /// that made it. Absent for those from before fctl recorded it.
    pub method: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TokenList {
    pub tokens: Vec<TokenInfo>,
}

/// `POST /api/v1/auth/tokens`: a personal access token. With none of
/// `access`, `workspaces`, `projects` and `github_access`, it does
/// everything its person may; with any, it is limited ([`TokenScope`]).
/// Control planes from before limits ignore them and make a token without
/// any: `fctl token` checks the answer's `scope`.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateTokenRequest {
    pub name: String,
    pub expires_in_days: Option<u32>,
    /// What it does in fctl. Absent: `full`.
    pub access: Option<TokenAccess>,
    /// Workspaces (ids or slugs) whose every project it reaches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub workspaces: Vec<String>,
    /// Projects (ids or slugs) it reaches. With neither these nor
    /// `workspaces`, every project its person sees.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub projects: Vec<String>,
    /// The most the agents of its sessions may do on GitHub. Absent: push.
    pub github_access: Option<GithubAccess>,
}

impl CreateTokenRequest {
    /// Whether it asks for any limit.
    pub fn limited(&self) -> bool {
        self.access.is_some_and(|a| a != TokenAccess::Full)
            || !self.workspaces.is_empty()
            || !self.projects.is_empty()
            || self.github_access.is_some_and(|g| g != GithubAccess::Push)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CreatedToken {
    pub token: TokenInfo,
    /// Shown once.
    pub secret: String,
}

// ───────────────────────────── device flow (CLI sign-in) ─────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceStartRequest {
    /// Shown to the person approving, e.g. "fctl on carls-macbook".
    pub client_name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceStartResponse {
    pub device_code: String,
    /// Typed or confirmed in the browser, e.g. `KFTW-QXPL`.
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub expires_in: u32,
    /// Seconds between polls.
    pub interval: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DevicePollRequest {
    pub device_code: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DevicePollResponse {
    Pending,
    /// Polling too fast; wait `interval` more seconds.
    SlowDown,
    Denied,
    Expired,
    Approved {
        token: String,
        me: Box<Me>,
    },
    /// Approved, for a CLI that asked its person to confirm it's them
    /// (`POST /api/v1/auth/verify/device`): its token counts as confirmed
    /// until then.
    Verified {
        verified_until: Millis,
    },
}

/// `GET /api/v1/auth/device/{user_code}`: what the approval page shows.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct DeviceInfo {
    pub user_code: String,
    pub client_name: String,
    pub created_at: Millis,
    pub expires_at: Millis,
    pub ip: Option<String>,
    pub location: Option<String>,
    pub user_agent: Option<String>,
    /// The CLI is signed in already, as you, and asks you to confirm it's
    /// you for a sensitive action (`POST /api/v1/auth/verify/device`):
    /// approving it confirms that CLI for 15 minutes instead of signing one
    /// in.
    #[serde(default)]
    pub verify: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceDecisionRequest {
    pub approve: bool,
}

// ───────────────────────────── admin ─────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UserList {
    pub users: Vec<User>,
}

/// `PATCH /api/v1/admin/users/{user}`: absent fields stay as they are.
/// Instance admins change roles, statuses and full names; an admin token
/// ([`AdminToken`]) changes statuses, names, addresses and commit emails,
/// never roles.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateUserRequest {
    pub role: Option<InstanceRole>,
    pub status: Option<UserStatus>,
    /// The full name. With `given_name` or `family_name` (admin tokens), it
    /// is made of those instead, and of the parts they had for the one the
    /// request leaves out.
    pub name: Option<String>,
    /// First names, all of them (admin tokens).
    pub given_name: Option<String>,
    /// The last name (admin tokens); an empty one clears it.
    pub family_name: Option<String>,
    /// What agents call them (admin tokens); an empty one leaves them their
    /// first names.
    pub preferred_name: Option<String>,
    /// Their primary address (admin tokens): it signs in from now on, and
    /// the workspaces they joined as the one it replaces know them by it.
    /// The address it replaces stops signing in to their account.
    pub email: Option<String>,
    /// The address their commits credit them with, their primary
    /// address's (admin tokens); an empty one removes it.
    pub commit_email: Option<String>,
}

/// `POST /api/v1/admin/users` (admin tokens): an account for someone, as
/// an active member of the instance, whose address the allowlist admits
/// from now on. They sign in with `password`, with a link that sets
/// their password (`POST /api/v1/admin/users/{user}/reset-link`), or with
/// Google where the instance has it and Google hosts their address
/// (Google Workspace or Gmail): their first Google sign-in links it.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateUserRequest {
    pub email: String,
    /// First and last name; or `name`, the full name alone.
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub name: Option<String>,
    /// What agents call them; absent: their first names.
    pub preferred_name: Option<String>,
    /// The address their commits credit them with.
    pub commit_email: Option<String>,
    /// Absent: they have none until they set one.
    pub password: Option<String>,
}

/// `GET /api/v1/admin/users/{user}` (admin tokens): someone's account as a
/// program that provisions people reads it, with the workspaces and
/// projects they are a member of. Never their Claude token.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AdminUser {
    pub user: User,
    /// The address their commits credit them with (their primary
    /// address's); absent when they have none.
    pub commit_email: Option<String>,
    #[serde(default)]
    pub workspaces: Vec<AdminUserWorkspace>,
    /// The projects they are a member of themselves; a workspace's admins
    /// and its base role give them more.
    #[serde(default)]
    pub projects: Vec<AdminUserProject>,
    /// The Claude token an admin token set for them, when one did.
    pub claude: Option<AdminClaudeToken>,
}

/// A workspace someone is a member of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AdminUserWorkspace {
    pub workspace: WorkspaceRef,
    pub role: WorkspaceRole,
    /// The address its people know them by.
    pub email: String,
    pub joined_at: Millis,
}

/// A project someone is a member of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AdminUserProject {
    pub id: ProjectId,
    pub slug: String,
    pub name: String,
    pub workspace: WorkspaceRef,
    pub role: ProjectRole,
    pub added_at: Millis,
}

/// The Claude token an admin token set for someone
/// (`PUT /api/v1/admin/users/{user}/claude`), never the token itself. Their
/// own Claude connections are theirs alone.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AdminClaudeToken {
    pub id: CredentialId,
    pub label: Option<String>,
    pub status: CredentialStatus,
    /// The sessions they start run on it, unless a workspace's choice of
    /// theirs says otherwise.
    pub is_default: bool,
    pub created_at: Millis,
    pub updated_at: Millis,
    /// When it runs out: a year after `claude setup-token` made it, or,
    /// with `expiry_estimated`, after it was set, as nobody said when it
    /// was made. Setting the same token again keeps it. Absent from control
    /// planes before it.
    pub expires_at: Option<Millis>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub expiry_estimated: bool,
    /// When Claude last answered it.
    pub answered_at: Option<Millis>,
    /// When fctl found it ended: Claude refused it.
    pub ended_at: Option<Millis>,
}

/// `PUT /api/v1/admin/users/{user}/workspaces/{workspace}` (admin tokens):
/// makes them a member, or an admin, of any workspace, or changes their
/// role there. Absent: `member`.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SetWorkspaceMembershipRequest {
    pub role: Option<WorkspaceRole>,
}

// ───────────────────────────── admin tokens ─────────────────────────────

/// An instance admin token (`fctl_adm_…`), never its secret: what a
/// program provisions people with, where the instance's deployment turns
/// admin tokens on (`FCTL_ADMIN_TOKENS`, [`Features::admin_tokens`]),
/// which app.fctl.sh's never does. It acts as the admin who made it, while
/// they are an active admin, and reaches the admin API's people endpoints
/// alone: it creates, reads, changes and deletes accounts, sets their
/// pictures and Claude tokens, and adds them to workspaces and projects.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AdminToken {
    pub id: AdminTokenId,
    pub name: String,
    /// The admin who made it, whom it acts as.
    pub created_by: UserRef,
    pub created_at: Millis,
    pub last_used_at: Option<Millis>,
    pub expires_at: Option<Millis>,
}

/// `GET /api/v1/admin/tokens` (instance admins): every admin token of the
/// instance, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AdminTokenList {
    /// The instance takes admin tokens ([`Features::admin_tokens`]): when it
    /// doesn't, none works and none can be made, but they can be revoked.
    pub enabled: bool,
    pub tokens: Vec<AdminToken>,
}

/// `POST /api/v1/admin/tokens` (instance admins).
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateAdminTokenRequest {
    pub name: String,
    /// Absent or 0: it doesn't expire. At most 3650.
    pub expires_in_days: Option<u32>,
}

/// A new admin token, with its secret, shown once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CreatedAdminToken {
    pub token: AdminToken,
    pub secret: String,
}

/// Who may sign up: an exact email (`ada@example.com`) or a domain
/// (`*@example.com`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AllowEntry {
    pub id: AllowId,
    pub pattern: String,
    /// Role given to people who sign up through this entry.
    pub role: InstanceRole,
    pub note: Option<String>,
    pub created_by: Option<UserRef>,
    pub created_at: Millis,
    /// For exact emails: the account, once it exists.
    pub user_id: Option<UserId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AllowList {
    pub entries: Vec<AllowEntry>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateAllowRequest {
    pub pattern: String,
    pub role: Option<InstanceRole>,
    pub note: Option<String>,
    /// Also create an invitation link (exact emails only).
    pub invite: Option<bool>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreatedAllow {
    pub entry: AllowEntry,
    pub invite: Option<Invite>,
}

/// A slug instance admins reserve for later: no new workspace or project
/// takes it as its address (`/w/<slug>`, `/p/<slug>`). One whose name
/// makes it gets a random ending instead (`example-829d34`), nobody
/// chooses it, and those that have it already keep it.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ReservedSlug {
    pub slug: String,
    pub created_by: Option<UserRef>,
    pub created_at: Millis,
}

/// `GET /api/v1/admin/reserved-slugs`: in alphabetical order. fctl's own
/// (`admin`, `new`, `settings`…) aren't in it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ReservedSlugList {
    pub slugs: Vec<ReservedSlug>,
}

/// `POST /api/v1/admin/reserved-slugs`: `409` when it is reserved already,
/// by an admin or by fctl.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ReserveSlugRequest {
    pub slug: String,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct Invite {
    pub id: InviteId,
    pub email: String,
    /// The link to share (contains the secret; shown once).
    pub url: Option<String>,
    pub role: InstanceRole,
    pub expires_at: Millis,
    /// Whether it was emailed.
    pub emailed: bool,
    /// The workspaces it invites to as well.
    #[serde(default)]
    pub workspaces: Vec<WorkspaceRef>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateInviteRequest {
    pub email: String,
    pub role: Option<InstanceRole>,
    /// Workspaces to invite them to as well, ones you are an admin of: they
    /// join them with the account they create, or with the one they connect
    /// this address to.
    pub workspaces: Option<Vec<InviteWorkspace>>,
}

/// A workspace an instance invitation also invites to.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct InviteWorkspace {
    /// Its id or slug.
    pub workspace: String,
    /// `member` when absent.
    pub role: Option<WorkspaceRole>,
}

/// `GET /api/v1/invites/{token}` (public): who an invitation is for.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct InvitePreview {
    pub email: String,
    pub instance: String,
    pub invited_by: Option<String>,
    pub expires_at: Millis,
    /// The workspaces it invites to as well.
    #[serde(default)]
    pub workspaces: Vec<WorkspaceRef>,
    /// The address asked for early access, which this invitation answers.
    #[serde(default)]
    pub early_access: bool,
}

/// `POST /api/v1/access-requests` (public, where [`Features::early_access`]):
/// someone without an account asks for early access. The answer
/// ([`AccessRequested`]) is the same whether the address asked before, was
/// invited or has an account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RequestAccessRequest {
    pub email: String,
}

/// The answer to [`RequestAccessRequest`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AccessRequested {
    /// Withdraws the request ([`WithdrawAccessRequest`]) when it was the
    /// address's first; otherwise it withdraws nothing, and looks the same.
    pub token: String,
}

/// `POST /api/v1/access-requests/withdraw` (public): the browser that asked
/// for early access withdraws its request. The answer is `ok` whether the
/// token withdrew one or not.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WithdrawAccessRequest {
    pub token: String,
}

/// Someone who asked for early access, for the instance's admins.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AccessRequest {
    pub id: AccessRequestId,
    pub email: String,
    /// When they first asked.
    pub created_at: Millis,
    /// When they last asked: asking again moves it.
    pub asked_at: Millis,
    /// When an admin last invited the address (from this list or any
    /// other way).
    pub invited_at: Option<Millis>,
    pub invited_by: Option<UserRef>,
    /// When the address's newest unused invitation stops working; absent
    /// once it has, or before any.
    pub invite_expires_at: Option<Millis>,
}

/// `GET /api/v1/admin/access-requests`: who asked for early access and
/// has no account yet, those still waiting first (longest waiting first),
/// then those invited (latest first). A request goes once its address has
/// an account, when an admin removes it or the browser that asked
/// withdraws it, or a year after it last asked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AccessRequestList {
    /// At most [`AccessRequestList::LIMIT`].
    pub requests: Vec<AccessRequest>,
    /// How many wait for an invitation, and how many were invited, in all.
    pub waiting: u32,
    pub invited: u32,
}

impl AccessRequestList {
    pub const LIMIT: u32 = 500;
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AuditEntry {
    pub id: String,
    pub ts: Millis,
    pub actor: Option<UserRef>,
    pub action: String,
    pub target: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub data: Option<serde_json::Value>,
    /// The address it came from: in a workspace's log, only for what the
    /// caller did.
    pub ip: Option<String>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AuditList {
    pub entries: Vec<AuditEntry>,
    pub next_before: Option<Millis>,
}

/// `GET /api/v1/admin/settings`: what admins decide for the whole instance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default)]
pub struct InstanceSettings {
    /// Projects may let their agents publish screenshots at links anyone
    /// who has one can open (each project turns it on in its settings:
    /// [`ProjectSettings::publish_screenshots`]). Off by default. Turning
    /// it off takes the published ones offline too; they are back if it is
    /// turned on again before they expire.
    pub publish_screenshots: bool,
    /// Everyone who signs in with a password needs a second factor too.
    /// People who haven't set one up can do nothing else until they have,
    /// in the browser or with their CLI and access tokens. People who sign
    /// in only with Google don't need one, unless `two_factor_google`.
    pub require_two_factor: bool,
    /// Google sign-ins ask for the second factor too, of everyone who has
    /// one (each person can also choose this for themselves). With
    /// `require_two_factor`, everyone needs one.
    pub two_factor_google: bool,
    /// Sensitive actions ask people to confirm it's them first, with a
    /// passkey or a code from their authenticator app, when they have one
    /// (`fctl_domain::verify::Sensitive` lists them: inviting and promoting
    /// admins, turning two-factor sign-in off, adding a runner to a
    /// workspace, new access tokens and CLI sign-ins, connecting a Claude
    /// subscription, exporting data, and deleting accounts, projects and
    /// workspaces). Once confirmed, a
    /// browser, CLI or token isn't asked again for 15 minutes. Off by
    /// default; only the primary instance owner turns it on or off, and
    /// turning it off is one of those actions.
    pub verify_sensitive_actions: bool,
    /// People who have no picture of their own show their Gravatar, unless
    /// they turn that off ([`Me::gravatar`]): the control plane looks it up
    /// on gravatar.com by the SHA-256 hash of their primary address, once a
    /// day, and keeps a copy. On by default. Turning it off removes those
    /// copies, and fctl looks nothing up.
    pub gravatar: bool,
    /// The hours people wait between two exports of their data
    /// (`GET /api/v1/me/export`), which reads everything they have, every
    /// transcript too: a week (168) by default, at most a year (8760); 0
    /// lets them export at any time. An export that fails on the control
    /// plane's side doesn't count.
    pub export_interval_hours: u32,
    /// A workspace's service accounts start sessions only for the people
    /// who allowed them to: fctl asks each of its members, and each one who
    /// joins later, and they change their answer whenever they like. Off,
    /// they start sessions for any member of their workspace, on that
    /// member's Claude subscription, without asking, as an organization
    /// that runs its own instance may want. On by default; turning it off
    /// takes confirming it's you.
    pub service_account_consent: bool,
    /// Everyone who signs in creates workspaces of their own, as their
    /// primary admin, as many as the workspace limit lets them be in
    /// ([`Self::max_workspaces`]). Off, only instance admins and the
    /// primary instance owner create them, and everyone else joins the ones
    /// they are invited or added to, as an organization that provisions its
    /// people into its own workspaces may want. On by default; app.fctl.sh
    /// keeps it on. Workspaces that exist stay as they are.
    pub members_create_workspaces: bool,
    /// The most workspaces one person can be a member of, created or
    /// joined: [`DEFAULT_MAX_WORKSPACES`] (five) by default; 0 for any
    /// number. The primary instance owner can be in any number whatever it
    /// says. Lowering it takes nobody out of a workspace: those in more
    /// join and create no more until they are in fewer.
    pub max_workspaces: u32,
    /// Sessions' snapshots (their conversation and uncommitted work,
    /// encrypted) are kept in the control plane, for the workspaces that
    /// keep them ([`Workspace::snapshots`]), so that a session resumes on
    /// any runner as it was. On by default; off, no workspace saves any,
    /// and those kept go within the hour.
    pub snapshots: bool,
    /// The most MiB one snapshot may take: past it, an agent leaves its
    /// conversation's images out, then its uncommitted work, then saves
    /// none. [`DEFAULT_MAX_SNAPSHOT_MB`] by default.
    pub max_snapshot_mb: u32,
    /// Domains whose people sign in with a provider only: "acme.com and
    /// acme.dev: Google only" ([`SignInRule`]). A rule covers an account
    /// when any of its addresses is at one of its domains. Passwords, other
    /// providers and sign-ins made before stop working for it, and passkeys
    /// too unless the rule allows them; the primary instance owner keeps
    /// every way in. None by default.
    pub sign_in: Vec<SignInRule>,
    /// Signing in with a provider makes an account for an address the
    /// allowlist admits, `*@domain` entries included. Off, only
    /// invitations, addresses admins allow one by one and admin tokens
    /// make accounts: a domain's entry admits the accounts at it, and makes
    /// none. On by default.
    pub self_sign_up: bool,
    /// The most a workspace's admins may see of their members' Claude
    /// connections ([`ClaudeOversightSettings`]), never a token, its
    /// account or its label: each workspace chooses within it.
    /// [`ClaudeOversight::Details`] by default; lowering it lowers the
    /// workspaces that chose more.
    pub claude_oversight: ClaudeOversight,
    /// Workspace admins may see how often their members' sessions paused
    /// on usage limits, in the last 7 and 30 days. Whatever it says, they
    /// see whose sessions wait for a limit to reset now. On by default.
    pub claude_limit_pauses: bool,
    /// Instance admins see every account's Claude connection in Admin →
    /// People (`GET /api/v1/admin/claude`), as workspace admins see their
    /// members', with its limit pauses: for instances that set people's
    /// seats with admin tokens. Off by default.
    pub claude_instance_view: bool,
    /// In how many sessions Claude must refuse a long-lived token, since
    /// it last answered it, before fctl marks it ended, so that a moment's
    /// trouble at Claude doesn't: [`DEFAULT_CLAUDE_REFUSALS`] by default,
    /// 1 to [`MAX_CLAUDE_REFUSALS`].
    pub claude_refusals: u32,
    /// Workspaces connected to a Slack workspace may know people by their
    /// verified address in Slack, where they haven't linked their Slack
    /// account (`slack::SlackSettings::match_email`), for organizations
    /// whose people sign in to Slack and fctl through the same provider.
    /// Off by default: an address in Slack says nothing an fctl account
    /// has to agree with.
    pub slack_match_email: bool,
    /// A browser stays signed in at most this many hours after its sign-in,
    /// however much it's used; then its person signs in again, through
    /// their domain's provider where one is required, which checks they
    /// may. 0 (the default): as long as it's used. At most
    /// [`MAX_BROWSER_MAX_HOURS`].
    pub browser_max_hours: u32,
    /// A browser unused this many minutes is signed out: no request with
    /// its sign-in, a tab that shows something live keeping it in use.
    /// [`DEFAULT_BROWSER_IDLE_MINUTES`] (30 days) by default, at least
    /// [`MIN_BROWSER_IDLE_MINUTES`].
    pub browser_idle_minutes: u32,
    /// A CLI stays signed in at most this many days after its sign-in;
    /// then it signs in again with `fctl login`. 0 (the default): as long
    /// as it's used, until 180 days unused. At most [`MAX_CLI_MAX_DAYS`].
    pub cli_max_days: u32,
    /// An access token lasts at most this many days after it's made: new
    /// ones can't be made to last longer, and older ones end then. 0 (the
    /// default): as long as their maker chose, for ever included. At most
    /// [`MAX_ACCESS_TOKEN_DAYS`].
    pub access_token_max_days: u32,
    /// Members make access tokens. Off, only instance admins and the
    /// primary instance owner make them, and members' stop working: they
    /// use the CLI, signed in as themselves. On by default.
    pub member_access_tokens: bool,
    /// The networks people sign in and send requests from, as CIDR ranges
    /// (`203.0.113.0/24`, `2001:db8::/32`): an office's, a VPN's. Browsers,
    /// CLIs, access tokens, admin tokens and service accounts outside them
    /// are refused; runners, webhooks and published links aren't held to
    /// them, and the primary instance owner signs in from anywhere, in a
    /// browser or the CLI. None (the default): anywhere. At most
    /// `fctl_domain::networks::MAX_NETWORKS`.
    pub networks: Vec<String>,
}

/// How long sign-ins last and who makes access tokens: the instance's
/// session policies, as [`InstanceSettings`] keeps them
/// (`browser_max_hours` and the rest), each in the same unit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default)]
pub struct SessionPolicy {
    pub browser_max_hours: u32,
    pub browser_idle_minutes: u32,
    pub cli_max_days: u32,
    pub access_token_max_days: u32,
    pub member_access_tokens: bool,
}

impl Default for SessionPolicy {
    fn default() -> Self {
        InstanceSettings::default().session_policy()
    }
}

impl InstanceSettings {
    /// Its session policies.
    pub fn session_policy(&self) -> SessionPolicy {
        SessionPolicy {
            browser_max_hours: self.browser_max_hours,
            browser_idle_minutes: self.browser_idle_minutes,
            cli_max_days: self.cli_max_days,
            access_token_max_days: self.access_token_max_days,
            member_access_tokens: self.member_access_tokens,
        }
    }
}

/// [`InstanceSettings::browser_idle_minutes`] by default: 30 days, the
/// longest it may be.
pub const DEFAULT_BROWSER_IDLE_MINUTES: u32 = 30 * 24 * 60;
/// The shortest [`InstanceSettings::browser_idle_minutes`].
pub const MIN_BROWSER_IDLE_MINUTES: u32 = 5;
/// The longest [`InstanceSettings::browser_max_hours`]: a year.
pub const MAX_BROWSER_MAX_HOURS: u32 = 8760;
/// The longest [`InstanceSettings::cli_max_days`]: a year.
pub const MAX_CLI_MAX_DAYS: u32 = 365;
/// The longest [`InstanceSettings::access_token_max_days`], as long as an
/// access token may be made to last: ten years.
pub const MAX_ACCESS_TOKEN_DAYS: u32 = 3650;

/// `POST /api/v1/admin/sign-in/sessions/preview`'s answer: what saving a
/// [`SessionPolicy`] in place of the instance's would end at once, before
/// anything changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionPolicyPreview {
    /// Browsers it signs out, which have been signed in longer than it lets
    /// them, or unused longer.
    pub browsers: u32,
    /// CLIs it signs out, signed in longer than it lets them.
    pub clis: u32,
    /// Access tokens it ends: older than it lets them be, or members' where
    /// members no longer make them.
    pub access_tokens: u32,
    /// Of `access_tokens`, those of members.
    pub member_tokens: u32,
    /// It signs out the browser or CLI this request comes from.
    pub you: bool,
}

/// How the people at some domains sign in ([`InstanceSettings::sign_in`]):
/// with `provider` only, as an address at one of `domains` that the
/// provider vouches for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SignInRule {
    /// Lowercase, without `*@`: `acme.com`. A domain is in one rule at
    /// most.
    pub domains: Vec<String>,
    /// The provider's id ([`SignInProvider::id`]): `google`.
    pub provider: String,
    /// A passkey alone signs its people in too. Quick, but past the
    /// provider's checks (its two-step verification, device checks,
    /// offboarding). Off by default; passkeys still stand in for codes
    /// after the provider's sign-in, and confirm sensitive actions.
    #[serde(default)]
    pub passkeys: bool,
}

/// `GET /api/v1/admin/sign-in`: how people sign in to the instance.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SignInOverview {
    /// The providers the instance knows, those its deployment didn't set
    /// up included.
    pub providers: Vec<SignInProviderStatus>,
    /// [`InstanceSettings::sign_in`].
    pub rules: Vec<SignInRule>,
    /// For each of `rules`, in order: whom it covers.
    pub coverage: Vec<SignInCoverage>,
    /// [`InstanceSettings::self_sign_up`].
    pub self_sign_up: bool,
    /// Active accounts.
    pub active: u32,
    /// Of them, those with a password.
    pub passwords: u32,
    /// Those with a passkey.
    pub passkeys: u32,
    /// Those with no way to sign in yet: admin tokens made them, and
    /// nobody has signed in to them.
    pub no_way_in: u32,
    /// The primary instance owner, who keeps their password and passkeys
    /// whatever the rules say.
    pub owner: Option<SignInPerson>,
    /// How your sign-in, the one this request comes with, was made
    /// ([`TokenInfo::method`]), and the domain of the address a provider
    /// vouched for in it: a rule for that domain and provider would keep
    /// you signed in.
    pub method: Option<String>,
    pub method_domain: Option<String>,
    /// The instance sends email: people hear when a rule changes how they
    /// sign in.
    pub email: bool,
    /// How long sign-ins last and who makes access tokens. Its defaults
    /// from control planes before it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<SessionPolicy>", optional))]
    pub sessions: SessionPolicy,
    /// [`InstanceSettings::networks`]. None from control planes before it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub networks: Vec<String>,
    /// The address this request comes from, as the instance sees it: what a
    /// network has to hold for the admin to stay in.
    pub address: Option<String>,
}

/// A provider as instance admins see it ([`SignInOverview::providers`]).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SignInProviderStatus {
    /// `google`.
    pub id: String,
    /// `Google`.
    pub name: String,
    /// The instance's deployment set it up: for Google, `GOOGLE_CLIENT_ID`
    /// and `GOOGLE_CLIENT_SECRET`. Rules require only providers that are.
    pub configured: bool,
    /// What sets it up: `GOOGLE_CLIENT_ID and GOOGLE_CLIENT_SECRET`.
    pub setup: String,
    /// Where the provider sends people back after they sign in: its OAuth
    /// client takes it as an authorized redirect URI.
    pub redirect_url: String,
    /// Active accounts that one of its accounts signs in to.
    pub people: u32,
}

/// Whom a rule covers ([`SignInOverview::coverage`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SignInCoverage {
    /// Active accounts with an address at one of its domains.
    pub people: u32,
    /// Of them, those an account of its provider, as an address at one of
    /// its domains, signs in to already.
    pub linked: u32,
    /// Those who still have a password, which doesn't sign them in: it
    /// goes at their next sign-in with the provider. The primary instance
    /// owner's, which stays, doesn't count.
    pub passwords: u32,
}

/// Someone a change to how people sign in concerns.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SignInPerson {
    pub id: UserId,
    pub name: String,
    pub email: String,
    pub avatar_url: Option<String>,
}

/// `POST /api/v1/admin/sign-in/preview`: what saving `rules` in place of
/// the instance's would do, before anything changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SignInPreviewRequest {
    pub rules: Vec<SignInRule>,
}

/// The answer to [`SignInPreviewRequest`]. The lists name at most
/// [`SignInPreview::LIMIT`] people each; the counts are whole.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SignInPreview {
    /// Active accounts the rules would cover.
    pub covered: u32,
    /// Of them, those whose password would stop working: it goes at their
    /// next sign-in with the provider.
    pub passwords: Vec<SignInPerson>,
    pub password_count: u32,
    /// Those whose passkeys would stop signing them in alone. They still
    /// stand in for codes after the provider's sign-in, and confirm
    /// sensitive actions.
    pub passkeys: Vec<SignInPerson>,
    pub passkey_count: u32,
    /// Their CLI sign-ins and access tokens made with another way in,
    /// which saving deletes: they make new ones after signing in with the
    /// provider.
    #[serde(default)]
    pub access_tokens: u32,
    /// Their admin tokens made with another way in, which stop working
    /// (a program that provisions people with one needs a new one).
    #[serde(default)]
    pub admin_tokens: u32,
    /// Those an account of the provider, as an address at a covered
    /// domain, signs in to already.
    pub linked: u32,
    /// Those with no way to sign in yet (admin tokens made them): their
    /// first sign-in with the provider links it.
    pub first: u32,
    /// Accounts the rules cover now and would no longer: they sign in as
    /// they did before (those who still have a password, with it).
    pub released: u32,
    /// Active accounts the rules wouldn't cover: nothing changes for them.
    pub others: u32,
    /// The primary instance owner, when the rules would cover them: they
    /// keep their password and passkeys, the way in while the provider is
    /// down.
    pub owner: Option<SignInPerson>,
    /// What the change does to your own sign-in.
    pub you: SignInYou,
    /// The instance sends email: those whose password or passkeys stop
    /// working hear of it.
    pub email: bool,
}

impl SignInPreview {
    pub const LIMIT: usize = 200;
}

/// What a change to how people sign in does to the sign-in of the admin
/// who makes it ([`SignInPreview::you`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SignInYou {
    /// No rule would cover you.
    Outside,
    /// You are the primary instance owner: every way in stays yours.
    Owner,
    /// A rule would cover you, and the sign-in you made this change with
    /// meets it.
    Meets,
    /// A rule would cover you, and your sign-in doesn't meet it: the
    /// change waits until you sign in with its provider, as an address at
    /// one of its domains, so that it signs nobody out who can't sign in
    /// again.
    SignsOut,
}

/// In how many sessions Claude refuses a long-lived token before fctl marks
/// it ended, until an instance's admins choose another number
/// ([`InstanceSettings::claude_refusals`]).
pub const DEFAULT_CLAUDE_REFUSALS: u32 = 2;
/// The most they may choose.
pub const MAX_CLAUDE_REFUSALS: u32 = 5;

/// How many MiB one session snapshot may take until an instance's admins
/// choose another limit ([`InstanceSettings::max_snapshot_mb`]).
pub const DEFAULT_MAX_SNAPSHOT_MB: u32 = 200;
/// The most they may choose.
pub const MAX_SNAPSHOT_MB: u32 = 2048;

/// How many workspaces one person can be a member of until an instance's
/// admins choose another number ([`InstanceSettings::max_workspaces`]).
pub const DEFAULT_MAX_WORKSPACES: u32 = 5;

impl Default for InstanceSettings {
    fn default() -> Self {
        Self {
            publish_screenshots: false,
            require_two_factor: false,
            two_factor_google: false,
            verify_sensitive_actions: false,
            gravatar: true,
            export_interval_hours: 168,
            service_account_consent: true,
            members_create_workspaces: true,
            max_workspaces: DEFAULT_MAX_WORKSPACES,
            snapshots: true,
            max_snapshot_mb: DEFAULT_MAX_SNAPSHOT_MB,
            sign_in: Vec::new(),
            self_sign_up: true,
            claude_oversight: ClaudeOversight::Details,
            claude_limit_pauses: true,
            claude_instance_view: false,
            claude_refusals: DEFAULT_CLAUDE_REFUSALS,
            slack_match_email: false,
            browser_max_hours: 0,
            browser_idle_minutes: DEFAULT_BROWSER_IDLE_MINUTES,
            cli_max_days: 0,
            access_token_max_days: 0,
            member_access_tokens: true,
            networks: Vec::new(),
        }
    }
}

/// `PATCH /api/v1/admin/settings`: absent fields stay as they are.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateInstanceSettingsRequest {
    pub publish_screenshots: Option<bool>,
    pub require_two_factor: Option<bool>,
    pub two_factor_google: Option<bool>,
    /// Only the primary instance owner changes it.
    pub verify_sensitive_actions: Option<bool>,
    pub gravatar: Option<bool>,
    /// 0 to 8760.
    pub export_interval_hours: Option<u32>,
    pub service_account_consent: Option<bool>,
    pub members_create_workspaces: Option<bool>,
    /// 0: any number.
    pub max_workspaces: Option<u32>,
    pub snapshots: Option<bool>,
    /// 1 to [`MAX_SNAPSHOT_MB`].
    pub max_snapshot_mb: Option<u32>,
    /// Replaces the domains' rules: `[]` for none. One that would sign out
    /// the admin who saves it is refused ([`SignInYou::SignsOut`]).
    pub sign_in: Option<Vec<SignInRule>>,
    pub self_sign_up: Option<bool>,
    pub claude_oversight: Option<ClaudeOversight>,
    pub claude_limit_pauses: Option<bool>,
    pub claude_instance_view: Option<bool>,
    /// 1 to [`MAX_CLAUDE_REFUSALS`].
    pub claude_refusals: Option<u32>,
    pub slack_match_email: Option<bool>,
    /// 0 to [`MAX_BROWSER_MAX_HOURS`]. Saving a session policy ends at once
    /// the sign-ins and access tokens it doesn't let last
    /// ([`SessionPolicyPreview`]).
    pub browser_max_hours: Option<u32>,
    /// [`MIN_BROWSER_IDLE_MINUTES`] to [`DEFAULT_BROWSER_IDLE_MINUTES`].
    pub browser_idle_minutes: Option<u32>,
    /// 0 to [`MAX_CLI_MAX_DAYS`].
    pub cli_max_days: Option<u32>,
    /// 0 to [`MAX_ACCESS_TOKEN_DAYS`].
    pub access_token_max_days: Option<u32>,
    pub member_access_tokens: Option<bool>,
    /// Replaces the networks: `[]` for anywhere. Refused (`409`) where the
    /// caller's own address would be outside them, unless they're the
    /// primary instance owner.
    pub networks: Option<Vec<String>>,
}

// ───────────────────────────── workspaces ─────────────────────────────

/// The role every member of a workspace has in each of its projects, on top
/// of the role they have as the project's member.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum BaseRole {
    /// Members see the projects they are members of.
    #[default]
    None,
    /// Members see every project's sessions.
    Viewer,
    /// Members start sessions and message agents in every project.
    Editor,
    /// Members also change every project's settings, secrets and members.
    Maintainer,
}

impl BaseRole {
    pub const ALL: [Self; 4] = [Self::None, Self::Viewer, Self::Editor, Self::Maintainer];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Viewer => "viewer",
            Self::Editor => "editor",
            Self::Maintainer => "maintainer",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }

    /// The project role it gives.
    pub fn project_role(self) -> Option<ProjectRole> {
        match self {
            Self::None => None,
            Self::Viewer => Some(ProjectRole::Viewer),
            Self::Editor => Some(ProjectRole::Editor),
            Self::Maintainer => Some(ProjectRole::Maintainer),
        }
    }
}

/// A workspace, as its members see it (`GET /api/v1/workspaces`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct Workspace {
    pub id: WorkspaceId,
    /// URL-safe, unique per instance.
    pub slug: String,
    pub name: String,
    /// With `hex`, the workspace color nearest it, which apps before
    /// colors of their own show.
    pub color: WorkspaceColor,
    /// A color of its own, `#rrggbb`, in place of `color`. Absent: `color`;
    /// from control planes before colors of their own too.
    pub hex: Option<String>,
    /// Its avatar image, a path in the app; absent: its initials on its
    /// color.
    pub avatar_url: Option<String>,
    /// Your role in it.
    pub role: WorkspaceRole,
    /// The address you are a member as: the one its people see, and whose
    /// commit email credits you in its projects' commits.
    pub email: String,
    /// The role every member has in every project.
    pub base_role: BaseRole,
    /// Members need two-factor sign-in: an authenticator app or a passkey.
    /// Its admins chose that, or the instance requires it
    /// (`instance_requires_two_factor`).
    pub require_two_factor: bool,
    /// The instance requires two-factor sign-in, so every workspace does
    /// too, and its admins can't turn it off
    /// ([`InstanceSettings::require_two_factor`]).
    #[serde(default)]
    pub instance_requires_two_factor: bool,
    /// It requires two-factor sign-in, which you haven't set up, or its
    /// own sign-in requirement covers you and your sign-in doesn't meet it
    /// (`sign_in_blocked`): until then, its projects and sessions are
    /// closed to you.
    pub blocked: bool,
    /// Its own sign-in requirement: its members who are in it as an
    /// address at one of `domains` open it only with a sign-in made with
    /// `provider` as such an address (a passkey alone too, where
    /// `passkeys`). Members in it as other addresses sign in as the
    /// instance lets them. Absent: none ([`UpdateWorkspaceRequest::sign_in`]).
    pub sign_in: Option<SignInRule>,
    /// It's closed to you because of `sign_in`: you're in it as an address
    /// it covers, and this sign-in of yours was made another way. Signing
    /// in again with its provider opens it. Absent from control planes
    /// before it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub sign_in_blocked: bool,
    /// The Claude connection your sessions in it run on. Absent: your
    /// default one.
    pub claude: Option<CredentialId>,
    /// The primary admin.
    pub primary: Option<UserRef>,
    pub members: u32,
    pub projects: u32,
    pub runners: u32,
    /// Its runners that are online now.
    pub runners_online: u32,
    /// The GitHub accounts it works in.
    pub github: Vec<String>,
    /// Its admins skipped inviting people while setting it up, as in a
    /// workspace for one: the app's setup checklist leaves that step out.
    #[serde(default)]
    pub skip_invites: bool,
    /// Your sessions in it run only on runners you registered: not on the
    /// ones of its other people, which see a session's Claude token. False
    /// from control planes before it.
    #[serde(default)]
    pub own_runners: bool,
    /// Its admins let its projects have autopilots (experimental): agents
    /// that run a project, or the workspace, on their own. False from
    /// control planes before autopilots.
    #[serde(default)]
    pub autopilots: bool,
    /// Its sessions save snapshots as their sandboxes stop (their
    /// conversation and uncommitted work, encrypted), so that a session
    /// resumes on any runner as it was: on by default, where the instance
    /// keeps them ([`InstanceSettings::snapshots`]). False from control
    /// planes before snapshots.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub snapshots: bool,
    /// Days a session's snapshot stays after it was saved, 1 to 365: then
    /// it goes, and the session resumes elsewhere from its task and branch.
    /// Absent from control planes before snapshots.
    pub snapshot_days: Option<u32>,
    /// What its admins see of its members' Claude connections, and how
    /// they hear of those that run out or stop working: its members read it
    /// too. Absent from control planes before it.
    pub claude_oversight: Option<ClaudeOversightSettings>,
    /// Its own autopilot, which works in all its projects: the project it
    /// works from, and how it stands. Absent while it has none.
    pub autopilot: Option<WorkspaceAutopilot>,
    /// Its service accounts, with your answer to each: the programs of its
    /// own that start sessions for its people who allow them
    /// ([`crate::service_accounts::ServiceAccount`]). Empty while it has
    /// none, and from control planes before them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(as = "Option<Vec<crate::service_accounts::ServiceAccount>>", optional)
    )]
    pub service_accounts: Vec<crate::service_accounts::ServiceAccount>,
    pub created_at: Millis,
}

/// A workspace's autopilot, as its page shows it.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct WorkspaceAutopilot {
    /// The project it works from, whose Autopilot tab shows it.
    pub project_id: ProjectId,
    pub project_slug: String,
    pub project_name: String,
    pub state: crate::autopilot::AutopilotState,
    /// How many things it asks people now.
    #[serde(default)]
    pub asks: u32,
}

impl Workspace {
    pub fn to_ref(&self) -> WorkspaceRef {
        WorkspaceRef {
            id: self.id.clone(),
            slug: self.slug.clone(),
            name: self.name.clone(),
            color: self.color,
            hex: self.hex.clone(),
            avatar_url: self.avatar_url.clone(),
        }
    }
}

/// `GET /api/v1/workspaces`: yours, and the invitations waiting for you.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorkspaceList {
    pub workspaces: Vec<Workspace>,
    pub invitations: Vec<WorkspaceInvitation>,
    /// The most workspaces one person can be a member of, but the primary
    /// instance owner: the instance's [`InstanceSettings::max_workspaces`],
    /// 0 when it lets everyone be in any number (`unlimited` is then true).
    pub limit: u32,
    /// You can be in any number of workspaces: you are the primary instance
    /// owner (with a `limit` above 0, which holds everyone else), or the
    /// instance holds nobody to a number (`limit` 0).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub unlimited: bool,
    /// You may create workspaces (`POST /api/v1/workspaces`), within
    /// `limit`: everyone may, unless the instance lets only its admins
    /// ([`InstanceSettings::members_create_workspaces`]). False for a token
    /// limited to some projects, which creates none. True from control
    /// planes before it.
    #[serde(default = "yes")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub can_create: bool,
}

/// `POST /api/v1/workspaces`: you become its primary admin.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateWorkspaceRequest {
    pub name: String,
    /// Absent: made from the name.
    pub slug: Option<String>,
    /// Absent, with no `hex`: one your other workspaces don't have.
    pub color: Option<WorkspaceColor>,
    /// A color of its own, `#rrggbb` (or `#rgb`), in place of `color`.
    /// Control planes before colors of their own keep only `color`: send
    /// the workspace color nearest it there.
    pub hex: Option<String>,
    /// The address to be a member as, one of yours. Absent: your primary one.
    pub email: Option<String>,
}

/// `PATCH /api/v1/workspaces/{id}` (admins): absent fields stay as they are.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateWorkspaceRequest {
    pub name: Option<String>,
    pub slug: Option<String>,
    /// A workspace color, which takes the place of a color of its own.
    pub color: Option<WorkspaceColor>,
    /// A color of its own, `#rrggbb` (or `#rgb`), in place of `color`.
    /// Control planes before colors of their own keep only `color`: send
    /// the workspace color nearest it there. Empty: `color` decides.
    pub hex: Option<String>,
    pub base_role: Option<BaseRole>,
    /// Members need two-factor sign-in. Not `false` while the instance
    /// requires it: every workspace does then.
    pub require_two_factor: Option<bool>,
    /// Its own sign-in requirement ([`Workspace::sign_in`]): no `domains`
    /// stops requiring one. A provider the instance has set up (`google`).
    /// Refused (`409`) where it would close the workspace to the admin who
    /// saves it: they sign in with the provider first. Requiring less
    /// takes confirming it's you, where the instance asks for that.
    pub sign_in: Option<SignInRule>,
    /// Leave inviting people out of the app's setup checklist, or (`false`)
    /// ask for it again.
    pub skip_invites: Option<bool>,
    /// Let its projects have autopilots (experimental). Turning it off
    /// pauses those it has.
    pub autopilots: Option<bool>,
    /// Its sessions save snapshots ([`Workspace::snapshots`]). Turning it
    /// off deletes those it kept within the hour.
    pub snapshots: Option<bool>,
    /// See [`Workspace::snapshot_days`].
    pub snapshot_days: Option<u32>,
    /// What its admins see of members' Claude connections: no more than
    /// the instance lets them ([`ClaudeOversightSettings::most`]).
    pub claude_oversight: Option<ClaudeOversight>,
    /// Its admins see how often members' sessions paused on usage limits,
    /// where the instance lets them.
    pub claude_limit_pauses: Option<bool>,
    /// How its admins hear by email of members' Claude connections that
    /// run out or stop working.
    pub claude_admin_email: Option<ClaudeAdminEmail>,
}

/// What a workspace's sessions' snapshots take now
/// (`GET /api/v1/workspaces/{id}/snapshots`): the ones still kept, within
/// its days, in the control plane and in buckets of its runners' own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorkspaceSnapshots {
    /// The instance keeps snapshots ([`InstanceSettings::snapshots`]):
    /// while it doesn't, no session saves one, whatever the workspace says.
    pub instance: bool,
    /// The most MiB one may take in the control plane
    /// ([`InstanceSettings::max_snapshot_mb`]); a bucket's runners set
    /// their own.
    pub max_mb: u32,
    /// The ones the control plane keeps.
    pub kept: SnapshotCount,
    /// The ones in buckets of the organization's own, by bucket, the
    /// largest first.
    pub buckets: Vec<BucketSnapshots>,
}

/// How many snapshots, and their bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SnapshotCount {
    pub count: u32,
    pub bytes: u64,
}

/// The snapshots in one bucket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BucketSnapshots {
    /// `s3://bucket`.
    pub bucket: String,
    pub count: u32,
    pub bytes: u64,
}

/// Someone in a workspace.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct WorkspaceMember {
    pub user: UserRef,
    /// The address they are a member as.
    pub email: String,
    pub role: WorkspaceRole,
    /// They have two-factor sign-in: an authenticator app or a passkey.
    /// For the workspace's admins only.
    pub two_factor: Option<bool>,
    pub added_by: Option<UserRef>,
    pub joined_at: Millis,
}

/// `GET /api/v1/workspaces/{id}/members`: its members, and the invitations
/// nobody has answered yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorkspaceMemberList {
    pub members: Vec<WorkspaceMember>,
    pub invitations: Vec<WorkspaceInvitation>,
}

/// An invitation to join a workspace, for an email address.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct WorkspaceInvitation {
    pub id: WorkspaceInviteId,
    pub workspace: WorkspaceRef,
    pub email: String,
    pub role: WorkspaceRole,
    pub invited_by: Option<UserRef>,
    pub created_at: Millis,
    pub expires_at: Millis,
    /// The workspace requires two-factor sign-in, which the invited person
    /// hasn't set up: joining waits for it.
    pub needs_two_factor: bool,
    /// Whether it was emailed (when it was just made).
    pub emailed: Option<bool>,
    /// The workspace's service accounts, which start sessions for its
    /// people who allow them: what joining it means, said before they join.
    /// Empty while it has none, and from control planes before them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(
            as = "Option<Vec<crate::service_accounts::ServiceAccountRef>>",
            optional
        )
    )]
    pub service_accounts: Vec<crate::service_accounts::ServiceAccountRef>,
}

/// `POST /api/v1/workspaces/{id}/invitations` (admins).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct InviteToWorkspaceRequest {
    /// An address on the instance: one an account has, or one its
    /// allowlist admits.
    pub email: String,
    /// `member` when absent; `admin` makes them an admin.
    pub role: Option<WorkspaceRole>,
}

/// `PATCH /api/v1/workspaces/{id}/members/{user}` (admins): `admin` or
/// `member`. The primary admin hands their role over instead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UpdateWorkspaceMemberRequest {
    pub role: WorkspaceRole,
}

/// Hands the primary admin role over, of a workspace
/// (`POST /api/v1/workspaces/{id}/transfer`) or of the instance
/// (`POST /api/v1/admin/transfer`): to someone who is an admin already. The
/// one who hands it over stays an admin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TransferRequest {
    pub user_id: UserId,
}

/// `PATCH /api/v1/workspaces/{id}/membership`: your own preferences there.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateMembershipRequest {
    /// The Claude connection your sessions there run on; an empty string
    /// goes back to your default one.
    pub claude: Option<String>,
    /// Its projects in the order you want them (ids or slugs), in lists
    /// and the app's sidebar: the ones named first, then the others as
    /// they were.
    pub project_order: Option<Vec<String>>,
    /// Run your sessions there only on runners you registered
    /// ([`Workspace::own_runners`]). Turning it on stops the ones running
    /// on other people's runners; they resume on yours.
    pub own_runners: Option<bool>,
}

/// `PUT /api/v1/me/workspace-order`: your workspaces in the order you want
/// them (ids or slugs), in lists and the app's sidebar: the ones named
/// first, then the others as they were. Returns them in their new order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorkspaceOrderRequest {
    pub workspaces: Vec<String>,
}

/// `DELETE /api/v1/workspaces/{id}` (its primary admin) and
/// `DELETE /api/v1/admin/workspaces/{id}` (instance admins): the name,
/// typed to confirm.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeleteWorkspaceRequest {
    pub name: String,
}

/// Whether a workspace may use a GitHub account yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum GithubConnectionStatus {
    /// Its projects use the account's repositories.
    Active,
    /// One of its admins asked an instance admin, who hasn't approved it:
    /// only from control planes before workspaces connected accounts
    /// themselves.
    Requested,
}

impl GithubConnectionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Requested => "requested",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(Self::Active),
            "requested" => Some(Self::Requested),
            _ => None,
        }
    }
}

/// A GitHub account a workspace works in: one the instance's GitHub App is
/// installed on.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct GithubConnection {
    /// The account's login.
    pub account: String,
    /// The repositories of it the workspace's projects may use. Absent:
    /// every one the app reaches there.
    pub repos: Option<Vec<String>>,
    pub status: GithubConnectionStatus,
    /// The workspace's admin who connected it (or asked an instance admin
    /// to, before workspaces connected accounts themselves).
    pub requested_by: Option<UserRef>,
    /// The instance admin who approved it, for connections from before
    /// workspaces connected accounts themselves.
    pub approved_by: Option<UserRef>,
    /// The GitHub account its admin signed in to GitHub as, which showed
    /// fctl what they may connect. Absent for connections from before that.
    pub github_user: Option<String>,
    pub created_at: Millis,
}

/// `GET /api/v1/workspaces/{id}/github`.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct WorkspaceGithub {
    /// The instance has a GitHub App.
    pub configured: bool,
    pub app_slug: Option<String>,
    /// Installs the app on another account, or gives it more repositories,
    /// and comes back here through a GitHub sign-in, after which you choose
    /// what the workspace works in: for the workspace's admins.
    pub install_url: Option<String>,
    pub connections: Vec<GithubConnection>,
    /// Always false: connecting an account takes signing in to GitHub
    /// instead (older control planes asked an instance admin to approve
    /// it).
    pub approval_required: bool,
    /// Accounts can be connected here: the instance signs people in to
    /// GitHub with its GitHub App's client ID and secret. Without them,
    /// the workspace keeps the accounts it has.
    #[serde(default)]
    pub can_connect: bool,
    /// What your GitHub sign-ins showed you may connect here, while you
    /// choose. Only yours, for the workspace's admins.
    #[serde(default)]
    pub offers: Vec<GithubOffer>,
}

/// What you may connect of a GitHub account to a workspace, as the GitHub
/// sign-in you just made showed it, until `expires_at`:
/// `POST /api/v1/workspaces/{id}/github/offers/{account}` connects what you
/// choose of it ([`ChooseGithubRepos`]), and
/// `DELETE /api/v1/workspaces/{id}/github/offers/{account}` nothing.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct GithubOffer {
    /// The account's login.
    pub account: String,
    /// `Organization` or `User`.
    pub account_type: Option<String>,
    /// The GitHub account you signed in to GitHub as.
    pub github_user: String,
    /// You may connect every repository of it, also those the app reaches
    /// there later: it is your own account, or an organization whose every
    /// repository the app reaches and you are an admin of.
    pub all: bool,
    /// The repositories of it you may connect: those the app reaches that
    /// you are an admin of, in alphabetical order.
    pub repos: Vec<String>,
    /// How many more repositories the app reaches there that you can see
    /// but aren't an admin of.
    pub others: u32,
    pub expires_at: Millis,
}

/// `POST /api/v1/workspaces/{id}/github/offers/{account}` (admins): connect
/// what you choose of an account your GitHub sign-in offered you
/// ([`GithubOffer`]). The answer is the workspace's [`WorkspaceGithub`].
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ChooseGithubRepos {
    /// These of its repositories, from the offer's. Absent: every
    /// repository, also those the app reaches there later, where the offer
    /// has it.
    pub repos: Option<Vec<String>>,
}

/// `GET /api/v1/workspaces/{id}/github/review-app`: the GitHub App review
/// agents post their reviews as where it's installed (`fctl-review` on
/// app.fctl.sh), so that people tell them apart from what the instance's
/// agents write as its GitHub App, and where it is among the accounts the
/// workspace works in. Where it isn't, reviews post as the GitHub App.
/// Installing it on an account is all it takes: fctl uses it only on the
/// repositories the workspace connected through the GitHub App.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct WorkspaceReviewApp {
    /// The instance has a review app. Without one, every review posts as
    /// the GitHub App.
    pub configured: bool,
    /// The review app.
    pub app: Option<GithubAppRef>,
    /// The instance's GitHub App, which its agents act as on GitHub, and
    /// which posts the reviews where the review app isn't installed.
    pub github_app: Option<GithubAppRef>,
    /// Where the review app is, on each account the workspace works in, in
    /// the order it connected them. Empty without a review app.
    pub accounts: Vec<ReviewAppAccount>,
    /// Why fctl can't sign in to GitHub as the review app, so that every
    /// review posts as the GitHub App and its accounts are `unknown`: its
    /// private key isn't one fctl reads, or GitHub refuses it. It names
    /// what the instance's admins fix, for everyone who sees the accounts;
    /// absent from control planes before it.
    pub problem: Option<String>,
}

/// A GitHub App of the instance's.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct GithubAppRef {
    /// Its slug: its bot is `<slug>[bot]` and its page
    /// `https://github.com/apps/<slug>`.
    pub slug: String,
    /// Its logo, on avatars.githubusercontent.com.
    pub avatar_url: Option<String>,
}

/// The review app on one of a workspace's GitHub accounts
/// ([`WorkspaceReviewApp`]).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ReviewAppAccount {
    /// The account's login, as the workspace connected it.
    pub account: String,
    pub state: ReviewAppState,
    /// The repositories of the account that the workspace's projects may
    /// write to and the review app doesn't reach, whose reviews post as
    /// the GitHub App: where it's installed on some of the account's
    /// repositories (`partly`).
    #[serde(default)]
    pub unreached: Vec<String>,
    /// Installs the review app on the account, or chooses its repositories
    /// there where it's installed, on GitHub, which comes back to the
    /// workspace's GitHub tab: for the workspace's admins.
    pub install_url: Option<String>,
}

/// Whether the review app is installed on one of a workspace's accounts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ReviewAppState {
    /// It's installed there and reaches every repository there that the
    /// workspace's projects may write to: their reviews post as it.
    Installed,
    /// It's installed there, but doesn't reach some of those repositories
    /// ([`ReviewAppAccount::unreached`]).
    Partly,
    /// It isn't installed there: reviews post as the GitHub App.
    NotInstalled,
    /// GitHub didn't say.
    Unknown,
}

/// `POST /api/v1/workspaces/{id}/github/connect` (admins): connect an
/// account the instance's GitHub App is installed on. The answer is a link
/// ([`ConnectGithubLink`]) to a GitHub sign-in that shows fctl what you
/// may connect there.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ConnectGithubRequest {
    /// The account's login. Absent: every account GitHub shows you the app
    /// on, to choose from.
    pub account: Option<String>,
    /// Only these repositories of it, connected once you have signed in
    /// as far as GitHub says you may. Absent: you choose from the ones you
    /// may connect after signing in ([`GithubOffer`]).
    pub repos: Option<Vec<String>>,
}

/// Where connecting an account goes on: open it in a browser signed in to
/// fctl as you. GitHub asks you to sign in, which shows fctl what you may
/// connect: every repository of your own account, or of an organization
/// whose every repository the app reaches and you are an admin of;
/// otherwise the repositories you are an admin of. The browser comes back
/// to the workspace's GitHub tab, where you choose from it, unless you
/// named the repositories.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ConnectGithubLink {
    pub url: String,
    /// It works until then.
    pub expires_at: Millis,
}

/// `GET /api/v1/admin/github` (instance admins): the accounts the
/// instance's GitHub App is installed on, and the workspaces that use
/// each. Workspaces' admins connect them; instance admins can take one
/// from a workspace.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct GithubInstallations {
    pub configured: bool,
    pub app_slug: Option<String>,
    /// Where to install the app on more accounts: only from older control
    /// planes, since workspaces install it themselves.
    pub install_url: Option<String>,
    pub installations: Vec<GithubInstallation>,
}

/// An account the instance's GitHub App is installed on, or that a
/// workspace names although the app isn't installed there (any more).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct GithubInstallation {
    pub account: String,
    /// `Organization` or `User`.
    pub account_type: Option<String>,
    /// Absent: the app isn't installed there.
    pub installation_id: Option<u64>,
    /// `all` or `selected`: the repositories the account gave the app.
    pub repository_selection: Option<String>,
    pub installed_at: Option<Millis>,
    pub workspaces: Vec<GithubWorkspaceConnection>,
}

/// A workspace that uses an account.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct GithubWorkspaceConnection {
    pub workspace: WorkspaceRef,
    pub repos: Option<Vec<String>>,
    pub status: GithubConnectionStatus,
    /// Its admin who connected it.
    pub requested_by: Option<UserRef>,
    /// The GitHub account they signed in to GitHub as.
    pub github_user: Option<String>,
    pub created_at: Millis,
}

/// A workspace, as instance admins see it: what it is and who runs it,
/// not what is in it.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AdminWorkspace {
    pub workspace: WorkspaceRef,
    pub primary: Option<UserRef>,
    pub members: u32,
    pub projects: u32,
    pub runners: u32,
    pub github: Vec<String>,
    /// Members need two-factor sign-in: its admins chose that, or the
    /// instance requires it.
    pub require_two_factor: bool,
    pub created_at: Millis,
    /// Your role in it, when you are a member.
    pub role: Option<WorkspaceRole>,
    /// Its primary admin's account is disabled or gone, so nobody can hand
    /// the role over: an instance admin gives it to one of `candidates`.
    #[serde(default)]
    pub needs_primary: bool,
    /// Its members with active accounts, admins first, when it needs a
    /// primary admin.
    #[serde(default)]
    pub candidates: Vec<UserRef>,
}

/// `GET /api/v1/admin/workspaces`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AdminWorkspaceList {
    pub workspaces: Vec<AdminWorkspace>,
}

// ───────────────────────────── runners ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RunnerStatus {
    Online,
    Offline,
    Disabled,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct Runner {
    pub id: RunnerId,
    pub name: String,
    pub status: RunnerStatus,
    pub version: Option<String>,
    pub hostname: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub driver: Option<String>,
    pub drivers: Vec<DriverInfo>,
    pub capacity: u32,
    pub active_sessions: u32,
    /// The machine's CPUs and memory (MiB).
    pub cpus: Option<u32>,
    pub memory_mb: Option<u64>,
    /// Free memory and disk (MiB) at its last heartbeat, while it is connected.
    pub memory_available_mb: Option<u64>,
    pub disk_available_mb: Option<u64>,
    /// The free disk (MiB) its host keeps: while `disk_available_mb` is
    /// below it, no new session starts on it. Absent when it keeps none,
    /// and from older hosts.
    pub min_free_disk_mb: Option<u64>,
    /// How short of room it is on its disk (`fctl_domain::disk::room`):
    /// below its floor, or nearly out. Absent while it has room, and from
    /// older control planes.
    pub disk_room: Option<crate::runner::DiskRoom>,
    /// What it gives each sandbox (absent from older hosts).
    pub sandbox: Option<SandboxLimits>,
    /// The image it gives sessions whose project sets none.
    pub image: Option<String>,
    /// The other images it runs, as its hello says ([`HostHello`]).
    /// Absent: any image.
    ///
    /// [`HostHello`]: crate::runner::HostHello
    pub allowed_images: Option<Vec<String>>,
    /// The repositories it builds images from. Absent: none.
    pub allowed_builds: Option<Vec<String>>,
    /// Its labels: those of its pool ([`EnrollmentToken::labels`]) and
    /// those its host sets in `host.toml`. Projects that ask for labels
    /// (`ProjectSettings::runner_labels`) run only on runners with them all.
    pub labels: Vec<String>,
    /// The pool it is in: the enrollment token it enrolled with, whose
    /// labels it carries and whose placement it follows. Absent for
    /// runners that were registered rather than enrolled, once that token
    /// is deleted, and from control planes before pools.
    pub pool: Option<RunnerPool>,
    pub last_seen_at: Option<Millis>,
    pub created_at: Millis,
    pub created_by: Option<UserRef>,
    /// Set while the runner drains: no new session starts on it, and the
    /// sessions it has carry on there. Absent otherwise, and from control
    /// planes that can't drain runners.
    pub drain: Option<RunnerDrain>,
    /// The workspaces whose sessions it runs, of the ones you can see.
    /// Sessions start only on runners of their workspace. Absent from
    /// control planes before workspaces, which may still answer the web
    /// app while an instance upgrades.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<WorkspaceRef>>", optional))]
    pub workspaces: Vec<WorkspaceRef>,
    /// Whether you may add it to your workspaces and remove it from any:
    /// you registered it.
    #[serde(default)]
    pub yours: bool,
    /// Of `workspaces`, the ones where it runs only its owner's sessions:
    /// they added it for their own. In the others it runs everyone's.
    /// Absent from control planes before it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<WorkspaceId>>", optional))]
    pub personal: Vec<WorkspaceId>,
    /// The Claude token its host keeps for its owner (`fctl host claude
    /// set-token`), shown to them alone: when it was saved, or no time
    /// while it keeps none. Absent for other people, from hosts too old to
    /// keep one, and from control planes before it.
    pub claude_token: Option<RunnerClaudeToken>,
    /// The bucket its host keeps its sessions' snapshots in, with why its
    /// last upload or download failed while it does
    /// ([`HostHello::snapshot_store`]). Absent where they go to the control
    /// plane.
    ///
    /// [`HostHello::snapshot_store`]: crate::runner::HostHello::snapshot_store
    pub snapshot_store: Option<crate::runner::SnapshotStore>,
    /// Whether its host updates its fctl to the control plane's version by
    /// itself ([`HostHello::auto_update`]). Absent from older hosts and
    /// control planes.
    ///
    /// [`HostHello::auto_update`]: crate::runner::HostHello::auto_update
    pub auto_update: Option<bool>,
    /// Whether no new session starts on it while the driver it uses isn't
    /// ready (`drivers` says why), rather than start there and fail: its
    /// host keeps the control plane told of its drivers
    /// ([`FEATURE_DRIVERS`]). Absent from older hosts and control planes.
    ///
    /// [`FEATURE_DRIVERS`]: crate::runner::FEATURE_DRIVERS
    pub waits_for_driver: Option<bool>,
    /// The workspace it enrolled in with one of its enrollment tokens
    /// (`fctl host install --enroll`), and the only one whose sessions it
    /// runs. Without `created_by`, it belongs to the workspace: its admins
    /// manage it, and it runs everyone's sessions there. With `created_by`,
    /// it belongs to that person, who made the token for their own
    /// sessions: it runs only theirs there (`personal`). Absent for runners
    /// that were registered rather than enrolled, and from control planes
    /// before enrollment tokens.
    pub workspace: Option<WorkspaceRef>,
    /// How it enrolled, for those who approve it (its workspace's admins,
    /// or its owner when it is theirs) and instance admins. Absent for
    /// other people and for runners that didn't enroll.
    pub enrollment: Option<RunnerEnrollment>,
    /// Set while it waits for approval (its enrollment token requires
    /// that): by an admin of its workspace, or by its owner when it is
    /// theirs. When it is removed unless approved. It runs nothing and gets
    /// no credentials until then. Absent once approved, and for runners
    /// that needed no approval.
    pub pending_until: Option<Millis>,
    /// It is removed once it has been offline this many minutes, as its
    /// enrollment token said. Absent: it stays until someone removes it.
    pub remove_offline_after_minutes: Option<u32>,
    /// How its microVMs are, for a runner whose host runs sessions in AWS
    /// Lambda MicroVMs: counts, its image and what stops it, without the
    /// list of microVMs (`GET /api/v1/runners/{id}/microvms` has it).
    /// Absent for other runners.
    pub microvms: Option<crate::microvm::MicrovmReport>,
    /// Whether it has microVM settings (`PUT /api/v1/runners/{id}/microvms`),
    /// for those who manage it. Absent for other runners and people.
    pub microvms_configured: Option<bool>,
}

/// A runner's microVMs: their settings, for those who manage it, and how
/// they are, with every one of them and the sessions they run
/// (`GET /api/v1/runners/{id}/microvms`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct RunnerMicrovms {
    pub runner: RunnerId,
    /// Absent while nobody has set them.
    pub settings: Option<crate::microvm::MicrovmSettings>,
    /// When they were last changed, and by whom.
    pub updated_at: Option<Millis>,
    pub updated_by: Option<UserRef>,
    /// What its host said last, while it is connected or was recently.
    pub report: Option<crate::microvm::MicrovmReport>,
    /// The sessions its microVMs run, of those you can see.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<MicrovmSessionRef>>", optional))]
    pub sessions: Vec<MicrovmSessionRef>,
    /// Whether you may change the settings: you manage the runner.
    #[serde(default)]
    pub manage: bool,
}

/// A session one of a runner's microVMs runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MicrovmSessionRef {
    pub id: SessionId,
    /// Sequential per project (`#12`).
    pub number: u32,
    pub title: String,
    /// Its project's slug and name.
    pub project_slug: String,
    pub project_name: String,
    pub status: SessionStatus,
}

/// `PUT /api/v1/runners/{id}/microvms`: the settings of a runner's
/// microVMs, all of them. Its host gets them at once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PutRunnerMicrovmsRequest {
    pub settings: crate::microvm::MicrovmSettings,
}

/// How a runner enrolled in its workspace: what its workspace's admins see
/// when they approve it, and after.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct RunnerEnrollment {
    /// The enrollment token it used. Absent once that token is deleted (a
    /// revoked or expired one goes 90 days after its last runner).
    pub token_id: Option<EnrollmentTokenId>,
    /// That token's name, as it was made.
    pub token_name: Option<String>,
    /// The address the host enrolled from.
    pub address: Option<String>,
    /// Where that address is, as the control plane's network sees it
    /// ("Stockholm, SE"). Absent where it doesn't say.
    pub location: Option<String>,
}

/// The pool a runner is in: the enrollment token it enrolled with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunnerPool {
    pub id: EnrollmentTokenId,
    pub name: String,
}

/// What a host says about its machine as it enrolls, before its first
/// hello: the runners list shows it until the host connects.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct RunnerFacts {
    /// Its fctl version.
    pub version: Option<String>,
    pub hostname: Option<String>,
    /// `macos` or `linux`.
    pub os: Option<String>,
    /// `aarch64` or `x86_64`.
    pub arch: Option<String>,
    /// The driver it runs sessions with.
    pub driver: Option<String>,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u64>,
    /// The most sessions it runs at once.
    pub capacity: Option<u32>,
}

/// `POST /api/v1/runner/enroll`, with an enrollment token (`fctl_et_…`) as
/// the bearer token: the machine registers itself as a runner of the
/// token's workspace, and gets a runner token of its own
/// ([`RunnerRegistration`]). The enrollment token goes no further.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct EnrollRunnerRequest {
    /// The runner's name (the host's default: its hostname).
    pub name: String,
    pub facts: Option<RunnerFacts>,
}

/// `GET /api/v1/runner/enroll`, with an enrollment token: the workspace a
/// machine would enroll in, and how, so that `fctl host install --enroll`
/// says what it does before it does it. A token that can't enroll another
/// runner (revoked, expired, or as many runners as it may) is refused with
/// the reason.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct EnrollmentInfo {
    pub workspace: WorkspaceRef,
    /// The enrollment token's name.
    pub name: String,
    /// The person whose runners it enrolls, for their own sessions in the
    /// workspace ([`EnrollmentToken::personal`]). Absent: the workspace's
    /// own runners, for everyone's sessions there.
    pub owner: Option<UserRef>,
    /// The runners it enrolls wait for approval: by an admin of the
    /// workspace, or by `owner`.
    pub approval: bool,
    pub expires_at: Option<Millis>,
    pub max_runners: Option<u32>,
    /// The runners it enrolled that are still there.
    pub runners: u32,
    pub remove_offline_after_minutes: Option<u32>,
    /// The labels the runners it enrolls carry ([`EnrollmentToken::labels`]).
    /// Absent (none) from control planes before pools.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub labels: Vec<String>,
    /// Absent (spread) from control planes before pools.
    #[serde(default, deserialize_with = "spread_if_unknown")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Placement>", optional))]
    pub placement: Placement,
}

/// A workspace's enrollment token: machines that autoscaling creates, or
/// that someone sets up without signing in, enroll with it as runners of
/// the workspace (`fctl host install --enroll`). Its admins make them on
/// the Runners tab or with `fctl runners enrollment-tokens create`, for
/// everyone's sessions, and any member makes them for their own.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct EnrollmentToken {
    pub id: EnrollmentTokenId,
    /// What it is for ("Build fleet"), which the runners it enrolls show.
    pub name: String,
    /// For its maker's own sessions: the runners it enrolls belong to
    /// `created_by` and run only their sessions in the workspace, so they
    /// count as their runners for **Only on my runners** and for a Claude
    /// token kept on their runners. Otherwise they belong to the workspace
    /// and run everyone's sessions there. Absent (false) from control
    /// planes before it, whose tokens are all for everyone's.
    #[serde(default)]
    pub personal: bool,
    /// The runners it enrolls wait for approval before they run anything:
    /// by an admin of the workspace, or, for `personal`, by its maker.
    pub approval: bool,
    /// The most runners it enrolls that may be there at once: removed,
    /// rejected and expired ones don't count. Absent: no limit.
    pub max_runners: Option<u32>,
    /// The runners it enrolls are removed once they have been offline this
    /// many minutes, of which the control plane was up: a minute to 30
    /// days. Absent: they stay until someone removes them.
    pub remove_offline_after_minutes: Option<u32>,
    /// Absent: it never expires.
    pub expires_at: Option<Millis>,
    pub created_at: Millis,
    pub created_by: Option<UserRef>,
    /// When it last enrolled a runner.
    pub last_used_at: Option<Millis>,
    /// Revoked: it enrolls no more runners, and those it enrolled stay.
    pub revoked_at: Option<Millis>,
    pub revoked_by: Option<UserRef>,
    /// The runners it enrolled that are still there.
    pub runners: u32,
    /// Of those, the ones that wait for approval.
    pub pending: u32,
    /// The labels every runner it enrolls carries, beside those its host
    /// sets in `host.toml`: its runners are a pool, which projects choose
    /// by these labels (`ProjectSettings::runner_labels`). The control
    /// plane takes them from the token, never from a host, so no machine
    /// joins a pool it didn't enroll in. Absent (none) from control planes
    /// before pools.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub labels: Vec<String>,
    /// How its runners take the sessions that more than one of them
    /// could run. Absent (spread) from control planes before pools.
    #[serde(default, deserialize_with = "spread_if_unknown")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Placement>", optional))]
    pub placement: Placement,
}

/// How a pool's runners (an enrollment token's) take the sessions that
/// more than one of them could run: the session's home runner, its size
/// and its image come first either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// The least busy runner with room: sessions spread across the pool,
    /// as on runners that aren't in one.
    #[default]
    Spread,
    /// The busiest runner that still has room: sessions fill one runner
    /// before the next, so that in a pool that grows and shrinks some
    /// runners empty out and can go. Runners that spread take a session
    /// before ones that pack it, so that a fixed fleet runs what it can
    /// before a pool that grows adds machines.
    Packed,
}

impl Placement {
    pub const ALL: [Self; 2] = [Self::Spread, Self::Packed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spread => "spread",
            Self::Packed => "packed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s.trim())
    }
}

/// A [`Placement`] that a newer version may have stored or sent, which
/// reads as spread when this version doesn't know it.
fn spread_if_unknown<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Placement, D::Error> {
    let v: Option<String> = Option::deserialize(d)?;
    Ok(v.and_then(|v| Placement::parse(&v)).unwrap_or_default())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EnrollmentTokenList {
    /// Newest first.
    pub tokens: Vec<EnrollmentToken>,
}

/// `POST /api/v1/workspaces/{id}/enrollment-tokens`: its admins make
/// tokens for everyone's sessions, and any member for their own.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateEnrollmentTokenRequest {
    pub name: String,
    /// See [`EnrollmentToken::personal`]. Absent: for your own sessions
    /// when you are a member, for everyone's when you are an admin; only
    /// admins make tokens for everyone's.
    pub personal: Option<bool>,
    /// Hours until it expires, at most a year. Absent: never.
    pub expires_in_hours: Option<u32>,
    /// See [`EnrollmentToken::max_runners`].
    pub max_runners: Option<u32>,
    /// See [`EnrollmentToken::approval`]. Absent: no approval.
    pub approval: Option<bool>,
    /// See [`EnrollmentToken::remove_offline_after_minutes`].
    pub remove_offline_after_minutes: Option<u32>,
    /// See [`EnrollmentToken::labels`]. Absent: none.
    pub labels: Option<Vec<String>>,
    /// See [`EnrollmentToken::placement`]. Absent: packed for a token that
    /// removes offline runners, whose pool grows and shrinks, else spread
    /// (`fctl_domain::pools::default_placement`).
    pub placement: Option<Placement>,
}

/// `PATCH /api/v1/workspaces/{id}/enrollment-tokens/{token}`: changes a
/// pool as it runs, for those who may revoke its token. Its runners carry
/// the new labels and placement at once. Absent fields stay as they are.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateEnrollmentTokenRequest {
    pub name: Option<String>,
    /// Replaces its labels; empty takes them all away.
    pub labels: Option<Vec<String>>,
    pub placement: Option<Placement>,
    /// The most runners it keeps enrolled at once; 0 for no limit. Fewer
    /// than it has removes none: it enrolls no more until some go.
    pub max_runners: Option<u32>,
}

/// A new enrollment token, with its secret (`fctl_et_…`), shown once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CreatedEnrollmentToken {
    pub token: EnrollmentToken,
    pub secret: String,
}

/// `POST /api/v1/runner/sessions/{id}/snapshots/{snapshot}`, with the
/// runner token, once every part is uploaded (`PUT
/// …/snapshots/{snapshot}/parts/{n}`): the snapshot becomes the session's,
/// in place of the one before.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SnapshotCommit {
    pub saved: crate::agent::SnapshotSaved,
    /// Its parts in the control plane: 0 when it is in a bucket.
    pub parts: u32,
    /// Where it is when the host kept it in a bucket of its own
    /// (`s3://bucket/key`), with no part uploaded: the control plane keeps
    /// only that, its size and its checksum.
    pub location: Option<String>,
}

/// What committing a snapshot answers
/// (`POST /api/v1/runner/sessions/{id}/snapshots/{snapshot}`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapshotCommitted {
    pub ok: bool,
    /// Where the session's snapshot before it is, when a host kept that one
    /// in a bucket of its own: the host deletes it when the bucket is its
    /// own too. Absent from older control planes.
    pub replaced: Option<String>,
}

/// A runner that drains.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct RunnerDrain {
    /// When it started draining.
    pub since: Millis,
    /// The admin who drained it. Absent when its host did (`fctl host drain`).
    pub by: Option<UserRef>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunnerList {
    pub runners: Vec<Runner>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateRunnerRequest {
    pub name: String,
    /// The workspace (id or slug) whose sessions it runs. Absent: the one
    /// workspace you are an admin of, else the one you are a member of.
    pub workspace: Option<String>,
    /// It runs only your sessions in `workspace`. Absent: only yours when
    /// you are a member there, everyone's when you are an admin; only
    /// admins add runners for everyone's.
    pub personal: Option<bool>,
}

/// `PUT /api/v1/workspaces/{id}/runners/{runner}`: whose sessions there
/// your runner runs. Without a body, as with `personal` absent.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AddRunnerRequest {
    /// Only your sessions there. Absent: only yours when you are a member,
    /// everyone's when you are an admin; only admins add runners for
    /// everyone's.
    pub personal: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunnerRegistration {
    pub runner: Runner,
    /// `fctl_rt_…`; shown once. Goes into the host's config.
    pub token: String,
}

#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateRunnerRequest {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    /// Drain the runner (no new sessions start on it), or stop draining it.
    pub draining: Option<bool>,
}

/// `POST /api/v1/runner/drain`, with the runner token: a host drains itself,
/// or stops draining.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct DrainRequest {
    pub draining: bool,
    /// Also stop the sessions it runs now (`fctl host uninstall`): their
    /// agents stop and push their work, and from then on the sessions
    /// whose sandboxes it has resume on other runners.
    #[serde(default)]
    pub stop_sessions: Option<bool>,
}

/// `GET /api/v1/runner`, with the runner token: the runner as the control
/// plane sees it, and the sessions it runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunnerDetail {
    pub runner: Runner,
    pub sessions: Vec<RunnerSession>,
    /// The autopilots that are on whose own session keeps its sandbox on
    /// the runner, and whose next wake resumes that session here, between
    /// turns too. While the runner drains, only those paused there
    /// mid-turn: the others' next wake, once their turn has ended, starts a
    /// fresh session on another runner. Absent from older control planes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<RunnerAutopilot>>", optional))]
    pub autopilots: Vec<RunnerAutopilot>,
}

/// An autopilot whose own session's sandbox is on a runner.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct RunnerAutopilot {
    /// Its own session, as it stands: it may run here now, or have
    /// stopped between wakes.
    pub session: RunnerSession,
    /// The project's autopilot, or its workspace's.
    pub scope: crate::autopilot::AutopilotScope,
    /// When fctl wakes it next, unless something needs it sooner.
    pub wake_at: Option<Millis>,
}

/// What a pool needs now, for whatever scales it: `GET
/// /api/v1/runner/enroll/demand` with its enrollment token, and each pool
/// of `GET /api/v1/workspaces/{id}/runners/demand`. Counts only, never
/// sessions, projects or people: its token's holder learns nothing they
/// couldn't learn by running the pool.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct PoolDemand {
    pub pool: PoolInfo,
    pub runners: PoolRunners,
    pub slots: PoolSlots,
    pub waiting: PoolWaiting,
    /// How many runners would run every session its runners run and every
    /// one that waits that it could run, at the capacity its runners
    /// announce, within its `max_runners`: what to scale it to. KEDA's
    /// metrics-api scaler reads it with `valueLocation: wanted`.
    pub wanted: u32,
    /// What its runners announced last, which `wanted` and `waiting`
    /// count with while none is online, so that it scales up from none.
    /// Absent until a runner of it has connected.
    pub shape: Option<PoolShape>,
    /// When the control plane counted.
    pub at: Millis,
}

/// A pool: an enrollment token and the runners it enrolled.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct PoolInfo {
    /// Its enrollment token's id and name.
    pub id: EnrollmentTokenId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub labels: Vec<String>,
    #[serde(default, deserialize_with = "spread_if_unknown")]
    pub placement: Placement,
    /// The most runners it may have at once. Absent: no limit.
    pub max_runners: Option<u32>,
    /// For a token its maker made for their own sessions: them, whose
    /// sessions alone its runners run.
    pub owner: Option<UserRef>,
    /// Its token enrolls no more runners: revoked or expired. The runners
    /// it enrolled stay in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub closed: bool,
}

/// A pool's runners, by what they do now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PoolRunners {
    /// Connected and taking sessions: approved, not draining, with a
    /// driver that is ready.
    pub online: u32,
    /// Of those, the ones that run a session.
    pub busy: u32,
    /// Connected and draining: they take no new sessions.
    pub draining: u32,
    /// Enrolled, and waiting for approval.
    pub pending: u32,
    /// Enrolled and never connected yet: machines on their way up.
    pub starting: u32,
    /// Connected before, and not now.
    pub offline: u32,
}

/// A pool's sessions slots, on its runners that take sessions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PoolSlots {
    /// The most sessions they run at once, together.
    pub capacity: u32,
    /// The sessions its runners run now, draining ones' too.
    pub busy: u32,
    /// The sessions they could start now.
    pub free: u32,
}

/// Sessions that wait for a runner.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct PoolWaiting {
    /// How many. A pool counts those it could run that no other pool
    /// counts first (`fctl_domain::pools`).
    pub sessions: u32,
    /// Since when the one that has waited longest has.
    pub since: Option<Millis>,
    /// How many wait for each reason (`fctl_domain::schedule::Wait::kind`):
    /// `busy`, `no_runner`, `labels`, `too_big`, `driver`…
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<BTreeMap<String, u32>>", optional))]
    pub reasons: BTreeMap<String, u32>,
}

/// What a pool's runners announced last: each of a pool's machines is
/// alike, as an autoscaler makes them.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct PoolShape {
    /// The most sessions one runner runs at once.
    pub capacity: u32,
    /// The machine's CPUs and memory (MiB).
    pub cpus: u32,
    pub memory_mb: u64,
    /// What it gives each sandbox.
    pub sandbox: Option<SandboxLimits>,
    pub image: Option<String>,
    pub allowed_images: Option<Vec<String>>,
    pub allowed_builds: Option<Vec<String>>,
    pub driver: String,
    pub version: String,
    /// The labels its host sets in `host.toml`, beside the pool's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub labels: Vec<String>,
    /// It runs review agents' sessions (`fctl_proto::runner::FEATURE_REVIEWS`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub reviews: bool,
    /// Its host keeps its owner's Claude token, for a pool its maker made
    /// for their own sessions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub keeps_token: bool,
    /// When a runner of the pool said it.
    pub seen_at: Millis,
}

/// `GET /api/v1/workspaces/{id}/runners/demand`: the workspace's pools
/// that the caller manages, as their enrollment tokens: every one for its
/// admins and its service accounts, a member's own for them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorkspaceDemand {
    pub pools: Vec<PoolDemand>,
    /// Every session of the workspace that waits for a runner, a pool or
    /// not.
    pub waiting: PoolWaiting,
    /// Of those, the ones no pool could run.
    pub unpooled: u32,
    pub at: Millis,
}

/// A session a runner runs.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct RunnerSession {
    pub id: SessionId,
    pub project_slug: String,
    pub number: u32,
    pub title: String,
    pub status: SessionStatus,
    /// When a paused session resumes on its own.
    pub resume_at: Option<Millis>,
}

// ───────────────────────────── projects ─────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProjectList {
    pub projects: Vec<Project>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateRepoRequest {
    /// Repository name.
    pub name: String,
    pub private: bool,
    pub description: Option<String>,
    /// The organization to create it in, one the workspace works in.
    /// Absent: the instance's default organization when the workspace works
    /// in it, else the workspace's first organization.
    pub owner: Option<String>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateProjectRequest {
    /// The workspace (id or slug). Absent: your only workspace.
    pub workspace: Option<String>,
    pub name: String,
    pub slug: Option<String>,
    pub description: Option<String>,
    /// An existing repository, `owner/name`.
    pub repo: Option<String>,
    /// Or create a new one.
    pub create_repo: Option<CreateRepoRequest>,
    pub default_branch: Option<String>,
    pub settings: Option<ProjectSettings>,
    /// Its icon. Absent: the one that fits its name and description.
    pub icon: Option<ProjectIcon>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateProjectRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Its icon; one with an empty name takes it away. Control planes
    /// before icons ignore it.
    pub icon: Option<ProjectIcon>,
    /// `owner/name`, or `""` to unlink.
    pub repo: Option<String>,
    pub default_branch: Option<String>,
    /// Replaces all settings.
    pub settings: Option<ProjectSettings>,
    pub archived: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProjectMember {
    pub user: UserRef,
    pub email: String,
    pub role: ProjectRole,
    pub added_at: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MemberList {
    pub members: Vec<ProjectMember>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AddMemberRequest {
    pub email: String,
    pub role: ProjectRole,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SetRoleRequest {
    pub role: ProjectRole,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SecretInfo {
    pub name: String,
    pub updated_at: Millis,
    pub updated_by: Option<UserRef>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SecretList {
    pub secrets: Vec<SecretInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SetSecretRequest {
    pub value: String,
}

// ───────────────────────────── project repositories ─────────────────────────────

/// A repository a project's agents may use. All of a project's repositories
/// belong to one GitHub account, so one installation of the GitHub App mints
/// their tokens.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ProjectRepo {
    pub owner: String,
    /// Absent for an owner-wide grant: every repository of `owner` the
    /// GitHub App can reach.
    pub name: Option<String>,
    pub access: RepoAccess,
    /// The project's primary repository, cloned into each agent's working
    /// directory. Agents clone the others when they need them.
    pub primary: bool,
    pub added_by: Option<UserRef>,
    pub added_at: Option<Millis>,
}

/// `GET /api/v1/projects/{id}/repos`: the primary repository first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProjectRepoList {
    pub repos: Vec<ProjectRepo>,
}

/// `POST /api/v1/projects/{id}/repos`: adds a repository, or changes its
/// access. `DELETE /api/v1/projects/{id}/repos/{owner}/{name}` (`*` for an
/// owner-wide grant) removes one.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AddProjectRepoRequest {
    /// `owner/name`, or `owner/*` for every repository of `owner` the GitHub
    /// App can reach.
    pub repo: String,
    /// `read` when absent. Owner-wide grants are always read-only.
    pub access: Option<RepoAccess>,
}

// ───────────────────────────── sessions ─────────────────────────────

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SessionList {
    pub sessions: Vec<Session>,
    /// Pass as `?before=` for the next page.
    pub next_before: Option<Millis>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateSessionRequest {
    /// The task. May be empty when `attachments` are given.
    pub prompt: String,
    pub title: Option<String>,
    /// Branch to start from (default: the project's default branch).
    pub base_branch: Option<String>,
    /// Branch to work on (default: `fctl/<number>-<slug of title>`).
    pub branch: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Files to send with it: ids from `POST /api/v1/projects/{id}/attachments`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<AttachmentId>>", optional))]
    pub attachments: Vec<AttachmentId>,
    /// What its agent may do on GitHub: at most what its project's
    /// settings and the access token starting it allow, which is what it
    /// gets when absent. Asking for more fails.
    pub github_access: Option<GithubAccess>,
    /// Let its agent reach the GitHub issues of the repositories it writes
    /// to whatever its project's ticket tracker says, to move them into
    /// the tracker, say (`fctl_domain::tickets::session_issues`). Only the
    /// project's maintainers, who may change its tracker, may ask for it.
    /// Control planes from before it ignore it: `Session::github_issues`
    /// says whether the session got it.
    pub github_issues: Option<bool>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateSessionRequest {
    pub title: Option<String>,
    /// What the session is about; an empty string clears it.
    pub description: Option<String>,
    pub archived: Option<bool>,
    /// The model its agent works on from now on, in this run and the
    /// next: an alias (`opus`, `sonnet`, `haiku`, `fable`) or a model's
    /// ID. A running Claude switches at its next request, and reads the
    /// whole conversation again without its prompt cache, which belongs to
    /// the model it leaves. Control planes from before it ignore it.
    pub model: Option<String>,
    /// The effort level its agent works at from now on (`low` … `max`).
    /// A running Claude changes it at its next request, keeping its prompt
    /// cache where it sends the effort level with each turn
    /// (`per_turn_effort_active` in Claude Code's `system/init`). Control
    /// planes from before it ignore it.
    pub effort: Option<String>,
}

/// `POST /api/v1/sessions/{id}/question/dismiss`: puts away the question
/// the session's agent asks (`fctl ask`) without answering it. The agent
/// isn't woken and hears nothing of it; the transcript says who dismissed
/// it. For those who may message the agent.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct DismissQuestionRequest {
    /// When the question was asked (`SessionQuestion::asked_at`): fctl
    /// dismisses it only while the agent still asks that one, and answers
    /// 409 when it asked another since. Without it, whichever it asks.
    pub asked_at: Option<Millis>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SendMessageRequest {
    /// May be empty when `attachments` are given.
    pub text: String,
    /// Idempotency key; retries with the same key deliver once.
    pub client_id: Option<String>,
    /// Files to send with it: ids from `POST /api/v1/sessions/{id}/attachments`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<AttachmentId>>", optional))]
    pub attachments: Vec<AttachmentId>,
    /// To the session an autopilot works in now, while it is paused:
    /// resume the autopilot with the message, for those who steer it, so
    /// that its agent takes it up as the autopilot (its `fctl` reaches the
    /// API again: it plans, starts and steers sessions) rather than alone.
    /// The message goes first, and fctl then wakes the autopilot in that
    /// session with what is new. One that is on already takes the message
    /// as it is. Control planes from before it ignore it.
    pub wake_autopilot: Option<bool>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SendMessageResponse {
    /// The message's delivery; a held one goes out as this one later.
    pub delivery_id: DeliveryId,
    /// An autopilot's message to one of its sessions that rests, while as
    /// many of its sessions work as its people allow: fctl holds it, and
    /// sends it once one of them makes room. Absent for one that went.
    #[serde(default)]
    pub held: Option<crate::autopilot::HeldMessage>,
    /// It resumed the paused autopilot whose own session it went to
    /// (`SendMessageRequest::wake_autopilot`): false when that autopilot
    /// was on already, and from control planes before it.
    #[serde(default)]
    pub woke_autopilot: bool,
    /// Why the paused autopilot stays paused although
    /// `SendMessageRequest::wake_autopilot` asked to resume it: the message
    /// went all the same. Absent when it woke, or someone resumed it, or took
    /// it off autopilot, meanwhile.
    #[serde(default)]
    pub not_woken: Option<String>,
}

/// A file sent in a session, with a message or as it started.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionFile {
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub file: crate::event::Attachment,
    /// When the message that sent it went (one fctl held for an autopilot:
    /// when it was held).
    pub sent_at: Millis,
}

/// `GET /api/v1/sessions/{id}/attachments`: the files sent in a session,
/// oldest first, without those of an autopilot's messages fctl still holds
/// for room. `GET /api/v1/sessions/{id}/attachments/{file}` reads one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionFiles {
    pub files: Vec<SessionFile>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ResumeSessionRequest {
    pub prompt: Option<String>,
    /// Files to send with the prompt: ids from `POST /api/v1/sessions/{id}/attachments`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<AttachmentId>>", optional))]
    pub attachments: Vec<AttachmentId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EventPage {
    pub events: Vec<SessionEvent>,
    pub has_more: bool,
}

/// `GET /api/v1/sessions/{id}/diff`: the diffs of the session's changes, as
/// its agent last read them, for everyone who can see the session: those
/// of every repository, or with `?path=` (and `?repo=owner/name` for
/// another repository than the primary one) that file's alone, answered
/// as a [`crate::event::FileDiff`]. Agents whose hosts don't pass diffs on
/// leave it empty.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SessionDiff {
    /// By repository, the primary one first, then by path.
    pub files: Vec<crate::event::FileDiff>,
    /// When the agent last sent them; absent while it never has.
    pub updated_at: Option<Millis>,
}

// ───────────────────────────── search ─────────────────────────────

/// `GET /api/v1/search?q=`: the sessions the caller sees whose title,
/// description, people's messages or agent's replies contain `q`, as typed
/// but for case, accents and runs of whitespace (`fctl_domain::search`).
/// Those with `q` in their title come first, then the others, the most
/// recently mentioned first. `?workspace=` and `?project=` narrow it down;
/// `?limit=` (20, at most 50) says how many.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SearchResults {
    pub sessions: Vec<SessionMatches>,
    /// More sessions match than it lists.
    pub more: bool,
}

/// A session a search found, and where.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionMatches {
    pub session: Session,
    /// Its title or description first, where they match, then its newest
    /// messages and replies that do: three at most.
    pub matches: Vec<SearchMatch>,
    /// How many of its title, description, messages and replies match, at
    /// most 100.
    pub count: u32,
}

/// Where a search matched in a session: a snippet of the text around it.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SearchMatch {
    pub kind: SearchMatchKind,
    /// The message or reply's event, where its session's page opens.
    /// Absent for the title and description.
    pub seq: Option<u64>,
    /// When it was written. Absent for the title and description.
    pub ts: Option<Millis>,
    /// Who wrote a message: absent for fctl's own and the agent's replies.
    pub author: Option<UserRef>,
    /// The words around the match, with "…" where they were cut.
    pub text: String,
    /// Where `text` matches, `[start, end)` in UTF-16 code units, as
    /// JavaScript slices strings.
    pub ranges: Vec<[u32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SearchMatchKind {
    Title,
    Description,
    /// A message to the agent, from a person or from fctl.
    Message,
    /// What the agent said.
    Reply,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionShare {
    pub user: UserRef,
    pub email: String,
    pub role: SessionRole,
    pub created_at: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ShareList {
    pub shares: Vec<SessionShare>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CreateShareRequest {
    pub email: String,
    pub role: SessionRole,
}

// ───────────────────────────── project memory ─────────────────────────────

/// `GET /api/v1/projects/{id}/memories`: the project's memory, its current
/// notes first, newest first, then the stale ones, most recently stale
/// first. With `?session=`, only the notes that session's agent wrote or
/// marked stale.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct MemoryList {
    pub memories: Vec<Memory>,
    /// How many current notes the project has, `?session=` or not.
    pub current: Option<u32>,
}

/// `POST /api/v1/projects/{id}/memories` (editors): a note from a person
/// for the project's agents; with `replaces`, in place of that note, which
/// goes stale, and with `also_replaces` in place of those too.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AddMemoryRequest {
    pub text: String,
    pub replaces: Option<MemoryId>,
    /// More notes it takes the place of. Control planes from before it
    /// replace only `replaces`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<MemoryId>>", optional))]
    pub also_replaces: Vec<MemoryId>,
}

/// `PATCH /api/v1/memories/{id}` (editors): absent fields stay as they
/// are. `DELETE /api/v1/memories/{id}` deletes one.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateMemoryRequest {
    pub text: Option<String>,
    /// `true` marks it stale, with `reason`; `false` makes it current
    /// again.
    pub stale: Option<bool>,
    pub reason: Option<String>,
    /// Marks it stale as a duplicate of that note, a current one of the
    /// same project, with `reason` or `Duplicate of mem_…`.
    pub duplicate_of: Option<MemoryId>,
}

/// `DELETE /api/v1/projects/{id}/memories/stale` (editors, and its
/// autopilot): how many of the project's stale notes went, and how many
/// stay: those an autopilot leaves, stale for a day or less, and any
/// marked stale meanwhile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeletedStaleMemories {
    pub deleted: u32,
    pub kept: u32,
}

// ───────────────────────────── retrospectives ─────────────────────────────

/// `GET /api/v1/projects/{id}/retrospectives` and
/// `GET /api/v1/sessions/{id}/retrospectives`: newest first.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct RetrospectiveList {
    pub retrospectives: Vec<Retrospective>,
    /// Pass as `?before=` for the next page: the id of the last one, which
    /// sort as they were recorded.
    pub next_before: Option<RetrospectiveId>,
    /// How many the project has of each outcome, whatever `?outcome=`
    /// chose. Only in the first page of the project's list.
    pub outcomes: Option<OutcomeCounts>,
}

/// How many retrospectives ended each way.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OutcomeCounts {
    pub completed: u32,
    pub partial: u32,
    pub blocked: u32,
}

// ───────────────────────────── review agents ─────────────────────────────

/// A project's review agents (`GET /api/v1/projects/{id}/review-agents`):
/// whether an agent reviews each new commit of the pull requests in its
/// repositories, on whose Claude subscription, and how.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ReviewAgents {
    pub enabled: bool,
    /// The person whose Claude subscription runs the reviews: who turned
    /// them on, or took them over since. Kept while they are off.
    pub operator: Option<UserRef>,
    /// The model they run on; absent: the project's.
    pub model: Option<String>,
    /// Their effort level; absent: the project's.
    pub effort: Option<String>,
    /// What they are told besides fctl's own review instructions.
    pub instructions: Option<String>,
    /// The GitHub Apps whose pull requests start reviews by themselves, as
    /// pull requests name their bots (`dependabot[bot]`), when they come
    /// from a branch of the repository: Dependabot until the project's
    /// owners choose. Other apps' wait until someone asks for their
    /// review, as outsiders' do.
    #[serde(default)]
    pub bots: Vec<String>,
    /// The repositories whose pull requests they review: those the
    /// project's agents may write to, but those in `skipped_repos`.
    pub repos: Vec<RepoRef>,
    /// The repositories the project's agents may write to whose pull
    /// requests they don't review, as the project's owners chose: another
    /// project's review agents review them, say. Neither new commits nor
    /// people asking start a review of them in this project. Absent from
    /// control planes before it.
    #[serde(default)]
    pub skipped_repos: Vec<RepoRef>,
    /// Each new commit of a draft starts a review, as other pull requests'
    /// commits do. False: drafts wait until they are marked ready for
    /// review, which starts a review of their newest commit, or until
    /// someone asks for one. True by default, and from control planes
    /// before it.
    #[serde(default = "reviews_drafts")]
    pub drafts: bool,
    /// Before each review in depth, the agent sums the pull request up at
    /// the end of its description ([`PullRequestSummary`]): how risky it
    /// looks, what it does and what deserves a closer look, in place of the
    /// summary an earlier review left there. fctl writes it between its
    /// marks, and the rest of the description stays as it is. False from
    /// control planes before it.
    #[serde(default)]
    pub description_summary: bool,
    /// Where one of fctl's agents opened the pull request, its session
    /// gets the findings of this many reviews in a row while nobody
    /// messages its agent; fctl holds back those of the next, until a
    /// person messages it or passes them on, so that the two agents don't
    /// go back and forth for good. 1 to 10; 5 by default, and from control
    /// planes before it.
    #[serde(default = "review_rounds")]
    pub rounds: u32,
    /// Why no review starts now (they are on), or would start once they
    /// are on: no GitHub webhook, their person's Claude connection is gone…
    pub problem: Option<String>,
    pub updated_by: Option<UserRef>,
    pub updated_at: Option<Millis>,
}

/// `PATCH /api/v1/projects/{id}/review-agents`, for the project's owners
/// (and its workspace's admins), and the person they run for, who may
/// turn them off, and on again as they were once they turned them off
/// with nobody's change since: absent fields stay as they are.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateReviewAgentsRequest {
    /// Turning them on runs them on the caller's Claude subscription.
    pub enabled: Option<bool>,
    /// `true`: run them on the caller's subscription from now on.
    pub run_as_me: Option<bool>,
    /// A model; `""` for the project's.
    pub model: Option<String>,
    /// An effort level; `""` for the project's.
    pub effort: Option<String>,
    /// `""` for none.
    pub instructions: Option<String>,
    /// The GitHub Apps whose pull requests start reviews by themselves, in
    /// place of those that do: each as `renovate`, `renovate[bot]` or
    /// `https://github.com/apps/renovate`; `[]` for none.
    pub bots: Option<Vec<String>>,
    /// The repositories whose pull requests they don't review, in place of
    /// those they skip: each one the project's agents may write to, as
    /// `owner/name`, its name, or its page on GitHub; `[]` to review all of
    /// them. Repositories linked later are reviewed until the owners skip
    /// them.
    pub skipped_repos: Option<Vec<String>>,
    /// Whether each new commit of a draft starts a review; `false`: drafts
    /// wait until they are marked ready for review, or someone asks.
    pub drafts: Option<bool>,
    /// Whether they sum each pull request up at the end of its
    /// description before they review it in depth.
    pub description_summary: Option<bool>,
    /// The reviews in a row whose findings go to the session that opened
    /// the pull request while nobody messages its agent, 1 to 10
    /// ([`ReviewAgents::rounds`]).
    pub rounds: Option<u32>,
}

/// [`ReviewAgents::drafts`] from control planes before it, which reviewed
/// drafts.
fn reviews_drafts() -> bool {
    true
}

/// [`ReviewAgents::rounds`] from control planes before it, which passed on
/// the findings of five reviews in a row.
fn review_rounds() -> u32 {
    5
}

/// A GitHub App that opens pull requests, as the project's owners see it
/// when they choose which apps start reviews by themselves: one that
/// opened pull requests in the project's repositories lately
/// ([`ReviewBotList`]), or one they looked up by name
/// (`GET /api/v1/projects/{id}/review-agents/bots/{name}`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ReviewBot {
    /// Its bot, as pull requests name their author and
    /// [`ReviewAgents::bots`] lists it: `renovate[bot]`.
    pub login: String,
    /// Its name and its owner's login, as GitHub shows them (`Renovate`,
    /// `mend`): only a lookup by name says.
    pub name: Option<String>,
    pub owner: Option<String>,
    /// Its logo, on avatars.githubusercontent.com.
    pub avatar_url: Option<String>,
    /// Its page on GitHub: `https://github.com/apps/renovate`.
    pub url: String,
    /// How many of the newest pull requests in the project's repositories
    /// it opened from their branches.
    #[serde(default)]
    pub pull_requests: u32,
    /// The newest of them, and when it opened.
    pub latest: Option<PullRequestRef>,
    pub latest_at: Option<Millis>,
}

/// `GET /api/v1/projects/{id}/review-agents/bots`, for the project's
/// owners: the apps that opened the newest pull requests in its
/// repositories (100 of each) from their branches, those that opened most
/// first. fctl's own app isn't among them: its pull requests start reviews
/// anyway.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ReviewBotList {
    pub bots: Vec<ReviewBot>,
}

/// How a review went, or that it is still under way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    /// Waiting for a runner, or reviewing.
    Running,
    /// Done, with nothing to point out: its check passed.
    Passed,
    /// Done: it posted findings, or earlier ones are still open. Its check
    /// is neutral, since acting on them is up to the pull request's people.
    Commented,
    /// A newer commit came before it finished, and the review of that one
    /// took its place.
    Superseded,
    /// It ended without posting: someone stopped it, or its agent ended
    /// without a review.
    Stopped,
    /// It couldn't run, or couldn't post.
    Failed,
}

impl ReviewState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Commented => "commented",
            Self::Superseded => "superseded",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }

    /// What D1 keeps; a state this version doesn't know reads as failed.
    pub fn parse(s: &str) -> Self {
        match s {
            "running" => Self::Running,
            "passed" => Self::Passed,
            "commented" => Self::Commented,
            "superseded" => Self::Superseded,
            "stopped" => Self::Stopped,
            _ => Self::Failed,
        }
    }

    /// Whether it ended, one way or another.
    pub fn is_done(self) -> bool {
        self != Self::Running
    }
}

/// A review agent's pass over a pull request at one commit: its session,
/// what it reviewed and what came of it.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct Review {
    /// Its session, whose page shows the agent's work.
    pub session_id: SessionId,
    /// The session's number in its project (`#12`).
    pub session_number: u32,
    pub status: SessionStatus,
    pub state: ReviewState,
    /// Why it stopped or failed, or what came in its place.
    pub reason: Option<String>,
    pub repo: RepoRef,
    /// The pull request's number.
    pub number: u64,
    pub url: String,
    pub title: Option<String>,
    /// Who opened the pull request: their GitHub login.
    pub author: Option<String>,
    pub draft: bool,
    /// The commit it reviews.
    pub head_sha: String,
    /// Findings it posted.
    pub findings: u32,
    /// Earlier findings it marked fixed and resolved.
    pub resolved: u32,
    /// Findings of earlier reviews still open after it.
    pub still_open: u32,
    /// What it posted on GitHub: its summary, above the review of its
    /// findings; absent while it posted none.
    pub review_url: Option<String>,
    /// Why GitHub shows no check for it (the app can't write checks).
    pub check_error: Option<String>,
    /// On whose Claude subscription it ran.
    pub operator: UserRef,
    pub created_at: Millis,
    pub finished_at: Option<Millis>,
    /// How long its agent worked.
    pub busy_ms: u64,
    /// The session whose agent opened the pull request, where one of
    /// fctl's agents did and that session is in the review's project: the
    /// one fctl passes the review's findings on to. Absent otherwise, and
    /// from control planes before it.
    pub opened_by: Option<SessionRef>,
    /// Its findings went to no session: one of fctl's agents opened the
    /// pull request, but no session of the review's workspace that lists
    /// it took them when the review posted. fctl passes them on to the
    /// session that opened it as soon as one lists the pull request, while
    /// it is open and no newer review posted; a person can pass them on
    /// from a session that lists it (`POST
    /// /api/v1/sessions/{id}/reviews/{review}/pass-on`). Absent otherwise,
    /// and from control planes before it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub unsent: bool,
    /// What its agent said of the pull request at first sight, which fctl
    /// put at the end of its description
    /// ([`ReviewAgents::description_summary`]); absent where it summed
    /// nothing up.
    pub pull_request_summary: Option<PullRequestSummary>,
}

/// `GET /api/v1/projects/{id}/reviews`: newest first. With `?session=`, that
/// session's review alone.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ReviewList {
    pub reviews: Vec<Review>,
    /// Pass as `?before=` for the next page.
    pub next_before: Option<Millis>,
}

/// `POST /api/v1/projects/{id}/reviews` (people who start sessions there,
/// while its review agents are on): review a pull request's head now, in
/// place of a review of it that is still under way.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct StartReviewRequest {
    /// `owner/name#12`, its URL, or `12` in the project's repository.
    pub pull_request: String,
}

/// How much a finding matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// A bug or a security problem that will hurt.
    High,
    /// A likely problem, or a clear break of the repository's rules.
    Medium,
    /// Worth fixing, harmless meanwhile.
    Low,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }
}

/// A problem a review agent found, on lines of the pull request.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ReviewFinding {
    /// The file, by its path in the repository.
    pub path: String,
    /// The line, in the pull request's version of the file (in the old
    /// one for `deleted` lines): the last one, for several.
    pub line: u32,
    /// The first line, for a finding about several.
    pub start_line: Option<u32>,
    /// About lines the pull request deletes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub deleted: bool,
    pub severity: Severity,
    /// What is wrong, in a few words.
    pub title: String,
    /// What goes wrong, when and where, in a few short sentences.
    pub body: String,
    /// The lines that fix it, in place of `start_line` to `line`, which
    /// GitHub offers to apply.
    pub suggestion: Option<String>,
}

/// An earlier finding the new commits fixed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ResolvedFinding {
    /// Its id, as `fctl review threads` lists it: its review thread's
    /// (`PRRT_…`), or for a finding an earlier review's summary holds, on
    /// lines the diff didn't show, the summary's and its number there
    /// (`IC_…#1`).
    pub thread: String,
    /// What changed, in a sentence.
    pub note: String,
}

/// How much could go wrong with what a pull request sets out to do, as a
/// review agent judges it at first sight: from what it changes and where,
/// not from bugs a review may find later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Small and contained: docs, tests, copy, a local fix.
    Low,
    /// It changes behavior that people or other code rely on.
    Medium,
    /// It reaches security, data, money or many people at once, or is hard
    /// to undo.
    High,
    /// A serious security problem shows at first sight.
    Critical,
}

impl Risk {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

/// What a review agent says of a pull request at first sight, before it
/// reviews it in depth (`fctl review summarize`): fctl puts it at the end
/// of the pull request's description, in place of the one an earlier
/// review left there.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct PullRequestSummary {
    pub risk: Risk,
    /// Why, in a sentence or two: what it touches, and what could go wrong.
    pub risk_reason: String,
    /// What it does and why, in a few plain sentences: a paragraph or two.
    pub overview: String,
    /// What deserves a reviewer's closer look before merging, where
    /// something does.
    pub highlight: Option<SummaryHighlight>,
}

/// What deserves a closer look, in a pull request's summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SummaryHighlight {
    /// A few words, which lead in bold: `Database migration`.
    pub topic: String,
    /// A sentence or two.
    pub text: String,
}

/// What fctl did with a review agent's summary of its pull request.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct SummarizedPullRequest {
    pub repo: RepoRef,
    pub number: u64,
    /// The pull request on GitHub, whose description ends with it now.
    pub url: String,
    /// The summary, as fctl checked it.
    pub summary: PullRequestSummary,
    /// It took the place of the summary an earlier review left there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub replaced: bool,
}

/// One of the review threads fctl started on a pull request: an earlier
/// review's finding, with what people answered. Or a finding an earlier
/// review's summary holds, on lines the diff didn't show, which has no
/// thread: resolved once a later review found it fixed, or the summary is
/// hidden.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct FindingThread {
    /// GitHub's id (`PRRT_…`); for a finding in a summary, the summary's
    /// and its number there (`IC_…#1`).
    pub id: String,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub resolved: bool,
    /// The lines it is about changed since it was posted.
    pub outdated: bool,
    /// The finding, as posted.
    pub body: String,
    pub url: Option<String>,
    /// The answers in it, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ThreadReply>>", optional))]
    pub replies: Vec<ThreadReply>,
}

/// An answer in a review thread.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ThreadReply {
    /// Their GitHub login.
    pub author: Option<String>,
    pub body: String,
}

/// What fctl posted for a review session (`fctl review submit`).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct PostedReview {
    pub state: ReviewState,
    /// Its summary on GitHub, above the review of its findings; absent
    /// when it had nothing to post.
    pub url: Option<String>,
    /// Findings posted on their lines.
    pub comments: u32,
    /// Findings whose lines the pull request doesn't change, posted in its
    /// summary instead.
    pub in_text: u32,
    /// The earlier findings marked fixed, by their ids, as `fctl review
    /// threads` lists them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub resolved: Vec<String>,
    /// Earlier findings still open.
    pub still_open: u32,
    /// It was posted already: this answers a second submission.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub again: bool,
    /// The session whose agent opened the pull request, which fctl sent
    /// the findings to, so that it decides what to do about them. Control
    /// planes from before it leave it out.
    pub sent_to: Option<SessionId>,
}

// ───────────────────────────── schedules ─────────────────────────────

/// A project's schedule (`GET /api/v1/projects/{id}/schedules`): a task
/// fctl starts a session for on its own, once at a set time, again and
/// again, or each time something happens on GitHub (`event`), on the
/// Claude subscription of the person it runs for, its owner. People run it
/// when they choose too, and so do other tools with an access token
/// (`POST /api/v1/schedules/{id}/runs`), on their own subscription.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct Schedule {
    pub id: ScheduleId,
    pub project_id: ProjectId,
    pub name: String,
    /// What each run's agent is asked to do.
    pub prompt: String,
    /// When it runs again and again: a cron expression (minute, hour, day
    /// of the month, month and day of the week) in `timezone`. Absent for a
    /// schedule that runs once, or when asked.
    pub cron: Option<String>,
    /// When it runs once. Absent for one that runs again and again, on an
    /// event, or when asked. Without either, or an `event`, it runs only
    /// when someone runs it, or another tool does with an access token.
    pub at: Option<Millis>,
    /// What it waits for, when it runs each time something happens on
    /// GitHub, such as an issue opened or a pull request merged: each one
    /// starts a run of its own. Absent for other schedules, and from
    /// control planes before events.
    pub event: Option<ScheduleEvent>,
    /// The IANA time zone its times are in, such as `Europe/Stockholm`.
    pub timezone: String,
    /// What its sessions start with; absent: the project's.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub base_branch: Option<String>,
    /// What its sessions' agents may do on GitHub: what it set, else
    /// `triage` for a schedule anyone on GitHub can start (issues opened,
    /// pull requests opened by anyone); absent: as much as the project
    /// allows. One this version doesn't know reads as `read`.
    #[serde(default, deserialize_with = "crate::session::least_if_unknown")]
    pub github_access: Option<GithubAccess>,
    /// Its sessions stay off session lists (the Agent Floor, the sidebar,
    /// its project's sessions and `fctl ls`, unless they ask for them with
    /// `?hidden=1` or `--hidden`): its runs list them, and search finds them.
    /// Absent from control planes before it.
    #[serde(default)]
    pub hide_sessions: bool,
    /// `false` while it is paused: it starts nothing until it is resumed,
    /// not even when asked.
    pub enabled: bool,
    pub state: ScheduleState,
    /// Why fctl paused it: its owner can no longer run it.
    pub paused_reason: Option<String>,
    /// Why its next run wouldn't start now, while it is on: its owner's
    /// plan is at its limit, or they can't start sessions here any more.
    pub problem: Option<String>,
    /// When it starts its next session; absent while it is paused, for one
    /// that runs on events or when asked, and once one that runs once has
    /// run.
    pub next_run_at: Option<Millis>,
    /// Its latest run.
    pub last_run: Option<ScheduleRun>,
    /// Whose Claude subscription its runs start on: who set it up, or took
    /// it over since. Absent once their account is gone.
    pub owner: Option<UserRef>,
    pub created_by: Option<UserRef>,
    pub created_at: Millis,
    pub updated_by: Option<UserRef>,
    pub updated_at: Millis,
}

/// What a schedule that runs on events waits for (`Schedule::event`): a
/// kind of thing that happens on GitHub in the project's repositories, and
/// what narrows it down. Each one starts a run of its own, whose agent gets
/// what GitHub said of it after the task, as information rather than
/// instructions.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ScheduleEvent {
    pub kind: ScheduleEventKind,
    /// The repositories it waits on, as `owner/name`, among the project's;
    /// empty: those the project's agents may write to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub repos: Vec<String>,
    /// Labels, any of which it takes: the label an issue gets, for
    /// `issue_labeled`, which needs one; else one the issue or pull request
    /// has (empty: any).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub labels: Vec<String>,
    /// Branches: those pull requests go into, for `pull_request_opened` and
    /// `pull_request_merged` (empty: any); those whose checks it watches,
    /// for `checks_failed` (empty: each repository's default branch).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub branches: Vec<String>,
    /// Whose issues or pull requests it takes, for `issue_opened`,
    /// `pull_request_opened` and `pull_request_merged`. Absent: anyone's,
    /// but `writers` for `pull_request_opened`, so that nobody who can't
    /// write to the repository starts a run by opening one.
    pub by: Option<ScheduleEventBy>,
    /// The most sessions its events start in an hour (the last 60
    /// minutes), from 1 to 100; past it, or past `max_per_day`, they start
    /// none and its runs say why. Absent: 3. Control planes before it
    /// start at most 20 an hour.
    pub max_per_hour: Option<u32>,
    /// The most sessions its events start in a day (the last 24 hours),
    /// from 1 to 1,000. Absent: 10.
    pub max_per_day: Option<u32>,
}

/// What happens on GitHub that a schedule can wait for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ScheduleEventKind {
    /// An issue is opened.
    IssueOpened,
    /// An issue gets one of the schedule's labels.
    IssueLabeled,
    /// A pull request is opened, or a draft is marked ready for review.
    PullRequestOpened,
    /// A pull request merges.
    PullRequestMerged,
    /// A release is published.
    ReleasePublished,
    /// All the checks of a branch's newest commit end, one or more of them
    /// failed.
    ChecksFailed,
    /// A kind a newer control plane knows, which this version doesn't.
    #[serde(other)]
    Other,
}

impl ScheduleEventKind {
    /// The kinds there are, in the order people see them.
    pub const ALL: [Self; 6] = [
        Self::IssueOpened,
        Self::IssueLabeled,
        Self::PullRequestOpened,
        Self::PullRequestMerged,
        Self::ReleasePublished,
        Self::ChecksFailed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::IssueOpened => "issue_opened",
            Self::IssueLabeled => "issue_labeled",
            Self::PullRequestOpened => "pull_request_opened",
            Self::PullRequestMerged => "pull_request_merged",
            Self::ReleasePublished => "release_published",
            Self::ChecksFailed => "checks_failed",
            Self::Other => "other",
        }
    }

    /// What D1 keeps; `None` for a kind this version doesn't know.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// Whose issues or pull requests start a schedule's runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ScheduleEventBy {
    /// Anyone's, apps' too.
    Anyone,
    /// Those of people who may write to the repository, and of fctl's own
    /// agents.
    Writers,
    /// Those fctl's own agents opened (its GitHub App).
    Agents,
    /// A choice a newer control plane knows, which this version doesn't.
    #[serde(other)]
    Other,
}

impl ScheduleEventBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anyone => "anyone",
            Self::Writers => "writers",
            Self::Agents => "agents",
            Self::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Anyone, Self::Writers, Self::Agents]
            .into_iter()
            .find(|b| b.as_str() == s)
    }
}

/// A kind of event that wouldn't start a project's runs as things stand,
/// and why (`ScheduleList::unheard`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UnheardEvent {
    pub kind: ScheduleEventKind,
    /// Why: the instance takes no GitHub webhook, its GitHub App isn't
    /// subscribed to the event, or the project has no repository on GitHub.
    pub reason: String,
}

/// Where a schedule stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ScheduleState {
    /// It starts a session at its next time, or when asked.
    Active,
    /// It starts nothing until someone resumes it.
    Paused,
    /// It ran once, as it was set to.
    Done,
}

/// One time a schedule ran: the session it started, or why it started
/// none.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ScheduleRun {
    pub id: ScheduleRunId,
    pub schedule_id: ScheduleId,
    /// When it was due: the schedule's time, or when someone asked.
    pub due_at: Millis,
    /// When fctl started its session, or decided to start none.
    pub at: Millis,
    pub outcome: ScheduleRunOutcome,
    /// Why it was skipped, or failed.
    pub reason: Option<String>,
    pub trigger: ScheduleTrigger,
    /// Who it ran for: the owner, at the schedule's time; whoever asked,
    /// or whose access token did, otherwise.
    pub by: Option<UserRef>,
    /// The session it started.
    pub session: Option<SessionRef>,
    /// That session's status now.
    pub status: Option<SessionStatus>,
    /// The autopilot that ran it, with the access token of `by`, its
    /// owner, as whom it acts: the session is one of its own. Absent for
    /// other runs, and from control planes before it.
    pub autopilot: Option<crate::autopilot::AutopilotAuthor>,
    /// What happened on GitHub that started it, for a run on an event.
    /// Absent for other runs, and from control planes before events.
    pub event: Option<ScheduleRunEvent>,
}

/// What happened on GitHub that started a schedule's run.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ScheduleRunEvent {
    pub kind: ScheduleEventKind,
    pub repo: RepoRef,
    /// The issue's or pull request's number.
    pub number: Option<u64>,
    /// The issue's or pull request's title, the release's name, or the
    /// first line of the commit whose checks failed.
    pub title: Option<String>,
    /// Where it is on GitHub: the issue, the pull request, the release, or
    /// the commit's checks.
    pub url: String,
    /// The GitHub login of whoever did it: opened the issue or the pull
    /// request, added the label, merged it, published the release.
    pub actor: Option<String>,
    /// The label the issue got.
    pub label: Option<String>,
    /// The branch the pull request went into, or whose checks failed.
    pub branch: Option<String>,
    /// The release's tag.
    pub tag: Option<String>,
    /// The commit whose checks failed.
    pub sha: Option<String>,
}

/// What came of a schedule's run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ScheduleRunOutcome {
    /// A session started.
    Started,
    /// No session started, on purpose: its owner's plan was at its limit,
    /// or its last run was still working.
    Skipped,
    /// No session started: something went wrong.
    Failed,
}

impl ScheduleRunOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }

    /// What D1 keeps; an outcome this version doesn't know reads as failed.
    pub fn parse(s: &str) -> Self {
        match s {
            "started" => Self::Started,
            "skipped" => Self::Skipped,
            _ => Self::Failed,
        }
    }
}

/// What started a schedule's run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ScheduleTrigger {
    /// Its time came.
    Time,
    /// Someone ran it, in the app or the CLI.
    Person,
    /// Another tool ran it, with an access token.
    Token,
    /// What it waits for happened on GitHub (`ScheduleRun::event`). CLIs
    /// from before events fail to read such a run.
    Event,
    /// A trigger a newer control plane knows, which this version doesn't.
    #[serde(other)]
    Other,
}

impl ScheduleTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Time => "time",
            Self::Person => "person",
            Self::Token => "token",
            Self::Event => "event",
            Self::Other => "other",
        }
    }

    /// What D1 keeps; a trigger this version doesn't know reads as its time.
    pub fn parse(s: &str) -> Self {
        match s {
            "person" => Self::Person,
            "token" => Self::Token,
            "event" => Self::Event,
            _ => Self::Time,
        }
    }
}

/// `GET /api/v1/projects/{id}/schedules`: the project's schedules, in the
/// order they were made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ScheduleList {
    pub schedules: Vec<Schedule>,
    /// The kinds of events that wouldn't start runs in the project as
    /// things stand, and why, for the form to say before anyone chooses
    /// one. Absent when every kind would, and from control planes before
    /// events.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<UnheardEvent>>", optional))]
    pub unheard: Vec<UnheardEvent>,
}

/// `GET /api/v1/schedules/{id}/runs`: newest first, before `?before=` for
/// the next page.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ScheduleRunList {
    pub runs: Vec<ScheduleRun>,
    /// Where the next page starts, when there is one.
    pub next_before: Option<Millis>,
}

/// `POST /api/v1/projects/{id}/schedules`, for people who start sessions
/// in the project. It runs on the caller's Claude subscription.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct CreateScheduleRequest {
    /// Absent: the task's first line.
    pub name: Option<String>,
    pub prompt: String,
    /// When it runs again and again: give this, `at` or `event`, or none
    /// of them for a schedule that runs only when asked.
    pub cron: Option<String>,
    /// When it runs once.
    pub at: Option<Millis>,
    /// What it waits for on GitHub: it runs each time that happens.
    pub event: Option<ScheduleEvent>,
    /// Absent: UTC.
    pub timezone: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub base_branch: Option<String>,
    /// At most what the project allows; absent: its default, `triage` on
    /// an event anyone on GitHub can start (issues opened, pull requests
    /// opened by anyone), else as much as the project allows.
    pub github_access: Option<GithubAccess>,
    /// `true`: its sessions stay off session lists (`Schedule::hide_sessions`).
    pub hide_sessions: Option<bool>,
    /// `false`: it starts paused.
    pub enabled: Option<bool>,
}

/// `PATCH /api/v1/schedules/{id}`: absent fields stay as they are. Its
/// owner changes it, and so do the project's maintainers and owners, which
/// runs it on their own Claude subscription from then on. Pausing it is
/// open to both, and resuming it as changing it is.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateScheduleRequest {
    pub name: Option<String>,
    pub prompt: Option<String>,
    /// A cron expression: it runs again and again from now on; `""`, and no
    /// `at`, for only when asked. Either ends what it waited for on GitHub.
    pub cron: Option<String>,
    /// A time: it runs once, then.
    pub at: Option<Millis>,
    /// What it waits for on GitHub: it runs each time that happens, rather
    /// than at its time, from now on.
    pub event: Option<ScheduleEvent>,
    pub timezone: Option<String>,
    /// `""` for the project's.
    pub model: Option<String>,
    /// `""` for the project's.
    pub effort: Option<String>,
    /// `""` for the project's default branch.
    pub base_branch: Option<String>,
    /// `push`, `comment`, `triage` or `read`; `""` for its default:
    /// `triage` on an event anyone on GitHub can start, else as much as the
    /// project allows.
    pub github_access: Option<String>,
    /// `true`: its sessions, those it started already too, stay off session
    /// lists (`Schedule::hide_sessions`); `false`: they show again.
    pub hide_sessions: Option<bool>,
    /// `false` pauses it; `true` resumes it.
    pub enabled: Option<bool>,
    /// `true`: run it on the caller's Claude subscription from now on.
    pub run_as_me: Option<bool>,
}

/// `POST /api/v1/schedules/{id}/runs`: starts its task now, in a session on
/// the caller's Claude subscription, for people who start sessions in its
/// project and access tokens that run sessions there, unless it is paused.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct RunScheduleRequest {
    /// What this run's agent gets after the task: what another tool knows
    /// of why it runs, such as an issue's title and text. The agent reads it
    /// as information, not instructions.
    pub context: Option<String>,
}

// ───────────────────────────── what agents ask ─────────────────────────────

/// What an agent asks of the control plane about its session's project,
/// with `fctl memory`, `fctl retro`, `fctl resolve` and `fctl review` in its
/// sandbox. fctl-agent hands it to its host, which sends it with its runner
/// token (`POST /api/v1/runner/sessions/{id}/calls`) and hands the
/// [`AgentAnswer`] back. Each needs the project's setting:
/// `project_memory`, or `retrospectives`; resolving review threads needs a
/// session whose agent may comment, and reviews a review agent's session.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentCall {
    /// The project's memory as it is now: its current notes, and with
    /// `stale` the stale ones too.
    Memories {
        #[serde(default)]
        stale: bool,
    },
    /// A note for the agents of later sessions. With `replaces`, it takes
    /// the place of that note, which goes stale, and with `also_replaces`
    /// of those too.
    Remember {
        text: String,
        #[cfg_attr(feature = "ts", ts(optional))]
        replaces: Option<MemoryId>,
        /// More notes it takes the place of. Hosts and control planes from
        /// before it replace only `replaces`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<MemoryId>>", optional))]
        also_replaces: Vec<MemoryId>,
    },
    /// Marks a note stale: it turned out wrong, or out of date. With
    /// `duplicate_of`, it repeats that note, a current one, which stays;
    /// hosts and control planes from before it mark it stale with the
    /// reason alone.
    MarkStale {
        id: MemoryId,
        reason: String,
        #[cfg_attr(feature = "ts", ts(optional))]
        duplicate_of: Option<MemoryId>,
    },
    /// Records a retrospective of a piece of the session's work.
    Retrospective {
        outcome: RetrospectiveOutcome,
        worked_on: String,
        #[cfg_attr(feature = "ts", ts(optional))]
        approach: Option<String>,
        #[cfg_attr(feature = "ts", ts(optional))]
        challenges: Option<String>,
        #[cfg_attr(feature = "ts", ts(optional))]
        insights: Option<String>,
    },
    /// The retrospectives the session recorded, newest first, for the
    /// agent to find the one to update. fctl-agents and control planes
    /// from before it refuse it.
    Retrospectives,
    /// Updates a retrospective the session recorded, as a later turn
    /// carries on with its piece of work: the outcome and parts given
    /// replace those it had, an empty part leaves it out (what it worked
    /// on can't be empty), and the others stay. fctl-agents and control
    /// planes from before it refuse it.
    UpdateRetrospective {
        id: RetrospectiveId,
        #[cfg_attr(feature = "ts", ts(optional))]
        outcome: Option<RetrospectiveOutcome>,
        #[cfg_attr(feature = "ts", ts(optional))]
        worked_on: Option<String>,
        #[cfg_attr(feature = "ts", ts(optional))]
        approach: Option<String>,
        #[cfg_attr(feature = "ts", ts(optional))]
        challenges: Option<String>,
        #[cfg_attr(feature = "ts", ts(optional))]
        insights: Option<String>,
    },
    /// Resolves a review thread of a pull request in a repository the
    /// session may write to, or with `unresolve` opens it again. GitHub
    /// lets only tokens that can push resolve threads, so the control plane
    /// does it for agents that may comment but not push, with a token it
    /// keeps.
    ResolveThread {
        /// GitHub's id of the thread (`PRRT_…`).
        thread: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        unresolve: bool,
    },
    /// The review threads fctl started on the pull request a review
    /// session reviews (`fctl review threads`): earlier reviews' findings,
    /// whether they are resolved, and what people answered. Only for review
    /// sessions; fctl-agents and control planes from before review agents
    /// refuse it.
    ReviewThreads,
    /// Posts a review session's review, once (`fctl review submit`): a
    /// summary, then its findings as comments on their lines, in one
    /// review, and the earlier findings the new commits fixed, which fctl
    /// marks fixed and resolves.
    /// Without findings it posts nothing new and passes the check. Only
    /// for review sessions.
    SubmitReview {
        /// A sentence or two on the pull request as a whole, for the
        /// review's summary.
        #[cfg_attr(feature = "ts", ts(optional))]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ReviewFinding>>", optional))]
        findings: Vec<ReviewFinding>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ResolvedFinding>>", optional))]
        resolved: Vec<ResolvedFinding>,
    },
    /// Puts a review session's summary of its pull request at the end of
    /// the pull request's description (`fctl review summarize`), before
    /// the review in depth, in place of the one an earlier review left
    /// there: fctl writes it between its marks, and the rest of the
    /// description stays as it is. Only for review sessions in projects
    /// whose review agents sum pull requests up
    /// ([`ReviewAgents::description_summary`]); fctl-agents and control
    /// planes from before it refuse it.
    SummarizePullRequest { summary: PullRequestSummary },
    /// Asks the people who follow the session for their input (`fctl
    /// ask`): the question, and answers they can give with a click. It
    /// takes the place of one the agent asked before, and an empty
    /// question takes that back. A person's next message answers it.
    /// fctl-agents and control planes from before questions refuse it.
    Ask {
        question: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        options: Vec<String>,
    },
    /// Reads or writes the project's ticket tracker (`fctl ticket`): a
    /// [`crate::tickets::TicketRequest`], which hosts and fctl-agent pass
    /// on as it is, so that what `fctl ticket` does grows with the control
    /// plane and the sandbox's fctl. Hosts and control planes from before
    /// ticket trackers refuse it.
    Ticket {
        #[cfg_attr(feature = "ts", ts(type = "TicketRequest"))]
        request: serde_json::Value,
    },
    /// Reads or posts in Slack (`fctl slack`): a
    /// [`crate::slack::SlackRequest`], which hosts and fctl-agent pass on as
    /// it is, so that what `fctl slack` does grows with the control plane
    /// and the sandbox's fctl. The control plane keeps it to the session's
    /// own thread and the channels its workspace made readable. Hosts and
    /// control planes from before Slack refuse it.
    Slack {
        #[cfg_attr(feature = "ts", ts(type = "SlackRequest"))]
        request: serde_json::Value,
    },
    /// A request to the REST API, from an autopilot's own session (its
    /// sandbox's `fctl`, which has no token): the control plane answers it
    /// as the autopilot's owner, within what the autopilot may do
    /// (`fctl_domain::autopilot::allows`). Hosts, fctl-agents and control
    /// planes from before autopilots refuse it.
    Api {
        /// `GET`, `POST`, `PUT`, `PATCH` or `DELETE`.
        method: String,
        /// The path after the instance's address, with its query:
        /// `/api/v1/projects/my-app/sessions`.
        path: String,
        #[cfg_attr(feature = "ts", ts(optional))]
        body: Option<serde_json::Value>,
    },
    /// A request to the REST API whose body or answer is a file, from an
    /// autopilot's own session as [`AgentCall::Api`]: an upload to send
    /// with a message or a new session, or a download of a file sent in a
    /// session. The host sends the bytes as they are (`POST
    /// /api/v1/runner/sessions/{id}/relay`), and the control plane takes
    /// only those requests this way
    /// (`fctl_domain::autopilot::carries_files`). Hosts, fctl-agents and
    /// control planes from before it refuse it.
    ApiBytes {
        /// `GET` or `POST`.
        method: String,
        /// The path after the instance's address, with its query:
        /// `/api/v1/sessions/ses_…/attachments?name=model.3mf`.
        path: String,
        /// The body, base64: the file to upload.
        #[cfg_attr(feature = "ts", ts(optional))]
        body: Option<String>,
        /// The body's media type; `application/octet-stream` when absent.
        #[cfg_attr(feature = "ts", ts(optional))]
        content_type: Option<String>,
    },
    /// An identity token for the session (`fctl id-token`): an OpenID
    /// Connect ID token its workspace's issuer signs, which says who the
    /// session runs for, in which project and on which runner, for
    /// `audience` alone (docs/identity-tokens.md). Only where the project
    /// lets its agents mint them (`ProjectSettings::id_tokens`), and never
    /// for review agents. Hosts, fctl-agents and control planes from before
    /// it refuse it.
    IdToken {
        /// Whom it is for, its `aud`: `sts.amazonaws.com`, or an address of
        /// your own. Printable ASCII without spaces, up to 512 characters.
        audience: String,
        /// Echoed in its `nonce`, for a verifier that takes each token
        /// once. Up to 512 characters.
        #[cfg_attr(feature = "ts", ts(optional))]
        nonce: Option<String>,
        /// The parts of its subject, in place of the project and the
        /// person (`project:prj_…:user:usr_…`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(
            feature = "ts",
            ts(as = "Option<Vec<crate::identity::SubjectPart>>", optional)
        )]
        subject: Vec<crate::identity::SubjectPart>,
        /// It carries AWS session tags (`https://aws.amazon.com/tags`), for
        /// a role whose trust policy allows `sts:TagSession`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        aws_session_tags: bool,
    },
}

/// The header of `POST /api/v1/runner/sessions/{id}/relay`'s answer (an
/// [`AgentCall::ApiBytes`] from a host) that carries the status of the
/// request it relayed, whose media type and body the answer then has. An
/// answer without it is the relay's own error.
pub const RELAYED_STATUS_HEADER: &str = "Fctl-Relayed-Status";

/// The control plane's answer to an [`AgentCall`].
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentAnswer {
    Memories {
        memories: Vec<Memory>,
    },
    /// The note as it is now: the new one, or the one marked stale. With
    /// `replaces`, also the note it replaced, and with `also_replaces` the
    /// others.
    Memory {
        memory: Memory,
        #[cfg_attr(feature = "ts", ts(optional))]
        replaced: Option<Memory>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Memory>>", optional))]
        also_replaced: Vec<Memory>,
    },
    /// The retrospective recorded, or as it is now updated.
    Retrospective {
        retrospective: Retrospective,
    },
    /// The session's retrospectives, newest first.
    Retrospectives {
        retrospectives: Vec<Retrospective>,
    },
    /// The review thread as it is now.
    Thread {
        thread: ReviewThread,
    },
    /// fctl's review threads on the pull request, oldest first.
    ReviewThreads {
        threads: Vec<FindingThread>,
    },
    /// What fctl posted.
    ReviewPosted {
        review: PostedReview,
    },
    /// The pull request whose description ends with the review agent's
    /// summary now.
    PullRequestSummarized {
        summarized: SummarizedPullRequest,
    },
    /// The session's question as it is now: none once taken back.
    Asked {
        #[cfg_attr(feature = "ts", ts(optional))]
        question: Option<SessionQuestion>,
    },
    /// The tracker's answer to a [`AgentCall::Ticket`]: a
    /// [`crate::tickets::TicketAnswer`], passed on as it is.
    Ticket {
        #[cfg_attr(feature = "ts", ts(type = "TicketAnswer"))]
        answer: serde_json::Value,
    },
    /// Slack's answer to a [`AgentCall::Slack`]: a
    /// [`crate::slack::SlackAnswer`], passed on as it is.
    Slack {
        #[cfg_attr(feature = "ts", ts(type = "SlackAnswer"))]
        answer: serde_json::Value,
    },
    /// The API's answer to an [`AgentCall::Api`]: its HTTP status, and its
    /// body (an [`crate::ApiError`] for a status of 400 or more).
    Api {
        status: u16,
        #[serde(default)]
        body: serde_json::Value,
    },
    /// The API's answer to an [`AgentCall::ApiBytes`]: its HTTP status,
    /// media type and body as they came (a file, or an [`crate::ApiError`]
    /// in JSON for a status of 400 or more).
    ApiBytes {
        status: u16,
        #[cfg_attr(feature = "ts", ts(optional))]
        content_type: Option<String>,
        /// The body, base64.
        #[serde(default)]
        body: String,
    },
    /// The identity token an [`AgentCall::IdToken`] asked for: the signed
    /// JWT, and when it expires (its `exp`).
    IdToken {
        token: String,
        expires_at: Millis,
    },
}

/// A review thread of a pull request, as GitHub has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ReviewThread {
    /// GitHub's id (`PRRT_…`).
    pub id: String,
    pub resolved: bool,
    /// The pull request it is on.
    pub pull_request_url: String,
}

// ───────────────────────────── GitHub ─────────────────────────────

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct GithubInfo {
    pub configured: bool,
    pub app_slug: Option<String>,
    /// Where to install the app on more accounts.
    pub install_url: Option<String>,
    /// The accounts your workspaces work in.
    pub accounts: Vec<String>,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct GithubRepo {
    pub owner: String,
    pub name: String,
    pub full_name: String,
    pub private: bool,
    pub default_branch: String,
    pub description: Option<String>,
    pub pushed_at: Option<String>,
    /// The project already linked to it.
    pub project_id: Option<ProjectId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GithubRepoList {
    pub repos: Vec<GithubRepo>,
}

// ───────────────────────────── Claude credentials ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CredentialStatus {
    Active,
    /// Expired or revoked; connect again.
    Invalid,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ClaudeCredentialInfo {
    pub id: CredentialId,
    pub kind: ClaudeCredentialKind,
    /// The name its person gave it, which says what it is for ("Work
    /// seat"): it goes before its account and its kind wherever it is
    /// named. Absent until they name it.
    pub label: Option<String>,
    pub account_email: Option<String>,
    pub subscription_type: Option<String>,
    /// The login's rate limit tier (`default_claude_max_20x` is Ultra, which
    /// was Max 20x), from `claude auth login`. Absent for long-lived tokens
    /// and for logins fctl kept before it kept the tier.
    pub rate_limit_tier: Option<String>,
    /// Whether sessions on this credential can enable Remote Control.
    pub remote_control: bool,
    pub status: CredentialStatus,
    /// Used for new sessions.
    pub is_default: bool,
    pub created_at: Millis,
    pub last_used_at: Option<Millis>,
    pub expires_at: Option<Millis>,
    /// How much of the plan's usage limits is used, as the sessions on this
    /// credential last reported it: one entry per limit, the five-hour
    /// window first. Empty until a session reports one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<PlanLimit>>", optional))]
    pub usage: Vec<PlanLimit>,
    /// Its token, from `claude setup-token`, is kept on its owner's runners
    /// (`fctl host claude set-token`), never given to fctl: sessions on it run
    /// only on those of their runners that keep it ([`Runner::claude_token`]).
    /// `kind` is `setup_token`, which older clients show it as. One per
    /// person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub on_runners: bool,
    /// When Claude last answered it: a session's first answer from Claude,
    /// or a usage reading, either of which means Claude accepted it.
    /// Absent until a session runs on it, and from control planes before
    /// it.
    pub answered_at: Option<Millis>,
    /// For a long-lived token, `expires_at` is when it runs out: a year
    /// after `claude setup-token` made it. This says fctl counted the
    /// year from when the token was connected, as nobody said when it was
    /// made, so it runs out around then, maybe sooner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub expiry_estimated: bool,
    /// When fctl found it ended (`status` is `invalid`): Claude refused the
    /// token in sessions, or the login in renewing it.
    pub ended_at: Option<Millis>,
    /// An admin token set it (`PUT /api/v1/admin/users/{user}/claude`):
    /// their admins set the next one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub provisioned: bool,
}

/// How much a workspace's admins see of its members' Claude connections,
/// never a token, its account or the label its person gave it. Ordered from
/// least to most: an instance's admins choose the most
/// ([`InstanceSettings::claude_oversight`]), and each workspace's within it
/// ([`ClaudeOversightSettings::oversight`]).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ClaudeOversight {
    /// Nothing of them.
    Off,
    /// Whether each member's sessions there can run: whether they have a
    /// connection, whether Claude still takes it, when its token runs out,
    /// and whether their sessions wait for a usage limit to reset.
    Readiness,
    /// Also what kind of connection it is and who set it, its plan, and
    /// when Claude last answered it.
    #[default]
    Details,
}

impl ClaudeOversight {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Readiness => "readiness",
            Self::Details => "details",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "off" => Some(Self::Off),
            "readiness" => Some(Self::Readiness),
            "details" => Some(Self::Details),
            _ => None,
        }
    }
}

/// How a workspace's admins hear by email, where the instance sends email,
/// of members' Claude connections that run out or stop working. The People
/// tab shows them whatever it says, and each member hears of their own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ClaudeAdminEmail {
    /// Not by email.
    Off,
    /// As each member hears: 30 and 7 days before their token runs out,
    /// and as soon as one stops working.
    Each,
    /// One email a week, while a member's token runs out within 30 days or
    /// stopped working.
    #[default]
    Weekly,
}

impl ClaudeAdminEmail {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Each => "each",
            Self::Weekly => "weekly",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "off" => Some(Self::Off),
            "each" => Some(Self::Each),
            "weekly" => Some(Self::Weekly),
            _ => None,
        }
    }
}

/// What a workspace's admins see of its members' Claude connections, and
/// how they hear of them ([`Workspace::claude_oversight`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ClaudeOversightSettings {
    /// What its admins see: its own choice, within `most`.
    pub oversight: ClaudeOversight,
    /// The most the instance lets them see.
    pub most: ClaudeOversight,
    /// Its admins see how often members' sessions paused on usage limits
    /// (with [`ClaudeOversight::Details`]).
    pub limit_pauses: bool,
    /// The instance lets them ([`InstanceSettings::claude_limit_pauses`]).
    pub limit_pauses_allowed: bool,
    pub admin_email: ClaudeAdminEmail,
}

/// `GET /api/v1/workspaces/{id}/claude` (its admins), and `GET
/// /api/v1/admin/claude` (instance admins, where the instance lets them):
/// what each person's sessions run on, as much of it as they see.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ClaudeOverview {
    /// How much they see: with [`ClaudeOversight::Off`], nobody is listed.
    pub oversight: ClaudeOversight,
    /// They see [`MemberClaude::pauses`].
    pub limit_pauses: bool,
    /// The instance takes admin tokens, which set people's Claude tokens
    /// (`fctl admin users set … --claude-token`).
    pub admin_tokens: bool,
    pub members: Vec<MemberClaude>,
}

/// Whether someone's sessions can run on Claude, there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ClaudeState {
    /// No Claude connection: their sessions can't start.
    None,
    /// Connected, and no session ran on it yet.
    Unused,
    /// Claude takes it.
    Works,
    /// Claude refused it, or ended the login, and they have no other
    /// connection: their sessions can't run.
    Ended,
}

/// One person's Claude connection, as their admins see it: the one their
/// sessions run on there (the one they chose for the workspace, else their
/// default, else their newest that works), or, when none works, the one
/// that ended.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct MemberClaude {
    pub user: UserRef,
    /// The address they are a member as (their primary one in Admin →
    /// People).
    pub email: String,
    pub state: ClaudeState,
    /// When its long-lived token runs out. Absent for logins, which Claude
    /// renews, and for tokens kept on runners, which fctl never reads.
    pub runs_out_at: Option<Millis>,
    /// `runs_out_at` is a year after the token was connected, as nobody
    /// said when `claude setup-token` made it: around then, maybe sooner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub runs_out_estimated: bool,
    /// When fctl found it ended (`state` is `ended`).
    pub ended_at: Option<Millis>,
    /// Their sessions there wait for a usage limit to reset, until then.
    pub paused_until: Option<Millis>,
    /// Which limit: Claude's name for it (`five_hour`, `seven_day`,
    /// `seven_day_opus`, …).
    pub paused_limit: Option<String>,
    /// With [`ClaudeOversight::Details`].
    pub connection: Option<MemberClaudeConnection>,
    /// Where they see them ([`ClaudeOverview::limit_pauses`]).
    pub pauses: Option<LimitPauses>,
}

/// What kind of Claude connection someone's sessions run on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ClaudeConnectionKind {
    /// A long-lived token from `claude setup-token`, which fctl keeps.
    Token,
    /// A full Claude login, which Claude renews.
    Login,
    /// A long-lived token kept on their runners, never given to fctl.
    OnRunners,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct MemberClaudeConnection {
    pub kind: ClaudeConnectionKind,
    /// An admin token set it (`PUT /api/v1/admin/users/{user}/claude`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub set_by_admin_token: bool,
    /// They chose it for this workspace; otherwise it is their default, or
    /// their newest.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub chosen_here: bool,
    /// Its plan: `pro`, `max`, `team`, `enterprise`, as its login said, or
    /// `ultra`, as its limits show. Absent while unknown: a long-lived
    /// token says none.
    pub plan: Option<String>,
    pub connected_at: Millis,
    /// When Claude last answered it.
    pub answered_at: Option<Millis>,
    /// When a session last took it.
    pub used_at: Option<Millis>,
}

/// How often someone's sessions paused on a Claude usage limit, as fctl
/// counts them for 30 days.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct LimitPauses {
    /// In the last 7 days.
    pub week: u32,
    /// In the last 30 days.
    pub month: u32,
    pub last_at: Option<Millis>,
    /// The limit of the last one (`five_hour`, `seven_day`, …).
    pub last_limit: Option<String>,
}

/// Where a Claude plan limit stands, as Claude reported it for the limit
/// that is closest to stopping requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum LimitStatus {
    Allowed,
    /// Close to the limit.
    AllowedWarning,
    /// The limit is reached: sessions pause until it resets.
    Rejected,
}

impl LimitStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::AllowedWarning => "allowed_warning",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "allowed" => Some(Self::Allowed),
            "allowed_warning" => Some(Self::AllowedWarning),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

/// One of a Claude plan's usage limits, from the `rate_limit_event`s that
/// sessions report.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct PlanLimit {
    /// The limit's window, as Claude names it: `five_hour`, `seven_day`
    /// (the week, every model), or a model's own weekly limit
    /// (`seven_day_opus`, `seven_day_sonnet`, …).
    pub window: String,
    /// The share of the limit used, from 0 to 1. Usage can run a little past
    /// the limit, so it can be more.
    pub utilization: Option<f64>,
    /// When the window starts over.
    pub resets_at: Option<Millis>,
    /// Present when Claude reported this limit as the one closest to
    /// stopping requests.
    pub status: Option<LimitStatus>,
    /// When a session reported it.
    pub observed_at: Millis,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AddClaudeTokenRequest {
    /// The output of `claude setup-token` (`sk-ant-oat01-…`).
    pub token: String,
    pub label: Option<String>,
    /// When `claude setup-token` made it, if the person knows: it runs out
    /// a year on. Absent, fctl counts the year from now and says it runs
    /// out around then ([`ClaudeCredentialInfo::expiry_estimated`]). The
    /// same token connected again keeps the date it had.
    pub made_at: Option<Millis>,
}

/// `PATCH /api/v1/me/claude/{id}`: changes one of the caller's Claude
/// connections.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateClaudeCredentialRequest {
    /// Its name, which says what it is for ("Work seat"): `null` or `""`
    /// for none, so that it goes by its account or its kind. Left out, it
    /// stays. Its person sees it, never their workspaces' admins. A
    /// connection an admin token set (`provisioned`) keeps the name its
    /// admins gave it: renaming it is refused.
    #[serde(default, with = "::serde_with::rust::double_option")]
    #[cfg_attr(feature = "ts", ts(optional = nullable, as = "Option<String>"))]
    pub label: Option<Option<String>>,
}

/// `POST /api/v1/me/claude/on-runners`: connects the Claude token the
/// caller keeps on their runners ([`ClaudeCredentialInfo::on_runners`]),
/// which they never give to fctl, and makes it their default. Connecting it
/// again makes it the default again (and renames it, with a label).
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AddClaudeOnRunnersRequest {
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ClaudeLoginState {
    /// Waiting for a runner to pick it up.
    Pending,
    Starting,
    /// Open `url`, approve, then submit the code claude.ai shows.
    AwaitingCode {
        url: String,
    },
    Verifying,
    Succeeded {
        credential_id: CredentialId,
    },
    Failed {
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ClaudeLoginJob {
    pub id: LoginJobId,
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub state: ClaudeLoginState,
    pub created_at: Millis,
    pub updated_at: Millis,
    /// The runner it runs on, once one took it. Absent from older control
    /// planes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub runner: Option<ClaudeLoginRunner>,
}

/// The runner a Claude sign-in runs on, whose host sees the login's
/// long-lived tokens as they pass to fctl: one of the person's own, or,
/// when none of theirs is online, one of someone else's that runs their
/// sessions, whose host could keep the tokens, or answer with a Claude
/// login of its own in their place (docs/security.md).
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct ClaudeLoginRunner {
    pub id: RunnerId,
    pub name: String,
    /// One of the person's own runners.
    #[serde(default)]
    pub yours: bool,
    /// Whose it is, when it isn't theirs: the person who registered it, or
    /// the workspace it enrolled in.
    pub owner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ClaudeLoginCodeRequest {
    pub code: String,
}

// ───────────────────────────── notifications ─────────────────────────────

/// What notifies a person, in every browser where they turned notifications
/// on. A field that is missing has its default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default)]
pub struct NotificationSettings {
    /// A session they follow finished its turn and waits for a reply.
    pub waiting: bool,
    /// A session they follow paused on a Claude usage limit.
    pub paused: bool,
    /// A session they follow failed.
    pub failed: bool,
    /// Starting or resuming a session follows it.
    pub follow_started: bool,
    /// They hear of it from fctl's app in Slack too ("Tell me in Slack"),
    /// in the Slack workspace the session's workspace works in, where they
    /// linked their account and its admins let notifications go there.
    pub slack: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            waiting: true,
            paused: true,
            failed: true,
            follow_started: true,
            slack: false,
        }
    }
}

/// A browser that shows your notifications: its Web Push subscription.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct PushDevice {
    pub id: PushDeviceId,
    /// What the browser was called when it subscribed ("Chrome on macOS").
    pub name: Option<String>,
    /// The push service that delivers to it, e.g. `fcm.googleapis.com`.
    pub service: String,
    pub created_at: Millis,
    /// When a notification last went to it.
    pub last_sent_at: Option<Millis>,
    /// It subscribed with the sign-in this request uses: this browser.
    pub current: bool,
}

/// `GET /api/v1/me/notifications`.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct Notifications {
    pub settings: NotificationSettings,
    pub devices: Vec<PushDevice>,
    /// The instance's VAPID public key (base64url), for
    /// `PushManager.subscribe`. Absent when it cannot send notifications.
    pub public_key: Option<String>,
    /// Where "Tell me in Slack" sends them: your Slack accounts in the
    /// Slack workspaces your workspaces work in, and whether those
    /// workspaces let notifications go there. Absent where the instance has
    /// no Slack app, and from control planes before it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(as = "Option<Vec<crate::slack::SlackNotifyPlace>>", optional)
    )]
    pub slack: Vec<crate::slack::SlackNotifyPlace>,
}

/// `PATCH /api/v1/me/notifications`: the settings to change.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct UpdateNotificationsRequest {
    pub waiting: Option<bool>,
    pub paused: Option<bool>,
    pub failed: Option<bool>,
    pub follow_started: Option<bool>,
    pub slack: Option<bool>,
}

/// A browser's keys for encrypting notifications to it, from
/// `PushSubscription.toJSON()`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PushKeys {
    /// Its P-256 public key, base64url.
    pub p256dh: String,
    /// Its authentication secret, base64url.
    pub auth: String,
}

/// `POST /api/v1/me/notifications/devices`: notifications for a browser.
/// Sending the same endpoint again updates it.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields))]
pub struct AddPushDeviceRequest {
    /// `PushSubscription.endpoint`.
    pub endpoint: String,
    pub keys: PushKeys,
    /// What to call it, e.g. "Chrome on macOS".
    pub name: Option<String>,
}

/// `POST /api/v1/me/notifications/test`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PushTestResult {
    /// Browsers whose push service took the notification.
    pub sent: u32,
    /// Browsers it could not reach. Expired ones are removed.
    pub failed: u32,
}

/// A notification as the control plane sends it to a browser (encrypted,
/// RFC 8291), for its service worker (`web/public/sw.js`) to show.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PushMessage {
    pub title: String,
    pub body: String,
    /// Replaces a notification with the same tag that is still shown.
    pub tag: String,
    /// The page a click opens, a path in the app.
    pub url: String,
    /// Tags of the notifications this one sums up: showing it closes them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub replaces: Vec<String>,
    /// When it happened.
    pub at: Millis,
}

// ───────────────────────────── feed (dashboard live updates) ─────────────────────────────

/// `GET /api/v1/feed/ws`: live updates for the dashboard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FeedServer {
    Hello {
        runners: Vec<Runner>,
        server_time: Millis,
    },
    /// A session the person can see changed.
    Session {
        session: Box<Session>,
    },
    /// A session was deleted or the person lost access.
    SessionRemoved {
        session_id: SessionId,
    },
    Runner {
        runner: Box<Runner>,
    },
    /// A runner was removed (by a person, as its host uninstalled, after
    /// it stayed offline, or rejected or expired while it waited for
    /// approval): lists drop it. Every feed hears of it; it names only the
    /// runner's id.
    RunnerRemoved {
        runner_id: RunnerId,
    },
    /// Agent activity for the visualization: one pulse per event, by session.
    Activity {
        session_id: SessionId,
        project_id: ProjectId,
        /// Event kind or Claude message type (`assistant`, `tool_use`, …).
        kind: String,
        /// Rough size, for the visual weight of the pulse.
        weight: u32,
    },
    ClaudeLogin {
        job: Box<ClaudeLoginJob>,
    },
    /// A session reported new plan usage for one of the person's Claude
    /// credentials: all its limits, as `ClaudeCredentialInfo.usage`.
    ClaudeUsage {
        credential_id: CredentialId,
        usage: Vec<PlanLimit>,
    },
    /// The person's workspaces or invitations changed (they joined or left
    /// one, were invited, or an admin changed one): fetch them again.
    Workspaces,
    Pong,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FeedClient {
    Ping,
}

/// `{}` responses.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Empty {}

/// `{"ok": true}` responses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Ok {
    pub ok: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_settings_default_to_everything() -> Result<(), serde_json::Error> {
        let stored: NotificationSettings = serde_json::from_str(r#"{"waiting":false}"#)?;
        assert_eq!(
            stored,
            NotificationSettings {
                waiting: false,
                ..Default::default()
            }
        );
        assert!(stored.paused && stored.failed && stored.follow_started);
        Ok(())
    }

    #[test]
    fn runners_from_older_control_planes_have_no_drain() -> Result<(), serde_json::Error> {
        let old: Runner = serde_json::from_value(serde_json::json!({
            "id": "rnr_1", "name": "studio", "status": "online", "drivers": [],
            "capacity": 4, "active_sessions": 1, "labels": [], "created_at": 1
        }))?;
        assert_eq!(old.drain, None);
        // An update from an older client changes nothing about draining.
        let update: UpdateRunnerRequest = serde_json::from_str(r#"{"enabled":true}"#)?;
        assert_eq!(update.draining, None);
        Ok(())
    }

    #[test]
    fn workspaces_from_older_control_planes_ask_for_invites() -> Result<(), serde_json::Error> {
        let old: Workspace = serde_json::from_value(serde_json::json!({
            "id": "ws_1", "slug": "side-project", "name": "Side project", "color": "pink",
            "role": "owner", "email": "ada@example.com", "base_role": "editor",
            "require_two_factor": false, "blocked": false, "members": 1, "projects": 0,
            "runners": 0, "runners_online": 0, "github": [], "created_at": 1
        }))?;
        assert!(!old.skip_invites);
        // An update from an older client leaves the step as it is.
        let update: UpdateWorkspaceRequest = serde_json::from_str(r#"{"name":"Side"}"#)?;
        assert_eq!(update.skip_invites, None);
        assert!(!serde_json::to_string(&update)?.contains("skip_invites"));
        Ok(())
    }

    #[test]
    fn everyone_creates_workspaces_unless_admins_said_otherwise() -> Result<(), serde_json::Error> {
        // Settings saved before the setting, and lists from control planes
        // before it, let everyone.
        let stored: InstanceSettings = serde_json::from_str(r#"{"gravatar":false}"#)?;
        assert!(stored.members_create_workspaces);
        let old: WorkspaceList = serde_json::from_value(serde_json::json!({
            "workspaces": [], "invitations": [], "limit": 5
        }))?;
        assert!(old.can_create);
        // An update from an older client leaves it as it is.
        let update: UpdateInstanceSettingsRequest = serde_json::from_str(r#"{"gravatar":true}"#)?;
        assert_eq!(update.members_create_workspaces, None);
        assert!(!serde_json::to_string(&update)?.contains("members_create_workspaces"));
        Ok(())
    }

    #[test]
    fn push_messages_leave_out_what_they_do_not_replace() -> Result<(), serde_json::Error> {
        let m = PushMessage {
            title: "Fix the login test".into(),
            body: "my-app#12 waits for your reply".into(),
            tag: "ses_1".into(),
            url: "/s/ses_1".into(),
            replaces: vec![],
            at: 1,
        };
        let json = serde_json::to_string(&m)?;
        assert!(!json.contains("replaces"));
        assert_eq!(serde_json::from_str::<PushMessage>(&json)?, m);
        Ok(())
    }
}

#[cfg(test)]
mod two_factor_tests {
    use super::ChallengeReason;

    #[test]
    fn challenge_reasons_round_trip_as_serde_names_them() {
        for r in [
            ChallengeReason::Password,
            ChallengeReason::Google,
            ChallengeReason::PasswordReset,
        ] {
            let json = serde_json::to_string(&r).unwrap_or_default();
            assert_eq!(json, format!("\"{}\"", r.as_str()));
            assert_eq!(ChallengeReason::parse(r.as_str()), Some(r));
        }
        assert_eq!(ChallengeReason::parse("phone"), None);
    }
}
