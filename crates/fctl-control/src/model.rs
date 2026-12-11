//! Database rows and their conversion to wire types.

use crate::db::{int, int_bool, opt_int};
use crate::internal::LiveRunners;
use fctl_proto::api::{
    AllowEntry, ClaudeCredentialInfo, CredentialStatus, Identity, PlanLimit, ProjectRepo, Runner,
    RunnerStatus, User, UserStatus,
};
use fctl_proto::runner::{ClaudeAccount, ClaudeCredentialKind, HostHello};
use fctl_proto::session::{
    GithubAccess, InstanceRole, Project, ProjectRole, ProjectSettings, PullRequestRef,
    RemoteControlState, RepoAccess, RepoGrant, RepoRef, RunnerRef, Session, SessionReview,
    SessionRole, SessionSchedule, SessionStats, SessionStatus, UserRef, WorkspaceRef,
    WorkspaceRole,
};
use fctl_proto::{
    AllowId, CredentialId, IdentityId, ProjectId, RunnerId, ScheduleId, SessionId, UserId,
    WorkspaceId,
};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct UserRow {
    /// How the sign-in of the request it came with was made, where it's a
    /// person's own (a browser's, a CLI's or an access token's): what a
    /// workspace's own sign-in requirement checks ([`Self::blocked_by`]).
    /// `None` read from D1, and for service accounts' and autopilots'
    /// requests, which no such requirement holds.
    #[serde(skip)]
    pub request_sign_in: Option<fctl_domain::sign_in::SignedIn>,
    pub id: String,
    pub email: String,
    pub name: String,
    #[serde(default)]
    pub given_name: Option<String>,
    #[serde(default)]
    pub family_name: Option<String>,
    /// What they asked to be called, if they chose a name for it.
    #[serde(default)]
    pub preferred_name: Option<String>,
    pub avatar_url: Option<String>,
    /// Where their picture came from (`user_avatars.source`), when fctl
    /// recorded that.
    #[serde(default)]
    pub avatar_source: Option<String>,
    /// They show their Gravatar while they have no picture of their own.
    #[serde(deserialize_with = "int_bool", default)]
    pub gravatar: bool,
    /// When fctl last looked up their Gravatar.
    #[serde(deserialize_with = "opt_int", default)]
    pub gravatar_checked_at: Option<i64>,
    /// They keep their Claude token out of sandboxes (`Me.claude_stand_in`).
    #[serde(deserialize_with = "int_bool", default)]
    pub claude_stand_in: bool,
    pub password_hash: Option<String>,
    pub role: String,
    pub status: String,
    pub default_credential_id: Option<String>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    #[serde(deserialize_with = "opt_int", default)]
    pub last_login_at: Option<i64>,
    /// When they last signed in or started a session themselves.
    #[serde(deserialize_with = "opt_int", default)]
    pub last_active_at: Option<i64>,
    /// Google sign-ins ask them for the second factor too (their choice).
    #[serde(deserialize_with = "int_bool", default)]
    pub two_factor_google: bool,
    /// When their authenticator app was set up, if it was.
    #[serde(deserialize_with = "opt_int", default)]
    pub totp_at: Option<i64>,
    /// How many passkeys they have.
    #[serde(deserialize_with = "int", default)]
    pub passkeys: i64,
    /// How many of their workspaces require two-factor sign-in.
    #[serde(deserialize_with = "int", default)]
    pub two_factor_workspaces: i64,
    /// Their other email addresses (JSON array).
    #[serde(default)]
    pub other_emails: Option<String>,
    /// How many workspaces they are a member of.
    #[serde(deserialize_with = "int", default)]
    pub workspace_count: i64,
    /// When they last exported their data.
    #[serde(deserialize_with = "opt_int", default)]
    pub exported_at: Option<i64>,
    /// The providers whose accounts sign in to theirs (JSON array), where
    /// a query asks for them ([`PROVIDERS_COLUMN`]).
    #[serde(default)]
    pub providers: Option<String>,
}

/// The column of the providers linked to the account of the users table
/// aliased `u`, for [`UserRow::providers`].
pub const PROVIDERS_COLUMN: &str = "(SELECT json_group_array(DISTINCT i.provider) FROM identities i WHERE i.user_id = u.id) AS providers";

impl UserRow {
    pub fn role(&self) -> InstanceRole {
        InstanceRole::parse(&self.role).unwrap_or(InstanceRole::Member)
    }

    pub fn is_admin(&self) -> bool {
        self.role().is_admin()
    }

    pub fn is_active(&self) -> bool {
        self.status == "active"
    }

    /// The primary instance owner's: it keeps every way in whatever the
    /// sign-in rules say.
    pub fn is_owner(&self) -> bool {
        self.role() == InstanceRole::Owner
    }

    /// All their addresses: the primary one, then those connected to it.
    pub fn addresses(&self) -> Vec<String> {
        let mut all = vec![self.email.clone()];
        all.extend(self.other_emails());
        all
    }

    /// What the instance's sign-in rules require of them, where one covers
    /// a domain of theirs: never of the primary instance owner.
    pub fn sign_in_required(
        &self,
        settings: &fctl_proto::api::InstanceSettings,
    ) -> Option<fctl_domain::sign_in::Required> {
        let addresses = self.addresses();
        let addresses: Vec<&str> = addresses.iter().map(String::as_str).collect();
        fctl_domain::sign_in::required(&settings.sign_in, &addresses, self.is_owner())
    }

    /// Whether a sign-in made `how` lets them in under the instance's
    /// sign-in rules; else what the rules require.
    pub fn admits(
        &self,
        settings: &fctl_proto::api::InstanceSettings,
        how: &fctl_domain::sign_in::SignedIn,
    ) -> Result<(), fctl_domain::sign_in::Required> {
        let addresses = self.addresses();
        let addresses: Vec<&str> = addresses.iter().map(String::as_str).collect();
        fctl_domain::sign_in::admits(&settings.sign_in, &addresses, self.is_owner(), how)
    }

    pub fn has_password(&self) -> bool {
        self.password_hash.is_some()
    }

    /// Whether they have an authenticator app: two-factor sign-in is on.
    pub fn has_second_factor(&self) -> bool {
        self.totp_at.is_some()
    }

    /// What they have beyond a password or Google.
    pub fn factors(&self) -> fctl_domain::two_factor::Factors {
        fctl_domain::two_factor::Factors {
            authenticator: self.totp_at.is_some(),
            passkeys: self.passkeys > 0,
        }
    }

    /// The instance's settings as two-factor sign-in applies them to this
    /// account: as if the instance required it, when one of their
    /// workspaces does.
    pub fn two_factor_settings(
        &self,
        settings: &fctl_proto::api::InstanceSettings,
    ) -> fctl_proto::api::InstanceSettings {
        fctl_domain::two_factor::with_workspaces(settings, self.two_factor_workspaces > 0)
    }

    /// Whether a workspace is closed to them: it requires two-factor
    /// sign-in, which they haven't set up, or its own sign-in requirement
    /// covers them and the sign-in of this request doesn't meet it
    /// ([`Self::sign_in_blocked`]). `require_two_factor` is its admins'
    /// choice: the instance's requirement closes their whole account
    /// instead (`fctl_domain::two_factor::workspace_requires`).
    /// `sign_in`: its requirement as [`workspace_sign_in!`] reads it, where
    /// it covers them.
    pub fn blocked_by(
        &self,
        settings: &fctl_proto::api::InstanceSettings,
        require_two_factor: bool,
        sign_in: Option<&str>,
    ) -> bool {
        (require_two_factor
            && fctl_domain::two_factor::workspace_blocked(
                settings,
                self.has_password(),
                self.factors(),
            ))
            || self.sign_in_blocked(sign_in)
    }

    /// Whether a workspace's own sign-in requirement, which covers them
    /// (`sign_in`, as [`workspace_sign_in!`] reads it), closes it to the
    /// request they come with.
    pub fn sign_in_blocked(&self, sign_in: Option<&str>) -> bool {
        let rule =
            sign_in.and_then(|j| serde_json::from_str::<fctl_proto::api::SignInRule>(j).ok());
        fctl_domain::sign_in::workspace_closed(rule.as_ref(), self.request_sign_in.as_ref())
    }

    /// Their other email addresses.
    pub fn other_emails(&self) -> Vec<String> {
        self.other_emails
            .as_deref()
            .and_then(|j| serde_json::from_str::<Vec<Option<String>>>(j).ok())
            .map(|v| v.into_iter().flatten().collect())
            .unwrap_or_default()
    }

    pub fn user_id(&self) -> UserId {
        UserId(self.id.clone())
    }

    /// Their picture, as far as their Gravatar goes.
    pub fn picture(&self) -> fctl_domain::avatar::Picture {
        fctl_domain::avatar::Picture {
            some: self.avatar_url.is_some(),
            source: self
                .avatar_source
                .as_deref()
                .and_then(fctl_proto::api::AvatarSource::parse),
        }
    }

    pub fn to_user(&self) -> User {
        User {
            id: self.user_id(),
            email: self.email.clone(),
            name: self.name.clone(),
            given_name: self.given_name.clone(),
            family_name: self.family_name.clone(),
            preferred_name: self.preferred_name.clone(),
            avatar_url: self.avatar_url.clone(),
            role: self.role(),
            status: UserStatus::parse(&self.status).unwrap_or(UserStatus::Disabled),
            has_password: self.has_password(),
            two_factor: self.has_second_factor(),
            passkeys: self.passkeys.max(0) as u32,
            created_at: self.created_at,
            last_login_at: self.last_login_at,
            last_active_at: self.last_active_at,
            emails: self.other_emails(),
            workspaces: self.workspace_count.max(0) as u32,
            providers: self
                .providers
                .as_deref()
                .and_then(|j| serde_json::from_str::<Vec<Option<String>>>(j).ok())
                .map(|v| v.into_iter().flatten().collect())
                .unwrap_or_default(),
        }
    }

    pub fn to_ref(&self) -> UserRef {
        UserRef {
            id: self.user_id(),
            name: self.name.clone(),
            avatar_url: self.avatar_url.clone(),
        }
    }

    /// What agents call them (`fctl_domain::validate::called`); nothing,
    /// once their account is deleted.
    pub fn called(&self) -> Option<String> {
        if fctl_domain::account::is_tombstone(&self.email) {
            return None;
        }
        fctl_domain::validate::called(
            self.preferred_name.as_deref(),
            self.given_name.as_deref(),
            &self.name,
        )
    }

    /// What fctl calls them where it writes to them by name: what agents
    /// call them, or else their full name.
    pub fn addressed(&self) -> String {
        self.called().unwrap_or_else(|| self.name.clone())
    }
}

/// The SELECT list for [`UserRow`], prefixed with a table alias.
pub fn user_columns(alias: &str) -> String {
    let mut columns: Vec<String> = [
        "id",
        "email",
        "name",
        "given_name",
        "family_name",
        "preferred_name",
        "avatar_url",
        "password_hash",
        "role",
        "status",
        "default_credential_id",
        "created_at",
        "last_login_at",
        "last_active_at",
        "two_factor_google",
        "gravatar",
        "gravatar_checked_at",
        "claude_stand_in",
        "exported_at",
    ]
    .iter()
    .map(|c| format!("{alias}.{c} AS {c}"))
    .collect();
    columns.push(format!(
        "(SELECT ua.source FROM user_avatars ua WHERE ua.user_id = {alias}.id) AS avatar_source"
    ));
    columns.push(format!(
        "(SELECT a.created_at FROM authenticator_apps a WHERE a.user_id = {alias}.id) AS totp_at"
    ));
    columns.push(format!(
        "(SELECT COUNT(*) FROM passkeys p WHERE p.user_id = {alias}.id) AS passkeys"
    ));
    columns.push(format!(
        "(SELECT COUNT(*) FROM workspace_members wm JOIN workspaces w ON w.id = wm.workspace_id \
         WHERE wm.user_id = {alias}.id AND w.require_two_factor = 1) AS two_factor_workspaces"
    ));
    columns.push(format!(
        "(SELECT json_group_array(e.email) FROM user_emails e WHERE e.user_id = {alias}.id \
         AND e.email != {alias}.email) AS other_emails"
    ));
    columns.push(format!(
        "(SELECT COUNT(*) FROM workspace_members wm WHERE wm.user_id = {alias}.id) AS workspace_count"
    ));
    columns.join(", ")
}

#[derive(Clone, Debug, Deserialize)]
pub struct IdentityRow {
    pub id: String,
    pub provider: String,
    pub email: Option<String>,
    #[serde(default)]
    pub vouched_domain: Option<String>,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
}

impl IdentityRow {
    pub fn to_identity(&self) -> Identity {
        Identity {
            id: IdentityId(self.id.clone()),
            provider: self.provider.clone(),
            email: self.email.clone(),
            domain: self.vouched_domain.clone(),
            name: self.name.clone(),
            avatar_url: self.avatar_url.clone(),
            created_at: self.created_at,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct AllowRow {
    pub id: String,
    pub pattern: String,
    pub role: String,
    pub note: Option<String>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    pub created_by_id: Option<String>,
    pub created_by_name: Option<String>,
    pub user_id: Option<String>,
}

impl AllowRow {
    pub fn to_entry(&self) -> AllowEntry {
        AllowEntry {
            id: AllowId(self.id.clone()),
            pattern: self.pattern.clone(),
            role: InstanceRole::parse(&self.role).unwrap_or(InstanceRole::Member),
            note: self.note.clone(),
            created_by: match (&self.created_by_id, &self.created_by_name) {
                (Some(id), Some(name)) => Some(UserRef {
                    id: UserId(id.clone()),
                    name: name.clone(),
                    avatar_url: None,
                }),
                _ => None,
            },
            created_at: self.created_at,
            user_id: self.user_id.clone().map(UserId),
        }
    }
}

/// The workspace of a project or session row, and the caller's membership.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct WorkspaceCols {
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub workspace_slug: Option<String>,
    #[serde(default)]
    pub workspace_name: Option<String>,
    #[serde(default)]
    pub workspace_color: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub workspace_avatar_at: Option<i64>,
    #[serde(default)]
    pub workspace_base_role: Option<String>,
    #[serde(deserialize_with = "int_bool", default)]
    pub workspace_two_factor: bool,
    /// Its own sign-in requirement, where it covers the caller
    /// ([`workspace_sign_in!`]).
    #[serde(default)]
    pub workspace_sign_in: Option<String>,
    /// The caller's role in it.
    #[serde(default)]
    pub workspace_role: Option<String>,
}

impl WorkspaceCols {
    pub fn to_ref(&self) -> Option<WorkspaceRef> {
        Some(workspace_ref(
            self.workspace_id.as_deref()?,
            self.workspace_slug.as_deref()?,
            self.workspace_name.as_deref()?,
            self.workspace_color.as_deref(),
            self.workspace_avatar_at,
        ))
    }

    /// The caller's membership, `user` being the caller.
    pub fn membership(
        &self,
        user: &UserRow,
        settings: &fctl_proto::api::InstanceSettings,
    ) -> Option<fctl_domain::workspace::Membership> {
        let role = WorkspaceRole::parse(self.workspace_role.as_deref()?)?;
        Some(fctl_domain::workspace::Membership {
            role,
            base_role: self
                .workspace_base_role
                .as_deref()
                .and_then(fctl_proto::api::BaseRole::parse)
                .unwrap_or_default(),
            blocked: user.blocked_by(
                settings,
                self.workspace_two_factor,
                self.workspace_sign_in.as_deref(),
            ),
        })
    }
}

/// The path of a workspace's uploaded avatar, which changes with it.
pub fn avatar_url(id: &str, updated_at: Option<i64>) -> Option<String> {
    updated_at.map(|v| format!("/api/v1/workspaces/{id}/avatar?v={v}"))
}

/// `color`: as the workspace's `color` column keeps it, a workspace color's
/// name or a color of its own (`fctl_domain::workspace::color`).
pub fn workspace_ref(
    id: &str,
    slug: &str,
    name: &str,
    color: Option<&str>,
    avatar_at: Option<i64>,
) -> WorkspaceRef {
    let (color, hex) = fctl_domain::workspace::color(color);
    WorkspaceRef {
        id: WorkspaceId(id.to_owned()),
        slug: slug.to_owned(),
        name: name.to_owned(),
        color,
        hex,
        avatar_url: avatar_url(id, avatar_at),
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProjectRow {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    /// Its icon, as JSON (`ProjectIcon`).
    #[serde(default)]
    pub icon: Option<String>,
    pub repo_owner: Option<String>,
    pub repo_name: Option<String>,
    pub default_branch: String,
    pub settings: String,
    pub created_by: String,
    pub creator_name: Option<String>,
    pub creator_avatar: Option<String>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    #[serde(deserialize_with = "int")]
    pub updated_at: i64,
    #[serde(deserialize_with = "opt_int", default)]
    pub archived_at: Option<i64>,
    /// The caller's membership role (from a LEFT JOIN).
    pub member_role: Option<String>,
    #[serde(deserialize_with = "int", default)]
    pub active_sessions: i64,
    #[serde(deserialize_with = "int", default)]
    pub total_sessions: i64,
    #[serde(deserialize_with = "opt_int", default)]
    pub last_activity_at: Option<i64>,
    /// Repositories in `project_repos` named one by one.
    #[serde(deserialize_with = "int", default)]
    pub other_repos: i64,
    /// The account of an owner-wide grant in `project_repos`.
    #[serde(default)]
    pub all_repos_of: Option<String>,
    /// What the caller asked for when they last started a session in it
    /// (`project_choices`, a LEFT JOIN).
    #[serde(default)]
    pub last_model: Option<String>,
    #[serde(default)]
    pub last_effort: Option<String>,
    /// Its workspace lets projects have autopilots, and its own autopilot,
    /// if it has one (LEFT JOINs).
    #[serde(deserialize_with = "int_bool", default)]
    pub workspace_autopilots: bool,
    #[serde(default)]
    pub autopilot_state: Option<String>,
    #[serde(default)]
    pub autopilot_scope: Option<String>,
    #[serde(deserialize_with = "int", default)]
    pub autopilot_asks: i64,
    #[serde(default)]
    pub autopilot_session_status: Option<String>,
    /// Its own session, where the caller may open it.
    #[serde(default)]
    pub autopilot_session_id: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub autopilot_session_number: Option<i64>,
    #[serde(deserialize_with = "opt_int", default)]
    pub autopilot_session_created_at: Option<i64>,
    #[serde(deserialize_with = "opt_int", default)]
    pub autopilot_wake_at: Option<i64>,
    #[serde(flatten)]
    pub workspace: WorkspaceCols,
}

impl ProjectRow {
    /// The workspace's id ("" for a project from before workspaces, which
    /// the migration gives one).
    pub fn workspace_id(&self) -> &str {
        self.workspace.workspace_id.as_deref().unwrap_or_default()
    }

    pub fn settings(&self) -> ProjectSettings {
        serde_json::from_str(&self.settings).unwrap_or_default()
    }

    pub fn repo(&self) -> Option<RepoRef> {
        match (&self.repo_owner, &self.repo_name) {
            (Some(owner), Some(name)) => Some(RepoRef {
                owner: owner.clone(),
                name: name.clone(),
            }),
            _ => None,
        }
    }

    pub fn member_role(&self) -> Option<ProjectRole> {
        self.member_role.as_deref().and_then(ProjectRole::parse)
    }

    /// Its autopilot as lists show it, or whether it may have one; `None`
    /// where neither is so.
    pub fn autopilot(&self) -> Option<fctl_proto::session::ProjectAutopilot> {
        use fctl_proto::autopilot::{AutopilotScope, AutopilotState};
        let state = self
            .autopilot_state
            .as_deref()
            .and_then(AutopilotState::parse);
        if state.is_none() && !self.workspace_autopilots {
            return None;
        }
        let working = state == Some(AutopilotState::On)
            && self
                .autopilot_session_status
                .as_deref()
                .and_then(SessionStatus::parse)
                .is_some_and(fctl_domain::autopilot::at_work);
        Some(fctl_proto::session::ProjectAutopilot {
            allowed: self.workspace_autopilots,
            state,
            scope: self
                .autopilot_scope
                .as_deref()
                .and_then(AutopilotScope::parse),
            asks: u32::try_from(self.autopilot_asks.max(0)).unwrap_or(0),
            working,
            session: match (
                &self.autopilot_session_id,
                self.autopilot_session_number,
                self.autopilot_session_status
                    .as_deref()
                    .and_then(SessionStatus::parse),
                self.autopilot_session_created_at,
            ) {
                (Some(id), Some(number), Some(status), Some(started_at)) => {
                    Some(fctl_proto::autopilot::AutopilotSession {
                        id: SessionId(id.clone()),
                        number: u32::try_from(number).unwrap_or(0),
                        status,
                        started_at,
                        // The sidebar's summary doesn't show them.
                        context_tokens: None,
                        runner: None,
                        runner_away_since: None,
                    })
                }
                _ => None,
            },
            wake_at: self
                .autopilot_wake_at
                .filter(|_| state == Some(AutopilotState::On)),
        })
    }

    pub fn to_project(&self, effective_role: Option<ProjectRole>) -> Project {
        Project {
            id: ProjectId(self.id.clone()),
            workspace: self.workspace.to_ref(),
            slug: self.slug.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            // One that doesn't read as an icon reads as none: the web app
            // draws the one that fits.
            icon: self
                .icon
                .as_deref()
                .and_then(|i| serde_json::from_str(i).ok()),
            repo: self.repo(),
            other_repos: self.other_repos.max(0) as u32,
            all_repos_of: self.all_repos_of.clone(),
            default_branch: self.default_branch.clone(),
            settings: self.settings(),
            role: effective_role,
            created_by: UserRef {
                id: UserId(self.created_by.clone()),
                name: self.creator_name.clone().unwrap_or_default(),
                avatar_url: self.creator_avatar.clone(),
            },
            created_at: self.created_at,
            updated_at: self.updated_at,
            archived_at: self.archived_at,
            active_sessions: self.active_sessions.max(0) as u32,
            total_sessions: self.total_sessions.max(0) as u32,
            last_activity_at: self.last_activity_at,
            last_model: self.last_model.clone(),
            last_effort: self.last_effort.clone(),
            autopilot: self.autopilot(),
        }
    }
}

/// A repository a project's agents may use besides its primary one
/// (`project_repos`; `name` is `*` for an owner-wide grant).
#[derive(Clone, Debug, Deserialize)]
pub struct RepoRow {
    pub owner: String,
    pub name: String,
    pub access: String,
    pub added_by: Option<String>,
    pub adder_name: Option<String>,
    pub adder_avatar: Option<String>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
}

/// SELECT for [`RepoRow`]. Bind: `?1` = project id.
pub const REPO_SELECT: &str = "SELECT r.owner, r.name, r.access, r.added_by, u.name AS adder_name, \
    u.avatar_url AS adder_avatar, r.created_at FROM project_repos r LEFT JOIN users u ON u.id = r.added_by \
    WHERE r.project_id = ?1 ORDER BY r.owner, r.name = '*' DESC, r.name";

/// `name` of an owner-wide grant in `project_repos`.
pub const ALL_REPOS: &str = "*";

impl RepoRow {
    pub fn grant(&self) -> RepoGrant {
        RepoGrant {
            owner: self.owner.clone(),
            name: (self.name != ALL_REPOS).then(|| self.name.clone()),
            access: RepoAccess::parse(&self.access).unwrap_or_default(),
        }
    }

    pub fn to_repo(&self) -> ProjectRepo {
        let grant = self.grant();
        ProjectRepo {
            owner: grant.owner,
            name: grant.name,
            access: grant.access,
            primary: false,
            added_by: match (&self.added_by, &self.adder_name) {
                (Some(id), Some(name)) => Some(UserRef {
                    id: UserId(id.clone()),
                    name: name.clone(),
                    avatar_url: self.adder_avatar.clone(),
                }),
                _ => None,
            },
            added_at: Some(self.created_at),
        }
    }
}

/// SELECT for projects with their workspace, the caller's roles and what
/// they last started a session with, session counts and their other
/// repositories. Bind: `?1` = caller user id. The counts leave out the
/// sessions the lists do: review agents', and those of schedules that hide
/// theirs.
pub const PROJECT_SELECT: &str = concat!(
    "SELECT p.id, p.slug, p.name, p.description, p.icon, p.repo_owner, p.repo_name, \
    p.default_branch, p.settings, p.session_counter, p.created_by, cu.name AS creator_name, \
    cu.avatar_url AS creator_avatar, p.created_at, p.updated_at, p.archived_at, m.role AS member_role, \
    (SELECT COUNT(*) FROM sessions s WHERE s.project_id = p.id AND s.status IN ('provisioning','preparing','running','idle','paused','stopping') \
      AND NOT EXISTS (SELECT 1 FROM reviews rv WHERE rv.session_id = s.id) \
      AND NOT EXISTS (SELECT 1 FROM schedules sc WHERE sc.id = s.schedule_id AND sc.hide_sessions = 1) \
      AND (s.autopilot_role IS NULL OR s.autopilot_role != 'pilot')) AS active_sessions, \
    (SELECT COUNT(*) FROM sessions s WHERE s.project_id = p.id \
      AND NOT EXISTS (SELECT 1 FROM reviews rv WHERE rv.session_id = s.id) \
      AND NOT EXISTS (SELECT 1 FROM schedules sc WHERE sc.id = s.schedule_id AND sc.hide_sessions = 1) \
      AND (s.autopilot_role IS NULL OR s.autopilot_role != 'pilot')) AS total_sessions, \
    (SELECT MAX(COALESCE(s.last_activity_at, s.created_at)) FROM sessions s WHERE s.project_id = p.id \
      AND NOT EXISTS (SELECT 1 FROM reviews rv WHERE rv.session_id = s.id) \
      AND NOT EXISTS (SELECT 1 FROM schedules sc WHERE sc.id = s.schedule_id AND sc.hide_sessions = 1) \
      AND (s.autopilot_role IS NULL OR s.autopilot_role != 'pilot')) AS last_activity_at, \
    (SELECT COUNT(*) FROM project_repos r WHERE r.project_id = p.id AND r.name != '*') AS other_repos, \
    (SELECT r.owner FROM project_repos r WHERE r.project_id = p.id AND r.name = '*' LIMIT 1) AS all_repos_of, \
    w.id AS workspace_id, w.slug AS workspace_slug, w.name AS workspace_name, w.color AS workspace_color, \
    w.avatar_updated_at AS workspace_avatar_at, w.base_role AS workspace_base_role, \
    w.require_two_factor AS workspace_two_factor, ",
    crate::workspace_sign_in!(),
    " AS workspace_sign_in, wm.role AS workspace_role, \
    c.model AS last_model, c.effort AS last_effort, \
    w.autopilots AS workspace_autopilots, ap.state AS autopilot_state, ap.scope AS autopilot_scope, \
    CASE WHEN ap.scope = 'workspace' AND COALESCE(wm.role, '') NOT IN ('owner', 'admin') THEN 0 \
      ELSE (SELECT COUNT(*) FROM autopilot_asks aa WHERE aa.project_id = ap.project_id AND aa.status = 'open') END \
      AS autopilot_asks, \
    aps.status AS autopilot_session_status, \
    CASE WHEN ap.scope = 'workspace' AND COALESCE(wm.role, '') NOT IN ('owner', 'admin') THEN NULL ELSE aps.id END \
      AS autopilot_session_id, \
    aps.number AS autopilot_session_number, aps.created_at AS autopilot_session_created_at, \
    ap.wake_at AS autopilot_wake_at \
    FROM projects p \
    LEFT JOIN users cu ON cu.id = p.created_by \
    LEFT JOIN workspaces w ON w.id = p.workspace_id \
    LEFT JOIN workspace_members wm ON wm.workspace_id = p.workspace_id AND wm.user_id = ?1 \
    LEFT JOIN project_members m ON m.project_id = p.id AND m.user_id = ?1 \
    LEFT JOIN project_choices c ON c.project_id = p.id AND c.user_id = ?1 \
    LEFT JOIN autopilots ap ON ap.project_id = p.id \
    LEFT JOIN sessions aps ON aps.id = ap.session_id"
);

/// What lets the caller see a project, for `WHERE` clauses with
/// [`PROJECT_SELECT`] (or [`SESSION_SELECT`]): they are in its workspace,
/// and an admin there, or its base role or their membership gives them a
/// role. Workspaces closed to them (two-factor) are left out in Rust.
pub const PROJECT_VISIBLE: &str = "wm.user_id IS NOT NULL AND (wm.role IN ('owner', 'admin') OR w.base_role != 'none' OR m.role IS NOT NULL)";

/// The order the caller puts their workspaces in (`w`, with their
/// membership `wm`), for `ORDER BY`: theirs (`wm.position`), then the ones
/// they haven't placed, in the order they joined them.
#[macro_export]
macro_rules! workspace_order {
    () => {
        "wm.position IS NULL, wm.position, wm.created_at, w.name, w.id"
    };
}

/// A workspace's own sign-in requirement (`w.sign_in`, JSON) where it
/// covers its member whose address there is `$email` (`wm.email` unless
/// given): one of its domains is that address's. NULL elsewhere. For
/// [`UserRow::blocked_by`].
#[macro_export]
macro_rules! workspace_sign_in {
    () => {
        $crate::workspace_sign_in!("w", "wm.email")
    };
    ($w:literal, $email:literal) => {
        concat!(
            "CASE WHEN ",
            $w,
            ".sign_in IS NOT NULL AND EXISTS (SELECT 1 FROM json_each(",
            $w,
            ".sign_in, '$.domains') d WHERE d.value = lower(substr(",
            $email,
            ", instr(",
            $email,
            ", '@') + 1))) THEN ",
            $w,
            ".sign_in END"
        )
    };
}

/// [`workspace_order!`], for queries with [`crate::workspaces::WORKSPACE_SELECT`].
pub const WORKSPACE_ORDER: &str = workspace_order!();

/// The order the caller puts projects in, for `ORDER BY` with
/// [`PROJECT_SELECT`]: by workspace ([`WORKSPACE_ORDER`]), then as they put
/// each one's projects (`wm.project_order`), the ones they haven't placed
/// last, oldest first.
pub const PROJECT_ORDER: &str = concat!(
    workspace_order!(),
    ", COALESCE((SELECT o.key FROM json_each(wm.project_order) o WHERE o.value = p.id), \
    json_array_length(wm.project_order), 0), p.created_at, p.id"
);

#[derive(Clone, Debug, Deserialize)]
pub struct SessionRow {
    pub id: String,
    pub project_id: String,
    pub project_slug: String,
    #[serde(deserialize_with = "int")]
    pub number: i64,
    pub title: String,
    pub description: Option<String>,
    pub prompt: String,
    /// The task's attachments, JSON.
    #[serde(default)]
    pub prompt_attachments: Option<String>,
    pub status: String,
    pub status_reason: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub resume_at: Option<i64>,
    pub created_by: String,
    pub creator_name: Option<String>,
    pub creator_avatar: Option<String>,
    pub credential_id: Option<String>,
    /// The Claude connection it runs on, when it is the caller's.
    #[serde(default)]
    pub my_credential_id: Option<String>,
    /// Whose Claude connection it runs on (LEFT JOINs: NULL once it's gone).
    #[serde(default)]
    pub claude_user_id: Option<String>,
    #[serde(default)]
    pub claude_user_name: Option<String>,
    #[serde(default)]
    pub claude_user_avatar: Option<String>,
    pub runner_id: Option<String>,
    pub runner_name: Option<String>,
    pub branch: Option<String>,
    pub base_branch: Option<String>,
    pub model: Option<String>,
    /// The effort level the session asked for (`fctl run --effort`), which
    /// its runs pass to Claude.
    pub effort: Option<String>,
    /// The effort level Claude reported it works at (NULL until it did, and
    /// when its model takes none).
    #[serde(default)]
    pub claude_effort: Option<String>,
    pub claude_session_id: String,
    #[serde(deserialize_with = "opt_int", default)]
    pub pr_number: Option<i64>,
    pub pr_url: Option<String>,
    pub pr_title: Option<String>,
    pub pr_state: Option<String>,
    /// Every pull request it found, JSON (NULL before it found any, and for
    /// sessions from before the column).
    #[serde(default)]
    pub pull_requests: Option<String>,
    pub remote_control: Option<String>,
    pub stats: String,
    #[serde(deserialize_with = "int_bool")]
    pub archived: bool,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    #[serde(deserialize_with = "int")]
    pub updated_at: i64,
    #[serde(deserialize_with = "opt_int", default)]
    pub started_at: Option<i64>,
    #[serde(deserialize_with = "opt_int", default)]
    pub ended_at: Option<i64>,
    #[serde(deserialize_with = "opt_int", default)]
    pub last_activity_at: Option<i64>,
    /// When a person last sent it a message (NULL: nobody has since the
    /// column).
    #[serde(deserialize_with = "opt_int", default)]
    pub messaged_at: Option<i64>,
    /// When a person last sent it a message that didn't answer its agent's
    /// question (NULL: nobody has; `messaged_at` from before the column).
    #[serde(deserialize_with = "opt_int", default)]
    pub requested_at: Option<i64>,
    /// What its agent may do on GitHub, as it started (NULL: push).
    #[serde(default)]
    pub github_access: Option<String>,
    /// What its project's settings let agents do on GitHub now.
    #[serde(default)]
    pub project_github_access: Option<String>,
    /// The model and effort level its project's settings give sessions
    /// that ask for none, which it shows until it starts.
    #[serde(default)]
    pub project_model: Option<String>,
    #[serde(default)]
    pub project_effort: Option<String>,
    /// Its agent reaches the GitHub issues of the repositories it writes
    /// to, whatever its project's tracker says
    /// (`fctl_domain::tickets::session_issues`).
    #[serde(deserialize_with = "int_bool", default)]
    pub github_issues: bool,
    /// The caller's project membership role and share role (LEFT JOINs).
    pub member_role: Option<String>,
    pub share_role: Option<String>,
    /// Whether the caller follows it (a LEFT JOIN).
    #[serde(deserialize_with = "int_bool", default)]
    pub following: bool,
    /// For a review agent's session, the pull request it reviews (a LEFT
    /// JOIN of `reviews`): its repository, number, URL, title and commit.
    #[serde(default)]
    pub review_repo: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub review_number: Option<i64>,
    #[serde(default)]
    pub review_pr_url: Option<String>,
    #[serde(default)]
    pub review_title: Option<String>,
    #[serde(default)]
    pub review_sha: Option<String>,
    /// The schedule it started from, and its name while it exists (a LEFT
    /// JOIN of `schedules`).
    #[serde(default)]
    pub schedule_id: Option<String>,
    #[serde(default)]
    pub schedule_name: Option<String>,
    /// The service account that started it for its person, and its name,
    /// absent once it's deleted.
    #[serde(default)]
    pub service_account_id: Option<String>,
    #[serde(default)]
    pub service_account_name: Option<String>,
    /// The ticket it started from (JSON: `crate::delegations::TicketColumn`).
    #[serde(default)]
    pub ticket: Option<String>,
    /// The Slack thread it started from (JSON: a `SessionSlack`).
    #[serde(default)]
    pub slack: Option<String>,
    /// Its agent's open question, as JSON (`SessionQuestion`).
    #[serde(default)]
    pub question: Option<String>,
    /// The autopilot it belongs to (its home project's id and slug) and
    /// what it is to it: `pilot` or `crew`.
    #[serde(default)]
    pub autopilot_id: Option<String>,
    #[serde(default)]
    pub autopilot_role: Option<String>,
    #[serde(default)]
    pub autopilot_slug: Option<String>,
    /// For an autopilot's own session, its scope: `project` or `workspace`.
    #[serde(default)]
    pub autopilot_scope: Option<String>,
    #[serde(flatten)]
    pub workspace: WorkspaceCols,
}

impl SessionRow {
    /// The autopilot it belongs to; `None` for other sessions.
    pub fn autopilot(&self) -> Option<fctl_proto::autopilot::SessionAutopilot> {
        Some(fctl_proto::autopilot::SessionAutopilot {
            role: fctl_proto::autopilot::AutopilotRole::parse(self.autopilot_role.as_deref()?),
            project_id: ProjectId(self.autopilot_id.clone()?),
            project_slug: self.autopilot_slug.clone().unwrap_or_default(),
        })
    }

    /// Whether it is an autopilot's own session.
    pub fn is_pilot(&self) -> bool {
        self.autopilot_role.as_deref() == Some("pilot")
    }

    /// The pull request a review agent's session reviews; `None` for other
    /// sessions.
    pub fn review(&self) -> Option<SessionReview> {
        Some(SessionReview {
            repo: RepoRef::parse(self.review_repo.as_deref()?)?,
            number: u64::try_from(self.review_number?).ok()?,
            url: self.review_pr_url.clone()?,
            title: self.review_title.clone(),
            head_sha: self.review_sha.clone()?,
        })
    }

    /// Whether it is a review agent's session, which takes no messages.
    pub fn is_review(&self) -> bool {
        self.review_repo.is_some()
    }

    /// The schedule it started from; `None` for other sessions.
    pub fn schedule(&self) -> Option<SessionSchedule> {
        Some(SessionSchedule {
            id: ScheduleId(self.schedule_id.clone()?),
            name: self.schedule_name.clone(),
        })
    }

    /// The model it works on: Claude's since it started, which its
    /// SessionObject keeps in `model`; until then the one it will start on.
    pub fn model(&self) -> Option<String> {
        if self.started_at.is_some() {
            return self.model.clone();
        }
        fctl_domain::settings::starts_on(self.model.as_deref(), self.project_model.as_deref())
    }

    /// The effort level it works at: as Claude last reported it (none when
    /// its model takes none), and until Claude has, the one it will start
    /// at, or the one someone switched it to since.
    pub fn effort(&self) -> Option<String> {
        if self.started_at.is_some() || self.claude_effort.is_some() {
            return self.claude_effort.clone();
        }
        fctl_domain::settings::starts_on(self.effort.as_deref(), self.project_effort.as_deref())
    }

    /// What its agent may do on GitHub now, as its tokens are minted and
    /// its pages say: what it started with, within its project's settings
    /// as they are now. A value this version doesn't know reads as the
    /// least.
    pub fn github_access(&self) -> GithubAccess {
        let known = |v: &Option<String>| {
            v.as_deref()
                .map(|v| GithubAccess::parse(v).unwrap_or(GithubAccess::Read))
        };
        fctl_domain::limits::effective(
            known(&self.github_access),
            known(&self.project_github_access),
        )
    }

    /// What its agent may have done on GitHub since it started, for whom
    /// may steer it (`fctl_domain::limits::Limits::session_role`): what it
    /// started with, even once its project holds it lower, since the
    /// tokens in its sandbox last until they expire. A value this version
    /// doesn't know counts as the most.
    pub fn started_github(&self) -> GithubAccess {
        self.github_access
            .as_deref()
            .map_or(GithubAccess::Push, |v| {
                GithubAccess::parse(v).unwrap_or(GithubAccess::Push)
            })
    }

    pub fn status(&self) -> SessionStatus {
        SessionStatus::parse(&self.status).unwrap_or(SessionStatus::Failed)
    }

    pub fn session_id(&self) -> SessionId {
        SessionId(self.id.clone())
    }

    pub fn creator_ref(&self) -> UserRef {
        UserRef {
            id: UserId(self.created_by.clone()),
            name: self.creator_name.clone().unwrap_or_default(),
            avatar_url: self.creator_avatar.clone(),
        }
    }

    /// Whose Claude subscription it runs on, while their connection exists.
    pub fn claude_ref(&self) -> Option<UserRef> {
        Some(UserRef {
            id: UserId(self.claude_user_id.clone()?),
            name: self.claude_user_name.clone().unwrap_or_default(),
            avatar_url: self.claude_user_avatar.clone(),
        })
    }

    pub fn to_session(&self, role: Option<SessionRole>) -> Session {
        let mut s =
            Session {
                id: self.session_id(),
                project_id: ProjectId(self.project_id.clone()),
                project_slug: self.project_slug.clone(),
                workspace: self.workspace.to_ref(),
                number: self.number.max(0) as u32,
                title: self.title.clone(),
                description: self.description.clone(),
                status: self.status(),
                status_reason: self.status_reason.clone(),
                resume_at: self.resume_at,
                created_by: self.creator_ref(),
                created_at: self.created_at,
                updated_at: self.updated_at,
                started_at: self.started_at,
                ended_at: self.ended_at,
                last_activity_at: self.last_activity_at,
                messaged_at: self.messaged_at,
                requested_at: self.requested_at,
                branch: self.branch.clone(),
                base_branch: self.base_branch.clone(),
                pull_request: match (self.pr_number, &self.pr_url) {
                    (Some(number), Some(url)) => Some(PullRequestRef {
                        number: number.max(0) as u64,
                        url: url.clone(),
                        title: self.pr_title.clone(),
                        state: self.pr_state.clone(),
                        ..Default::default()
                    }),
                    _ => None,
                },
                pull_requests: self
                    .pull_requests
                    .as_deref()
                    .and_then(|j| serde_json::from_str::<Vec<PullRequestRef>>(j).ok())
                    .unwrap_or_default(),
                runner: match (&self.runner_id, &self.runner_name) {
                    (Some(id), Some(name)) => Some(RunnerRef {
                        id: RunnerId(id.clone()),
                        name: name.clone(),
                    }),
                    _ => None,
                },
                model: self.model(),
                effort: self.effort(),
                github_access: Some(self.github_access()),
                github_issues: self.github_issues.then_some(true),
                remote_control: self
                    .remote_control
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<RemoteControlState>(s).ok()),
                stats: serde_json::from_str::<SessionStats>(&self.stats).unwrap_or_default(),
                role,
                archived: self.archived,
                following: Some(self.following),
                review: self.review(),
                schedule: self.schedule(),
                ticket: self.ticket.as_deref().and_then(|j| {
                    serde_json::from_str::<fctl_proto::session::SessionTicket>(j).ok()
                }),
                slack: self
                    .slack
                    .as_deref()
                    .and_then(|j| serde_json::from_str::<fctl_proto::slack::SessionSlack>(j).ok()),
                question: self.question.as_deref().and_then(|j| {
                    serde_json::from_str::<fctl_proto::session::SessionQuestion>(j).ok()
                }),
                autopilot: self.autopilot(),
                claude: self.claude_ref(),
                claude_connection: self.my_credential_id.clone().map(fctl_proto::CredentialId),
                service_account: self.service_account_id.as_ref().map(|id| {
                    fctl_proto::session::SessionServiceAccount {
                        id: fctl_proto::ServiceAccountId(id.clone()),
                        name: self.service_account_name.clone(),
                    }
                }),
                // Only GET /api/v1/sessions/{id} says it.
                snapshot: None,
            };
        fctl_domain::pulls::backfill(&mut s);
        s
    }
}

/// SELECT for sessions with their workspace, the caller's workspace,
/// project and share roles, and whether they follow it. Bind: `?1` =
/// caller user id. A share someone gave themselves (as an owner, before
/// they were demoted) counts for nothing.
pub const SESSION_SELECT: &str = concat!(
    "SELECT s.id, s.project_id, p.slug AS project_slug, s.number, s.title, s.description, s.prompt, s.prompt_attachments, \
    s.status, s.status_reason, s.resume_at, s.created_by, cu.name AS creator_name, cu.avatar_url AS creator_avatar, \
    s.credential_id, CASE WHEN cc.user_id = ?1 THEN s.credential_id END AS my_credential_id, cc.user_id AS claude_user_id, ccu.name AS claude_user_name, ccu.avatar_url AS claude_user_avatar, \
    s.runner_id, r.name AS runner_name, s.branch, s.base_branch, s.model, s.effort, \
    s.claude_effort, s.claude_session_id, s.pr_number, s.pr_url, s.pr_title, s.pr_state, s.pull_requests, s.remote_control, s.stats, s.archived, \
    s.github_access, json_extract(p.settings, '$.github_access') AS project_github_access, json_extract(p.settings, '$.model') AS project_model, json_extract(p.settings, '$.effort') AS project_effort, s.github_issues, \
    s.created_at, s.updated_at, s.started_at, s.ended_at, s.last_activity_at, s.messaged_at, s.requested_at, \
    m.role AS member_role, sh.role AS share_role, f.user_id IS NOT NULL AS following, \
    rv.repo AS review_repo, rv.number AS review_number, rv.url AS review_pr_url, rv.title AS review_title, \
    rv.head_sha AS review_sha, s.schedule_id, sc.name AS schedule_name, s.ticket, s.slack, s.question, \
    s.service_account_id, (SELECT x.name FROM service_accounts x WHERE x.id = s.service_account_id) AS service_account_name, \
    s.autopilot_id, s.autopilot_role, (SELECT ap.slug FROM projects ap WHERE ap.id = s.autopilot_id) AS autopilot_slug, \
    CASE WHEN s.autopilot_role = 'pilot' THEN (SELECT a.scope FROM autopilots a WHERE a.project_id = s.autopilot_id) END AS autopilot_scope, \
    w.id AS workspace_id, w.slug AS workspace_slug, w.name AS workspace_name, w.color AS workspace_color, \
    w.avatar_updated_at AS workspace_avatar_at, w.base_role AS workspace_base_role, \
    w.require_two_factor AS workspace_two_factor, ",
    crate::workspace_sign_in!(),
    " AS workspace_sign_in, wm.role AS workspace_role \
    FROM sessions s \
    JOIN projects p ON p.id = s.project_id \
    LEFT JOIN reviews rv ON rv.session_id = s.id \
    LEFT JOIN schedules sc ON sc.id = s.schedule_id \
    LEFT JOIN workspaces w ON w.id = p.workspace_id \
    LEFT JOIN workspace_members wm ON wm.workspace_id = p.workspace_id AND wm.user_id = ?1 \
    LEFT JOIN users cu ON cu.id = s.created_by \
    LEFT JOIN claude_credentials cc ON cc.id = s.credential_id \
    LEFT JOIN users ccu ON ccu.id = cc.user_id \
    LEFT JOIN runners r ON r.id = s.runner_id \
    LEFT JOIN project_members m ON m.project_id = s.project_id AND m.user_id = ?1 \
    LEFT JOIN session_shares sh ON sh.session_id = s.id AND sh.user_id = ?1 \
      AND (sh.created_by IS NULL OR sh.created_by != sh.user_id) \
    LEFT JOIN session_followers f ON f.session_id = s.id AND f.user_id = ?1"
);

#[derive(Clone, Debug, Deserialize)]
pub struct RunnerRow {
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "int_bool")]
    pub enabled: bool,
    pub info: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub last_seen_at: Option<i64>,
    pub created_by: Option<String>,
    pub creator_name: Option<String>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    #[serde(deserialize_with = "int", default)]
    pub active_sessions: i64,
    /// The workspaces it serves (JSON, from [`RUNNER_SELECT`]).
    #[serde(default)]
    pub workspaces: Option<String>,
    /// The workspace it enrolled in, and the only one it serves (and its
    /// parts, from [`RUNNER_SELECT`]): it belongs to that workspace, or,
    /// with `created_by`, to the member who made the token for their own
    /// sessions.
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub owner_slug: Option<String>,
    #[serde(default)]
    pub owner_name: Option<String>,
    #[serde(default)]
    pub owner_color: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub owner_avatar_at: Option<i64>,
    /// The enrollment token it used, and that token's name.
    #[serde(default)]
    pub enrollment_id: Option<String>,
    #[serde(default)]
    pub enrollment_name: Option<String>,
    /// That token's labels (JSON), which the runner carries: it is in the
    /// token's pool.
    #[serde(default)]
    pub enrollment_labels: Option<String>,
    #[serde(default)]
    pub enrolled_ip: Option<String>,
    #[serde(default)]
    pub enrolled_location: Option<String>,
    /// What its host said of the machine as it enrolled (JSON).
    #[serde(default)]
    pub facts: Option<String>,
    #[serde(deserialize_with = "opt_int", default)]
    pub pending_until: Option<i64>,
    #[serde(deserialize_with = "opt_int", default)]
    pub remove_offline_after_minutes: Option<i64>,
    /// It has microVM settings (`runners.microvm_settings`).
    #[serde(deserialize_with = "int_bool", default)]
    pub microvms_configured: bool,
}

/// Who looks at runners: what of a runner they see.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunnerView<'a> {
    pub user_id: Option<&'a str>,
    /// The workspaces they are a member of; `None` for instance admins, who
    /// see every workspace a runner serves.
    pub workspaces: Option<&'a [String]>,
    /// Of those, the ones they are an admin of: they see the workspace's
    /// own runners that wait there for approval, and how each of those
    /// enrolled. `None` with `workspaces` (instance admins).
    pub admin_of: Option<&'a [String]>,
}

#[derive(Deserialize)]
struct RunnerWorkspace {
    id: String,
    slug: String,
    name: String,
    color: Option<String>,
    #[serde(default)]
    avatar_at: Option<f64>,
    /// It runs only its owner's sessions there.
    #[serde(deserialize_with = "int_bool", default)]
    personal: bool,
}

impl RunnerRow {
    /// The ids of the workspaces it serves.
    pub fn workspace_ids(&self) -> Vec<String> {
        self.workspace_list().into_iter().map(|w| w.id).collect()
    }

    /// The workspace it enrolled in.
    pub fn owner_workspace(&self) -> Option<WorkspaceRef> {
        let id = self.workspace_id.as_deref()?;
        Some(workspace_ref(
            id,
            self.owner_slug.as_deref().unwrap_or_default(),
            self.owner_name.as_deref().unwrap_or_default(),
            self.owner_color.as_deref(),
            self.owner_avatar_at,
        ))
    }

    /// Whether `view` decides whether it runs sessions, for a runner that
    /// enrolled: an admin of the workspace it belongs to, or its owner when
    /// it is theirs (it enrolled with a token they made for their own
    /// sessions). Instance admins see everything of it.
    fn approver_sees(&self, view: &RunnerView) -> bool {
        match (view.workspaces, &self.workspace_id, &self.created_by) {
            (None, _, _) => true,
            (Some(_), Some(_), Some(owner)) => view.user_id == Some(owner.as_str()),
            (Some(_), Some(w), None) => view.admin_of.is_some_and(|a| a.contains(w)),
            (Some(_), None, _) => false,
        }
    }

    /// Whether `view` manages it as a machine: its owner, the admins of the
    /// workspace it belongs to, instance admins.
    fn manager_sees(&self, view: &RunnerView) -> bool {
        match (view.workspaces, &self.workspace_id, &self.created_by) {
            (None, _, _) => true,
            (Some(_), _, Some(owner)) => view.user_id == Some(owner.as_str()),
            (Some(_), Some(w), None) => view.admin_of.is_some_and(|a| a.contains(w)),
            (Some(_), None, None) => false,
        }
    }

    /// What its host said of the machine as it enrolled.
    fn facts(&self) -> fctl_proto::api::RunnerFacts {
        self.facts
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default()
    }

    fn workspace_list(&self) -> Vec<RunnerWorkspace> {
        self.workspaces
            .as_deref()
            .and_then(|j| serde_json::from_str::<Vec<RunnerWorkspace>>(j).ok())
            .unwrap_or_default()
    }

    /// Whether `view` may see it: it serves one of their workspaces, they
    /// registered it, or they are an instance admin. One that waits for
    /// approval only those who approve it see.
    pub fn visible_to(&self, view: &RunnerView) -> bool {
        match view.workspaces {
            None => true,
            Some(_) if self.pending_until.is_some() => self.approver_sees(view),
            Some(mine) => {
                view.user_id.is_some() && self.created_by.as_deref() == view.user_id
                    || self.workspace_ids().iter().any(|w| mine.contains(w))
            }
        }
    }

    pub fn hello(&self) -> Option<HostHello> {
        self.info
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
    }

    pub fn to_runner(&self, live: &LiveRunners, view: &RunnerView) -> Runner {
        let hello = self.hello();
        let seen: Vec<RunnerWorkspace> = self
            .workspace_list()
            .into_iter()
            .filter(|w| view.workspaces.is_none_or(|mine| mine.contains(&w.id)))
            .collect();
        let personal = seen
            .iter()
            .filter(|w| w.personal)
            .map(|w| WorkspaceId(w.id.clone()))
            .collect();
        let workspaces = seen
            .into_iter()
            .map(|w| {
                workspace_ref(
                    &w.id,
                    &w.slug,
                    &w.name,
                    w.color.as_deref(),
                    w.avatar_at.map(|t| t as i64),
                )
            })
            .collect();
        let online = live.online.contains(&self.id);
        let free = live.free.get(&self.id).copied().unwrap_or_default();
        let yours = view.user_id.is_some() && self.created_by.as_deref() == view.user_id;
        // Until its host says hello, what it said as it enrolled.
        let facts = self.facts();
        Runner {
            id: RunnerId(self.id.clone()),
            name: self.name.clone(),
            status: if !self.enabled {
                RunnerStatus::Disabled
            } else if online {
                RunnerStatus::Online
            } else {
                RunnerStatus::Offline
            },
            version: hello.as_ref().map(|h| h.version.clone()).or(facts.version),
            hostname: hello
                .as_ref()
                .map(|h| h.hostname.clone())
                .or(facts.hostname),
            os: hello.as_ref().map(|h| h.os.clone()).or(facts.os),
            arch: hello.as_ref().map(|h| h.arch.clone()).or(facts.arch),
            driver: hello.as_ref().map(|h| h.driver.clone()).or(facts.driver),
            drivers: hello
                .as_ref()
                .map(|h| h.drivers.clone())
                .unwrap_or_default(),
            capacity: hello
                .as_ref()
                .map(|h| h.capacity)
                .or(facts.capacity)
                .unwrap_or(0),
            active_sessions: self.active_sessions.max(0) as u32,
            cpus: hello.as_ref().map(|h| h.cpus).or(facts.cpus),
            memory_mb: hello.as_ref().map(|h| h.memory_mb).or(facts.memory_mb),
            memory_available_mb: free.memory_mb,
            disk_available_mb: free.disk_mb,
            min_free_disk_mb: hello.as_ref().and_then(|h| h.min_free_disk_mb),
            disk_room: fctl_domain::disk::room(
                free.disk_mb,
                hello.as_ref().and_then(|h| h.min_free_disk_mb),
            ),
            sandbox: hello.as_ref().and_then(|h| h.sandbox),
            image: hello.as_ref().and_then(|h| h.image.clone()),
            allowed_images: hello.as_ref().and_then(|h| h.allowed_images.clone()),
            allowed_builds: hello.as_ref().and_then(|h| h.allowed_builds.clone()),
            labels: fctl_domain::pools::all_labels(
                &pool_labels(self.enrollment_labels.as_deref()),
                &hello.as_ref().map(|h| h.labels.clone()).unwrap_or_default(),
            ),
            pool: self
                .enrollment_id
                .clone()
                .zip(self.enrollment_name.clone())
                .map(|(id, name)| fctl_proto::api::RunnerPool {
                    id: fctl_proto::EnrollmentTokenId(id),
                    name,
                }),
            last_seen_at: self.last_seen_at,
            drain: live.drains.get(&self.id).cloned(),
            created_at: self.created_at,
            created_by: match (&self.created_by, &self.creator_name) {
                (Some(id), Some(name)) => Some(UserRef {
                    id: UserId(id.clone()),
                    name: name.clone(),
                    avatar_url: None,
                }),
                _ => None,
            },
            workspaces,
            yours,
            personal,
            // Whether its host keeps its owner's Claude token is theirs to see.
            claude_token: hello
                .as_ref()
                .and_then(|h| h.claude_token)
                .filter(|_| yours),
            snapshot_store: hello.as_ref().and_then(|h| h.snapshot_store.clone()),
            auto_update: hello.as_ref().and_then(|h| h.auto_update),
            waits_for_driver: hello.as_ref().map(|h| {
                h.features
                    .iter()
                    .any(|f| f == fctl_proto::runner::FEATURE_DRIVERS)
            }),
            workspace: self.owner_workspace(),
            // Where it enrolled from is for those who decide whether it
            // runs sessions.
            enrollment: (self.workspace_id.is_some() && self.approver_sees(view)).then(|| {
                fctl_proto::api::RunnerEnrollment {
                    token_id: self
                        .enrollment_id
                        .clone()
                        .map(fctl_proto::EnrollmentTokenId),
                    token_name: self.enrollment_name.clone(),
                    address: self.enrolled_ip.clone(),
                    location: self.enrolled_location.clone(),
                }
            }),
            pending_until: self.pending_until,
            remove_offline_after_minutes: self
                .remove_offline_after_minutes
                .and_then(|h| u32::try_from(h).ok()),
            microvms: hello
                .as_ref()
                .and_then(|h| h.microvms.as_ref())
                .map(|m| m.summary()),
            // Whether it has settings is for those who set them.
            microvms_configured: hello
                .as_ref()
                .filter(|h| h.driver == fctl_proto::microvm::DRIVER)
                .and_then(|_| self.manager_sees(view).then_some(self.microvms_configured)),
        }
    }
}

/// A pool's labels as D1 keeps them (`enrollment_tokens.labels`, JSON):
/// none when it has none, or they don't read.
pub fn pool_labels(json: Option<&str>) -> Vec<String> {
    json.and_then(|j| serde_json::from_str(j).ok())
        .unwrap_or_default()
}

/// Whether runner `r` serves the workspace of `runner_workspaces` row `rw`:
/// while its owner is an active member there (a runner whose owner's
/// account is gone serves where it was put before workspaces had owners).
/// A runner that enrolled in a workspace serves that one alone, everyone's
/// sessions or its owner's, and only once approved: one that waits for
/// approval has no `runner_workspaces` row anyway.
#[macro_export]
macro_rules! serves {
    () => {
        "((r.created_by IS NULL OR EXISTS (SELECT 1 FROM workspace_members sm JOIN users su ON su.id = sm.user_id \
         WHERE sm.workspace_id = rw.workspace_id AND sm.user_id = r.created_by AND su.status = 'active')) \
         AND (r.workspace_id IS NULL OR r.workspace_id = rw.workspace_id) AND r.pending_until IS NULL)"
    };
}

pub const RUNNER_SELECT: &str = concat!(
    "SELECT r.id, r.name, r.enabled, r.info, r.last_seen_at, r.created_by, \
    u.name AS creator_name, r.created_at, \
    (SELECT COUNT(*) FROM sessions s WHERE s.runner_id = r.id AND s.status IN ('provisioning','preparing','running','idle','paused','stopping')) AS active_sessions, \
    (SELECT json_group_array(json_object('id', w.id, 'slug', w.slug, 'name', w.name, 'color', w.color, \
      'avatar_at', w.avatar_updated_at, 'personal', rw.personal)) FROM runner_workspaces rw JOIN workspaces w ON w.id = rw.workspace_id \
      WHERE rw.runner_id = r.id AND ",
    serves!(),
    ") AS workspaces, \
    r.workspace_id, ow.slug AS owner_slug, ow.name AS owner_name, ow.color AS owner_color, \
    ow.avatar_updated_at AS owner_avatar_at, r.enrollment_id, et.name AS enrollment_name, \
    et.labels AS enrollment_labels, \
    r.enrolled_ip, r.enrolled_location, r.facts, r.pending_until, r.remove_offline_after_minutes, \
    r.microvm_settings IS NOT NULL AS microvms_configured \
    FROM runners r LEFT JOIN users u ON u.id = r.created_by \
    LEFT JOIN workspaces ow ON ow.id = r.workspace_id \
    LEFT JOIN enrollment_tokens et ON et.id = r.enrollment_id"
);

#[derive(Clone, Debug, Deserialize)]
pub struct CredentialRow {
    pub id: String,
    pub user_id: String,
    pub kind: String,
    pub label: Option<String>,
    pub secret_enc: String,
    pub scopes: String,
    pub account_email: Option<String>,
    pub subscription_type: Option<String>,
    #[serde(default)]
    pub rate_limit_tier: Option<String>,
    pub account: Option<String>,
    pub status: String,
    #[serde(deserialize_with = "opt_int", default)]
    pub expires_at: Option<i64>,
    #[serde(deserialize_with = "int")]
    pub created_at: i64,
    #[serde(deserialize_with = "opt_int", default)]
    pub last_used_at: Option<i64>,
    /// Its plan usage, from [`USAGE_JSON`] when the query selects it.
    #[serde(default)]
    pub usage: Option<String>,
    /// Its owner keeps its token on their runners: `secret_enc` is empty,
    /// and its sessions run only on those of their runners that keep one.
    #[serde(deserialize_with = "int_bool", default)]
    pub on_runners: bool,
    /// An admin token set it.
    #[serde(deserialize_with = "int_bool", default)]
    pub provisioned: bool,
    /// When Claude last answered it.
    #[serde(deserialize_with = "opt_int", default)]
    pub answered_at: Option<i64>,
    /// When `claude setup-token` made its long-lived token, as its person
    /// said: `expires_at` is a year on. None: an estimate.
    #[serde(deserialize_with = "opt_int", default)]
    pub made_at: Option<i64>,
    /// When fctl last warned its person that it runs out.
    #[serde(deserialize_with = "opt_int", default)]
    pub warned_at: Option<i64>,
    /// When fctl marked it ended.
    #[serde(deserialize_with = "opt_int", default)]
    pub ended_at: Option<i64>,
}

/// A credential's plan usage as one JSON array of its `claude_usage` rows,
/// for queries that name the credential `c`:
/// `SELECT c.*, {USAGE_JSON} AS usage FROM claude_credentials c …`.
pub const USAGE_JSON: &str = "(SELECT json_group_array(json_object('window', u.window, \
    'utilization', u.utilization, 'resets_at', u.resets_at, 'status', u.status, \
    'observed_at', u.observed_at)) FROM claude_usage u WHERE u.credential_id = c.id)";

/// Plan usage selected with [`USAGE_JSON`], in display order.
pub fn plan_usage(json: Option<&str>) -> Vec<PlanLimit> {
    json.map(fctl_domain::usage::from_json).unwrap_or_default()
}

impl CredentialRow {
    pub fn kind(&self) -> ClaudeCredentialKind {
        ClaudeCredentialKind::parse(&self.kind).unwrap_or(ClaudeCredentialKind::SetupToken)
    }

    pub fn scopes(&self) -> Vec<String> {
        self.scopes.split_whitespace().map(str::to_owned).collect()
    }

    pub fn account(&self) -> Option<ClaudeAccount> {
        self.account
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
    }

    /// Remote Control needs a full-scope login (with `user:profile`).
    pub fn supports_remote_control(&self) -> bool {
        self.kind() == ClaudeCredentialKind::Oauth
            && self.scopes().iter().any(|s| s == "user:profile")
    }

    /// The AAD binding a credential's ciphertext to its record.
    pub fn aad(id: &str, user_id: &str) -> String {
        format!("claude:{id}:{user_id}")
    }

    pub fn to_info(&self, default_id: Option<&str>) -> ClaudeCredentialInfo {
        ClaudeCredentialInfo {
            id: CredentialId(self.id.clone()),
            kind: self.kind(),
            label: self.label.clone(),
            account_email: self.account_email.clone(),
            subscription_type: self.subscription_type.clone(),
            rate_limit_tier: self.rate_limit_tier.clone(),
            remote_control: self.supports_remote_control(),
            status: if self.status == "active" {
                CredentialStatus::Active
            } else {
                CredentialStatus::Invalid
            },
            is_default: default_id == Some(self.id.as_str()),
            created_at: self.created_at,
            last_used_at: self.last_used_at,
            expires_at: self.expires_at,
            usage: plan_usage(self.usage.as_deref()),
            on_runners: self.on_runners,
            answered_at: self.answered_at,
            expiry_estimated: self.long_lived() && self.made_at.is_none(),
            ended_at: self.ended_at.filter(|_| self.status != "active"),
            provisioned: self.provisioned,
        }
    }

    /// A long-lived token fctl keeps, which runs out a year after it was
    /// made: not a login, which Claude renews, nor one kept on runners.
    pub fn long_lived(&self) -> bool {
        self.kind() == ClaudeCredentialKind::SetupToken && !self.on_runners
    }

    /// When its long-lived token runs out, and whether that is an estimate.
    pub fn runs_out(&self) -> Option<(i64, bool)> {
        if !self.long_lived() {
            return None;
        }
        Some(match self.expires_at {
            Some(at) => (at, self.made_at.is_none()),
            None => fctl_domain::claude_oversight::runs_out(self.made_at, self.created_at),
        })
    }

    /// Its plan, where known: `ultra` when its limits show it, else what
    /// its login said.
    pub fn plan(&self) -> Option<String> {
        let usage = plan_usage(self.usage.as_deref());
        if fctl_domain::usage::is_ultra(
            self.subscription_type.as_deref(),
            self.rate_limit_tier.as_deref(),
            &usage,
        ) {
            return Some("ultra".into());
        }
        self.subscription_type.clone()
    }

    /// What a workspace's admins may know of it
    /// (`fctl_domain::claude_oversight::member`).
    pub fn to_connection(&self) -> fctl_domain::claude_oversight::Connection {
        fctl_domain::claude_oversight::Connection {
            id: self.id.clone(),
            kind: if self.on_runners {
                fctl_proto::api::ClaudeConnectionKind::OnRunners
            } else if self.kind() == ClaudeCredentialKind::Oauth {
                fctl_proto::api::ClaudeConnectionKind::Login
            } else {
                fctl_proto::api::ClaudeConnectionKind::Token
            },
            active: self.status == "active",
            provisioned: self.provisioned,
            created_at: self.created_at,
            answered_at: self.answered_at,
            used_at: self.last_used_at,
            runs_out: self.runs_out(),
            ended_at: self.ended_at,
            plan: self.plan(),
        }
    }
}

/// The secret part of a stored Claude credential.
#[derive(Clone, Debug, serde::Serialize, Deserialize)]
pub struct CredentialSecret {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use crate::db::{os, q};
    use crate::error::AppResult;
    use crate::error::internal;
    use crate::testing;
    use wasm_bindgen_test::wasm_bindgen_test;

    /// A session of a project whose agents work on Sonnet at high effort,
    /// as `SessionObject` and the API see it.
    async fn shown(
        model: Option<&str>,
        effort: Option<&str>,
        claude_effort: Option<&str>,
        started_at: Option<i64>,
    ) -> AppResult<(Option<String>, Option<String>)> {
        let db = testing::database();
        for sql in [
            "INSERT INTO users (id, email, name, created_at, updated_at) VALUES ('usr_ada', 'ada@example.com', 'Ada', 0, 0)",
            "INSERT INTO workspaces (id, slug, name, created_at, updated_at) VALUES ('wsp_acme', 'acme', 'Acme', 0, 0)",
            "INSERT INTO projects (id, slug, name, repo_owner, repo_name, created_by, created_at, updated_at, workspace_id, settings) \
             VALUES ('prj_web', 'web', 'Web', 'acme', 'web', 'usr_ada', 0, 0, 'wsp_acme', '{\"model\":\"sonnet\",\"effort\":\"high\"}')",
        ] {
            q(&db, sql, &[])?.run().await?;
        }
        q(
            &db,
            "INSERT INTO sessions (id, project_id, number, title, prompt, status, created_by, claude_session_id, \
             model, effort, claude_effort, started_at, created_at, updated_at) \
             VALUES ('ses_1', 'prj_web', 1, 'Fix it', 'Fix it', 'queued', 'usr_ada', 'c', ?, ?, ?, ?, 0, 0)",
            &[os(model), os(effort), os(claude_effort), crate::db::on(started_at)],
        )?
        .run()
        .await?;
        let row = crate::spec::session_row(&db, "ses_1")
            .await?
            .ok_or_else(|| internal("no session"))?;
        let session = row.to_session(None);
        Ok((session.model, session.effort))
    }

    #[wasm_bindgen_test]
    async fn a_queued_session_shows_its_projects_model_and_effort() -> AppResult<()> {
        let got = shown(None, None, None, None).await?;
        assert_eq!(got, (Some("sonnet".into()), Some("high".into())));
        Ok(())
    }

    #[wasm_bindgen_test]
    async fn a_queued_session_shows_what_it_asked_for() -> AppResult<()> {
        let got = shown(Some("opus"), Some("low"), None, None).await?;
        assert_eq!(got, (Some("opus".into()), Some("low".into())));
        // Its owner switched the effort level before it started.
        let got = shown(Some("opus"), Some("low"), Some("max"), None).await?;
        assert_eq!(got, (Some("opus".into()), Some("max".into())));
        Ok(())
    }

    #[wasm_bindgen_test]
    async fn a_started_session_shows_what_claude_said() -> AppResult<()> {
        // Its model takes no effort level.
        let got = shown(Some("claude-haiku-5-5"), None, None, Some(1)).await?;
        assert_eq!(got, (Some("claude-haiku-5-5".into()), None));
        Ok(())
    }
}
