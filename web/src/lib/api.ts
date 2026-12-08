// The REST client. Types come from the Rust protocol (src/gen, `cargo xtask gen`).
import type * as G from "@/gen";
import { goTo } from "./history";

export class ApiFailure extends Error {
  readonly status: number;
  readonly code: G.ErrorCode | "network";
  readonly field?: string;
  readonly retryAfter?: number;
  /** The server didn't answer within the request's time limit. */
  readonly timedOut: boolean;
  constructor(status: number, body: Partial<G.ApiError>, timedOut = false) {
    super(body.message ?? "Something went wrong");
    this.status = status;
    this.code = (body.code as G.ErrorCode) ?? "internal";
    this.field = body.field;
    this.retryAfter = body.retry_after;
    this.timedOut = timedOut;
  }
}

/**
 * Asks the person to confirm it's them, with a passkey or a code, when a
 * sensitive action needs it first (`verification_required`): whether they
 * did. The app's dialog registers itself (components/two-factor/verify.tsx).
 */
export type Confirmer = () => Promise<boolean>;
let confirmer: Confirmer | undefined;

/** Registers what asks the person to confirm it's them; returns what unregisters it. */
export function setConfirmer(c: Confirmer): () => void {
  confirmer = c;
  return () => {
    if (confirmer === c) confirmer = undefined;
  };
}

/**
 * Before something that can't go again by itself, as a download the browser
 * makes: asks the person to confirm it's them when a sensitive action would
 * ask now. Whether it may go on.
 */
export async function confirmFirst(): Promise<boolean> {
  const v = await api.verification();
  if (!v.required || v.verified) return true;
  return (await confirmer?.()) ?? false;
}

/**
 * Follows a link that takes confirming it's you first, where the instance
 * asks for it, as linking a Linear account does: the browser's own
 * navigation can't go again by itself once the server refuses it.
 */
export async function goConfirmed(href: string): Promise<void> {
  if (await confirmFirst()) goTo(href);
}

/**
 * A click on a link to `href` that takes confirming it's you first
 * ([`goConfirmed`]): a plain click confirms, then goes. One that opens a
 * new tab or window (with a modifier key) goes on as the browser does, and
 * the server sends that tab back to confirm where it must.
 */
export function clickConfirmed(
  e: Pick<MouseEvent, "button" | "metaKey" | "ctrlKey" | "shiftKey" | "altKey" | "preventDefault">,
  href: string,
): Promise<void> | undefined {
  if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return undefined;
  e.preventDefault();
  return goConfirmed(href);
}

/**
 * How long the app waits on the server as it starts (ms), and as its error page's Try again asks
 * whether it answers: a request still unanswered then fails, rather than leaving the app blank.
 */
export const START_WITHIN = 8_000;

interface RequestOptions {
  /** Whether a sensitive action may ask the person to confirm it's them, and go again. */
  again?: boolean;
  /** How long it may take (ms): it fails as unanswered after that. No limit by default. */
  within?: number;
}

async function request<T>(
  method: string,
  path: string,
  body?: unknown,
  { again = true, within }: RequestOptions = {},
): Promise<T> {
  const signal = within === undefined ? undefined : AbortSignal.timeout(within);
  let res: Response;
  let text: string;
  try {
    res = await fetch(`/api/v1${path}`, {
      method,
      credentials: "same-origin",
      headers:
        body === undefined
          ? { Accept: "application/json" }
          : { Accept: "application/json", "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal,
    });
    text = res.status === 204 ? "" : await res.text();
  } catch {
    const late = signal?.aborted ?? false;
    throw new ApiFailure(
      0,
      {
        code: "unavailable",
        message: late ? "fctl's server didn't answer in time." : "You appear to be offline.",
      },
      late,
    );
  }
  if (res.status === 204) return undefined as T;
  const data = text ? JSON.parse(text) : undefined;
  if (!res.ok) {
    const failure = new ApiFailure(res.status, data ?? {});
    // The instance now requires two-factor sign-in of this account: the app
    // shows the page that sets it up (router.tsx).
    if (failure.code === "two_factor_setup_required") window.dispatchEvent(new Event(TWO_FACTOR_REQUIRED));
    // A sensitive action goes again once the person confirmed it's them.
    if (failure.code === "verification_required" && again && confirmer && (await confirmer()))
      return request<T>(method, path, body, { again: false, within });
    throw failure;
  }
  return data as T;
}

/** Uploads an avatar: the image as `application/octet-stream`. */
async function putAvatar<T>(path: string, image: Blob): Promise<T> {
  const res = await fetch(`/api/v1${path}`, {
    method: "PUT",
    credentials: "same-origin",
    headers: { Accept: "application/json", "Content-Type": "application/octet-stream" },
    body: image,
  }).catch(() => {
    throw new ApiFailure(0, { code: "unavailable", message: "You appear to be offline." });
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new ApiFailure(res.status, data);
  return data as T;
}

/** Dispatched on `window` when a request was refused until two-factor sign-in is set up. */
export const TWO_FACTOR_REQUIRED = "fctl:two-factor-required";

const enc = encodeURIComponent;

/** Where a file uploads: a project (to start a session) or a session (a message in it). */
export type UploadScope = { project: string } | { session: string };

/**
 * Uploads a file to send with a message (XHR, for progress). The body is
 * `application/octet-stream`; the name and type travel in the query.
 */
function upload(
  scope: UploadScope,
  file: Blob,
  name: string,
  onProgress?: (fraction: number) => void,
): { promise: Promise<G.Attachment>; abort: () => void } {
  const xhr = new XMLHttpRequest();
  const q = new URLSearchParams({ name });
  if (file.type) q.set("type", file.type);
  const base = "project" in scope ? `/projects/${enc(scope.project)}` : `/sessions/${enc(scope.session)}`;
  const promise = new Promise<G.Attachment>((resolve, reject) => {
    xhr.open("POST", `/api/v1${base}/attachments?${q}`);
    xhr.setRequestHeader("Accept", "application/json");
    xhr.setRequestHeader("Content-Type", "application/octet-stream");
    xhr.upload.onprogress = (e) => {
      if (e.lengthComputable && e.total > 0) onProgress?.(e.loaded / e.total);
    };
    xhr.onload = () => {
      let data: unknown;
      try {
        data = xhr.responseText ? JSON.parse(xhr.responseText) : undefined;
      } catch {
        data = undefined;
      }
      if (xhr.status >= 200 && xhr.status < 300) resolve(data as G.Attachment);
      else reject(new ApiFailure(xhr.status, (data as Partial<G.ApiError>) ?? {}));
    };
    xhr.onerror = () =>
      reject(new ApiFailure(0, { code: "unavailable", message: "You appear to be offline." }));
    xhr.onabort = () => reject(new ApiFailure(0, { code: "unavailable", message: "Upload cancelled" }));
    xhr.send(file);
  });
  return { promise, abort: () => xhr.abort() };
}

export const api = {
  /** The instance's name and features: `within` ms at most, if given. */
  instance: (within?: number) => request<G.InstanceInfo>("GET", "/instance", undefined, { within }),
  setup: (b: G.SetupRequest) => request<G.AuthResponse>("POST", "/setup", b),
  invitePreview: (token: string) => request<G.InvitePreview>("GET", `/invites/${enc(token)}`),
  /** Asks for early access, without an account (where `features.early_access`). */
  requestAccess: (b: G.RequestAccessRequest) => request<G.AccessRequested>("POST", "/access-requests", b),
  /** Withdraws it, with the token its answer had. */
  withdrawAccess: (b: G.WithdrawAccessRequest) => request<G.Ok>("POST", "/access-requests/withdraw", b),
  signup: (b: G.SignupRequest) => request<G.AuthResponse>("POST", "/auth/signup", b),
  login: (b: G.LoginRequest) => request<G.AuthResponse>("POST", "/auth/login", b),
  logout: () => request<G.Ok>("POST", "/auth/logout", {}),
  /** Who is signed in: `within` ms at most, if given. */
  me: (within?: number) => request<G.Me>("GET", "/auth/me", undefined, { within }),
  updateMe: (b: G.UpdateMeRequest) => request<G.Me>("PATCH", "/auth/me", b),
  /** Your picture (`avatarImage` makes it): it replaces the one you had. */
  setAvatar: (image: Blob) => putAvatar<G.Me>("/me/avatar", image),
  /** Your initials instead of a picture. */
  removeAvatar: () => request<G.Me>("DELETE", "/me/avatar"),
  changePassword: (b: G.ChangePasswordRequest) => request<G.Ok>("POST", "/auth/password", b),
  forgotPassword: (b: G.ForgotPasswordRequest) => request<G.Ok>("POST", "/auth/password/forgot", b),
  resetPassword: (b: G.ResetPasswordRequest) => request<G.AuthResponse>("POST", "/auth/password/reset", b),
  tokens: () => request<G.TokenList>("GET", "/auth/tokens"),
  createToken: (b: G.CreateTokenRequest) => request<G.CreatedToken>("POST", "/auth/tokens", b),
  deleteToken: (id: string) => request<G.Ok>("DELETE", `/auth/tokens/${enc(id)}`),
  unlinkIdentity: (id: string) => request<G.Me>("DELETE", `/auth/identities/${enc(id)}`),
  /** Whether sensitive actions ask you to confirm it's you, with what, and whether this browser has. */
  verification: () => request<G.Verification>("GET", "/auth/verify"),
  /** Confirms it's you with a code or a passkey: this browser isn't asked again for 15 minutes. */
  verify: (b: G.VerifyRequest) => request<G.Verification>("POST", "/auth/verify", b),
  /** Options to confirm it's you with one of your passkeys. */
  verifyPasskeyOptions: () => request<G.PasskeyRequestOptions>("POST", "/auth/verify/passkey", {}),
  /** The sign-in this browser waits to finish with a second factor. */
  twoFactorChallenge: () => request<G.TwoFactorChallenge>("GET", "/auth/two-factor/challenge"),
  verifyTwoFactor: (b: G.VerifyTwoFactorRequest) =>
    request<G.AuthResponse>("POST", "/auth/two-factor/verify", b),
  cancelTwoFactor: () => request<G.Ok>("POST", "/auth/two-factor/cancel", {}),
  updateTwoFactor: (b: G.UpdateTwoFactorRequest) => request<G.Me>("PATCH", "/me/two-factor", b),
  /** Replacing the app you have takes `code`, from it or a recovery code. */
  startAuthenticator: (b: G.StartAuthenticatorRequest = {}) =>
    request<G.AuthenticatorSetup>("POST", "/me/two-factor/authenticator", b),
  confirmAuthenticator: (b: G.ConfirmAuthenticatorRequest) =>
    request<G.AuthenticatorAdded>("POST", "/me/two-factor/authenticator/confirm", b),
  removeAuthenticator: (b: G.TwoFactorCodeRequest) =>
    request<G.Me>("POST", "/me/two-factor/authenticator/remove", b),
  newRecoveryCodes: (b: G.TwoFactorCodeRequest) =>
    request<G.RecoveryCodes>("POST", "/me/two-factor/recovery-codes", b),
  /** What the browser needs to make a passkey; unless this browser just signed in, it takes what a password sign-in does: a code from the authenticator app where there is one, else the password. */
  passkeyOptions: (b: G.PasskeyOptionsRequest = {}) =>
    request<G.PasskeyCreationOptions>("POST", "/me/passkeys/options", b),
  addPasskey: (b: G.AddPasskeyRequest) => request<G.Me>("POST", "/me/passkeys", b),
  renamePasskey: (id: string, name: string) => request<G.Me>("PATCH", `/me/passkeys/${enc(id)}`, { name }),
  removePasskey: (id: string) => request<G.Me>("DELETE", `/me/passkeys/${enc(id)}`),
  passkeySignInOptions: () => request<G.PasskeyRequestOptions>("POST", "/auth/passkey/options", {}),
  passkeySignIn: (b: G.PasskeySignInRequest) => request<G.AuthResponse>("POST", "/auth/passkey", b),
  /** Options to finish the waiting sign-in with a passkey instead of a code. */
  twoFactorPasskeyOptions: () => request<G.PasskeyRequestOptions>("POST", "/auth/two-factor/passkey", {}),
  accountDeletion: () => request<G.AccountDeletion>("GET", "/me/deletion"),
  deleteAccount: (b: G.DeleteAccountRequest) => request<G.Ok>("POST", "/me/delete", b),
  device: (code: string) => request<G.DeviceInfo>("GET", `/auth/device/${enc(code)}`),
  decideDevice: (code: string, approve: boolean) =>
    request<G.Ok>("POST", `/auth/device/${enc(code)}`, { approve }),

  projects: () => request<G.ProjectList>("GET", "/projects"),
  project: (id: string) => request<G.Project>("GET", `/projects/${enc(id)}`),
  createProject: (b: G.CreateProjectRequest) => request<G.Project>("POST", "/projects", b),
  updateProject: (id: string, b: G.UpdateProjectRequest) =>
    request<G.Project>("PATCH", `/projects/${enc(id)}`, b),
  deleteProject: (id: string) => request<G.Ok>("DELETE", `/projects/${enc(id)}`),
  members: (id: string) => request<G.MemberList>("GET", `/projects/${enc(id)}/members`),
  addMember: (id: string, b: G.AddMemberRequest) =>
    request<G.MemberList>("POST", `/projects/${enc(id)}/members`, b),
  setMemberRole: (id: string, user: string, b: G.SetRoleRequest) =>
    request<G.MemberList>("PATCH", `/projects/${enc(id)}/members/${enc(user)}`, b),
  removeMember: (id: string, user: string) =>
    request<G.MemberList>("DELETE", `/projects/${enc(id)}/members/${enc(user)}`),
  secrets: (id: string) => request<G.SecretList>("GET", `/projects/${enc(id)}/secrets`),
  setSecret: (id: string, name: string, value: string) =>
    request<G.SecretList>("PUT", `/projects/${enc(id)}/secrets/${enc(name)}`, { value }),
  deleteSecret: (id: string, name: string) =>
    request<G.SecretList>("DELETE", `/projects/${enc(id)}/secrets/${enc(name)}`),
  projectRepos: (id: string) => request<G.ProjectRepoList>("GET", `/projects/${enc(id)}/repos`),
  /** How the project's agents prove who they are, and what each of its clouds needs to trust them. */
  projectIdentity: (id: string) => request<G.ProjectIdentity>("GET", `/projects/${enc(id)}/identity`),
  addProjectRepo: (id: string, b: G.AddProjectRepoRequest) =>
    request<G.ProjectRepoList>("POST", `/projects/${enc(id)}/repos`, b),
  /** `name` absent: the owner-wide grant. */
  removeProjectRepo: (id: string, owner: string, name?: string) =>
    request<G.ProjectRepoList>("DELETE", `/projects/${enc(id)}/repos/${enc(owner)}/${enc(name ?? "*")}`),
  /** A project's memory: its current notes, newest first, then the stale ones; with `session`, only its agent's. */
  memories: (project: string, q: { session?: string } = {}) =>
    request<G.MemoryList>(
      "GET",
      `/projects/${enc(project)}/memories${q.session ? `?session=${enc(q.session)}` : ""}`,
    ),
  addMemory: (project: string, b: G.AddMemoryRequest) =>
    request<G.Memory>("POST", `/projects/${enc(project)}/memories`, b),
  updateMemory: (id: string, b: G.UpdateMemoryRequest) =>
    request<G.Memory>("PATCH", `/memories/${enc(id)}`, b),
  deleteMemory: (id: string) => request<G.Ok>("DELETE", `/memories/${enc(id)}`),
  /** A project's retrospectives, newest first, with how many ended each way. */
  retrospectives: (
    project: string,
    q: { outcome?: G.RetrospectiveOutcome; before?: string; limit?: number } = {},
  ) => {
    const p = new URLSearchParams();
    if (q.outcome) p.set("outcome", q.outcome);
    if (q.before) p.set("before", q.before);
    if (q.limit) p.set("limit", String(q.limit));
    return request<G.RetrospectiveList>("GET", `/projects/${enc(project)}/retrospectives?${p}`);
  },
  sessionRetrospectives: (id: string) =>
    request<G.RetrospectiveList>("GET", `/sessions/${enc(id)}/retrospectives`),
  deleteRetrospective: (id: string) => request<G.Ok>("DELETE", `/retrospectives/${enc(id)}`),
  /** A project's review agents: on or off, on whose Claude subscription, how they review, and why none runs. */
  reviewAgents: (project: string) =>
    request<G.ReviewAgents>("GET", `/projects/${enc(project)}/review-agents`),
  updateReviewAgents: (project: string, b: G.UpdateReviewAgentsRequest) =>
    request<G.ReviewAgents>("PATCH", `/projects/${enc(project)}/review-agents`, b),
  /** The apps that opened the newest pull requests in a project's repositories, those that opened most first (its owners). */
  reviewBots: (project: string) =>
    request<G.ReviewBotList>("GET", `/projects/${enc(project)}/review-agents/bots`),
  /** An app as GitHub shows it, by its bot (`renovate[bot]`), through the project's installation (its owners). */
  reviewBot: (project: string, login: string) =>
    request<G.ReviewBot>("GET", `/projects/${enc(project)}/review-agents/bots/${enc(login)}`),
  /** A project's reviews, newest first; with `session`, that session's alone. */
  reviews: (project: string, q: { before?: number; limit?: number; session?: string } = {}) => {
    const p = new URLSearchParams();
    if (q.before) p.set("before", String(q.before));
    if (q.limit) p.set("limit", String(q.limit));
    if (q.session) p.set("session", q.session);
    return request<G.ReviewList>("GET", `/projects/${enc(project)}/reviews?${p}`);
  },
  /** Reviews a pull request's head now: `owner/name#12`, its URL, or its number in the project's repository. */
  startReview: (project: string, b: G.StartReviewRequest) =>
    request<G.Review>("POST", `/projects/${enc(project)}/reviews`, b),
  /** A project's autopilot (experimental); refused with 404 while it has none. */
  autopilot: (project: string) => request<G.Autopilot>("GET", `/projects/${enc(project)}/autopilot`),
  /** Puts the project on autopilot, or changes its autopilot. */
  putAutopilot: (project: string, b: G.PutAutopilotRequest) =>
    request<G.Autopilot>("PUT", `/projects/${enc(project)}/autopilot`, b),
  autopilotOff: (project: string, b: G.AutopilotOffRequest) =>
    request<G.Ok>("POST", `/projects/${enc(project)}/autopilot/off`, b),
  pauseAutopilot: (project: string, b: G.PauseAutopilotRequest = {}) =>
    request<G.Autopilot>("POST", `/projects/${enc(project)}/autopilot/pause`, b),
  resumeAutopilot: (project: string) =>
    request<G.Autopilot>("POST", `/projects/${enc(project)}/autopilot/resume`, {}),
  /** Wakes it now; `fresh`, in a fresh session of its own, once its session's turn ends. */
  wakeAutopilot: (project: string, body: G.WakeAutopilotRequest = {}) =>
    request<G.Autopilot>("POST", `/projects/${enc(project)}/autopilot/wake`, body),
  /** The files it keeps across its sessions, by name, without what they hold. */
  autopilotFiles: (project: string) =>
    request<G.AutopilotFiles>("GET", `/projects/${enc(project)}/autopilot/files`),
  /** One of its files, with what it holds. */
  autopilotFile: (project: string, name: string) =>
    request<G.AutopilotFile>("GET", `/projects/${enc(project)}/autopilot/files/${enc(name)}`),
  /** Its log, newest first, a page at a time. */
  autopilotLog: (project: string, before?: string, limit = 50) => {
    const p = new URLSearchParams({ limit: String(limit) });
    if (before) p.set("before", before);
    return request<G.AutopilotLog>("GET", `/projects/${enc(project)}/autopilot/log?${p}`);
  },
  addAutopilotNote: (project: string, text: string) =>
    request<G.Autopilot>("POST", `/projects/${enc(project)}/autopilot/notes`, { text }),
  removeAutopilotNote: (project: string, note: string) =>
    request<G.Autopilot>("DELETE", `/projects/${enc(project)}/autopilot/notes/${enc(note)}`),
  /** Answers what it asked, or gives the secret it asked for. */
  answerAutopilot: (project: string, ask: string, b: G.AnswerAutopilotAskRequest) =>
    request<G.Autopilot>("POST", `/projects/${enc(project)}/autopilot/asks/${enc(ask)}/answer`, b),
  declineAutopilot: (project: string, ask: string, b: G.DeclineAutopilotAskRequest = {}) =>
    request<G.Autopilot>("POST", `/projects/${enc(project)}/autopilot/asks/${enc(ask)}/decline`, b),
  /** What autopilots ask that you may answer, across your workspaces. */
  autopilotAsks: () => request<G.AutopilotAsksList>("GET", "/autopilots/asks"),
  /** A workspace's service accounts: each with your answer, and all of it for its admins. */
  serviceAccounts: (workspace: string) =>
    request<G.ServiceAccountList>("GET", `/workspaces/${enc(workspace)}/service-accounts`),
  /** Makes a service account (its admins): the answer has its secret, once. */
  createServiceAccount: (workspace: string, b: G.CreateServiceAccountRequest) =>
    request<G.CreatedServiceAccount>("POST", `/workspaces/${enc(workspace)}/service-accounts`, b),
  serviceAccount: (id: string) => request<G.ServiceAccount>("GET", `/service-accounts/${enc(id)}`),
  updateServiceAccount: (id: string, b: G.UpdateServiceAccountRequest) =>
    request<G.ServiceAccount>("PATCH", `/service-accounts/${enc(id)}`, b),
  deleteServiceAccount: (id: string) => request<G.Ok>("DELETE", `/service-accounts/${enc(id)}`),
  /** A new secret in place of its old one, which stops working at once: the caller keeps it. */
  newServiceAccountSecret: (id: string) =>
    request<G.CreatedServiceAccount>("POST", `/service-accounts/${enc(id)}/secret`, {}),
  /** Whether it may start sessions for you. */
  answerServiceAccount: (id: string, allow: boolean) =>
    request<G.ServiceAccount>("PUT", `/service-accounts/${enc(id)}/answer`, {
      allow,
    } satisfies G.AnswerServiceAccountRequest),
  /** Its workspace's people, with their answers and whether it may act for each (its admins). */
  serviceAccountPeople: (id: string) =>
    request<G.ServiceAccountPeople>("GET", `/service-accounts/${enc(id)}/people`),
  /** The sessions a service account started, newest first. */
  serviceAccountSessions: (id: string, limit = 8) =>
    request<G.SessionList>("GET", `/sessions?service_account=${enc(id)}&limit=${limit}&hidden=1&archived=1`),
  /** Every event webhooks get, in their groups. */
  webhookEvents: () => request<G.WebhookEvents>("GET", "/webhook-events"),
  /** A workspace's webhooks and its projects' (its admins). */
  workspaceWebhooks: (workspace: string) =>
    request<G.WebhookList>("GET", `/workspaces/${enc(workspace)}/webhooks`),
  /** A project's own webhooks, and the workspace's that send its events. */
  projectWebhooks: (project: string) => request<G.WebhookList>("GET", `/projects/${enc(project)}/webhooks`),
  /** Adds one of a workspace's webhooks: the answer has its secret, once. */
  createWorkspaceWebhook: (workspace: string, b: G.CreateWebhookRequest) =>
    request<G.CreatedWebhook>("POST", `/workspaces/${enc(workspace)}/webhooks`, b),
  /** Adds one of a project's own webhooks: the answer has its secret, once. */
  createProjectWebhook: (project: string, b: G.CreateWebhookRequest) =>
    request<G.CreatedWebhook>("POST", `/projects/${enc(project)}/webhooks`, b),
  webhook: (id: string) => request<G.Webhook>("GET", `/webhooks/${enc(id)}`),
  updateWebhook: (id: string, b: G.UpdateWebhookRequest) =>
    request<G.Webhook>("PATCH", `/webhooks/${enc(id)}`, b),
  /** Deletes a webhook, and what went out to it. */
  deleteWebhook: (id: string) => request<G.Ok>("DELETE", `/webhooks/${enc(id)}`),
  /** Its signing secret, which takes confirming it's you where the instance asks. */
  webhookSecret: (id: string) => request<G.WebhookSecret>("GET", `/webhooks/${enc(id)}/secret`),
  /** A new secret: the one before signs too for a day. */
  rotateWebhookSecret: (id: string) => request<G.WebhookSecret>("POST", `/webhooks/${enc(id)}/secret`, {}),
  /** Posts a sample of an event now, and answers how it went. */
  testWebhook: (id: string, b: G.TestWebhookRequest) =>
    request<G.WebhookDelivery>("POST", `/webhooks/${enc(id)}/test`, b),
  /** A webhook's deliveries, newest first: in one state, of one event, before a cursor. */
  webhookDeliveries: (
    id: string,
    q: { state?: G.WebhookDeliveryState; event?: string; before?: string; limit?: number } = {},
  ) => {
    const p = new URLSearchParams();
    if (q.state) p.set("state", q.state);
    if (q.event) p.set("event", q.event);
    if (q.before) p.set("before", q.before);
    p.set("limit", String(q.limit ?? 30));
    return request<G.WebhookDeliveryList>("GET", `/webhooks/${enc(id)}/deliveries?${p}`);
  },
  /** One delivery: the request as fctl posted it, its attempts and the start of the last answer. */
  webhookDelivery: (id: string, delivery: string) =>
    request<G.WebhookDelivery>("GET", `/webhooks/${enc(id)}/deliveries/${enc(delivery)}`),
  /** Posts a delivery again now, and answers how it went. */
  resendWebhookDelivery: (id: string, delivery: string) =>
    request<G.WebhookDelivery>("POST", `/webhooks/${enc(id)}/deliveries/${enc(delivery)}/resend`, {}),
  /** The deliveries that failed since a time wait for an attempt again. */
  resendFailedWebhookDeliveries: (id: string, b: G.ResendFailedRequest = {}) =>
    request<G.ResentFailed>("POST", `/webhooks/${enc(id)}/deliveries/resend-failed`, b),
  /** A project's schedules, in the order they were made, each with its latest run. */
  schedules: (project: string) => request<G.ScheduleList>("GET", `/projects/${enc(project)}/schedules`),
  /** Sets up a schedule, on your Claude subscription. */
  createSchedule: (project: string, b: G.CreateScheduleRequest) =>
    request<G.Schedule>("POST", `/projects/${enc(project)}/schedules`, b),
  /** Changes, pauses or resumes a schedule; someone else's runs on your subscription once you change it. */
  updateSchedule: (id: string, b: G.UpdateScheduleRequest) =>
    request<G.Schedule>("PATCH", `/schedules/${enc(id)}`, b),
  deleteSchedule: (id: string) => request<G.Ok>("DELETE", `/schedules/${enc(id)}`),
  /** A schedule's runs, newest first. */
  scheduleRuns: (id: string, q: { before?: number; limit?: number } = {}) => {
    const p = new URLSearchParams();
    if (q.before) p.set("before", String(q.before));
    if (q.limit) p.set("limit", String(q.limit));
    return request<G.ScheduleRunList>("GET", `/schedules/${enc(id)}/runs?${p}`);
  },
  /** Runs a schedule's task now, in a session on your Claude subscription. */
  runSchedule: (id: string, b: G.RunScheduleRequest = {}) =>
    request<G.ScheduleRun>("POST", `/schedules/${enc(id)}/runs`, b),
  /** A project's ticket tracker as it works now. */
  projectTickets: (project: string) => request<G.ProjectTickets>("GET", `/projects/${enc(project)}/tickets`),
  /** Your Linear accounts. */
  myLinear: () => request<G.MyLinear>("GET", "/me/linear"),
  unlinkLinear: (organization: string) => request<G.MyLinear>("DELETE", `/me/linear/${enc(organization)}`),
  /** Your Slack accounts, and the Slack workspaces your workspaces work in. */
  mySlack: () => request<G.MySlack>("GET", "/me/slack"),
  /** The project your direct messages with fctl's app in a Slack workspace start sessions in ("": ask each time). */
  updateMySlack: (team: string, b: G.UpdateMySlackRequest) =>
    request<G.MySlack>("PATCH", `/me/slack/${enc(team)}`, b),
  /** fctl forgets who you are in a Slack workspace: what you ask there starts nothing until you link it again. */
  unlinkSlack: (team: string) => request<G.MySlack>("DELETE", `/me/slack/${enc(team)}`),
  /** The instance's Slack app as it is set up, and the manifest that creates one (instance admins). */
  adminSlack: () => request<G.AdminSlack>("GET", "/admin/slack"),
  github: () => request<G.GithubInfo>("GET", "/github"),
  /** The repositories a workspace's projects may use. */
  githubRepos: (workspace: string) =>
    request<G.GithubRepoList>("GET", `/github/repos?workspace=${enc(workspace)}`),

  sessions: (
    q: {
      project?: string;
      workspace?: string;
      status?: string;
      limit?: number;
      before?: number;
      /** Without those that ended before then (ms). */
      activeSince?: number;
      mine?: boolean;
      /** Only those the caller started or follows. */
      yours?: boolean;
      /** Only those that list a pull request in this state (the pull requests page). */
      pulls?: "open" | "merged" | "closed" | "any";
      /** Archived ones too. */
      archived?: boolean;
      /** Those of schedules that hide theirs too. */
      hidden?: boolean;
    } = {},
  ) => {
    const p = new URLSearchParams();
    if (q.pulls) p.set("pulls", q.pulls);
    if (q.archived) p.set("archived", "1");
    if (q.hidden) p.set("hidden", "1");
    if (q.project) p.set("project", q.project);
    if (q.workspace) p.set("workspace", q.workspace);
    if (q.status) p.set("status", q.status);
    if (q.activeSince) p.set("active_since", String(q.activeSince));
    if (q.limit) p.set("limit", String(q.limit));
    if (q.before) p.set("before", String(q.before));
    if (q.mine) p.set("mine", "1");
    if (q.yours) p.set("yours", "1");
    return request<G.SessionList>("GET", `/sessions?${p}`);
  },
  session: (id: string) => request<G.Session>("GET", `/sessions/${enc(id)}`),
  /** The sessions whose title, description, people's messages or agent's replies say `q`. */
  search: (q: string, o: { workspace?: string; project?: string; limit?: number } = {}) => {
    const p = new URLSearchParams({ q });
    if (o.workspace) p.set("workspace", o.workspace);
    if (o.project) p.set("project", o.project);
    if (o.limit) p.set("limit", String(o.limit));
    return request<G.SearchResults>("GET", `/search?${p}`);
  },
  createSession: (project: string, b: G.CreateSessionRequest) =>
    request<G.Session>("POST", `/projects/${enc(project)}/sessions`, b),
  updateSession: (id: string, b: G.UpdateSessionRequest) =>
    request<G.Session>("PATCH", `/sessions/${enc(id)}`, b),
  sendMessage: (id: string, b: G.SendMessageRequest) =>
    request<G.SendMessageResponse>("POST", `/sessions/${enc(id)}/messages`, b),
  uploadAttachment: upload,
  interrupt: (id: string) => request<G.SendMessageResponse>("POST", `/sessions/${enc(id)}/interrupt`, {}),
  /** Puts away the question the agent asked at `asked_at`, unanswered: the agent isn't woken. */
  dismissQuestion: (id: string, asked_at: number) =>
    request<G.Session>("POST", `/sessions/${enc(id)}/question/dismiss`, {
      asked_at,
    } satisfies G.DismissQuestionRequest),
  /** Hands the agent the findings of `review` (its session) that fctl held back from it. */
  passOnReview: (id: string, review: string) =>
    request<G.SendMessageResponse>("POST", `/sessions/${enc(id)}/reviews/${enc(review)}/pass-on`, {}),
  stop: (id: string) => request<G.Session>("POST", `/sessions/${enc(id)}/stop`, {}),
  /** Moves a session off its runner, to another that would run it. */
  moveOff: (id: string) => request<G.Session>("POST", `/sessions/${enc(id)}/move`, {}),
  /** Moves a session to your Claude subscription: it starts again there, or resumes on it. */
  takeOver: (id: string) => request<G.Session>("POST", `/sessions/${enc(id)}/take-over`, {}),
  resume: (id: string, prompt?: string, attachments?: G.AttachmentId[]) =>
    request<G.Session>("POST", `/sessions/${enc(id)}/resume`, { prompt, attachments }),
  events: (id: string, q: { before?: number; after?: number; limit?: number }) => {
    const p = new URLSearchParams();
    if (q.before) p.set("before", String(q.before));
    if (q.after) p.set("after", String(q.after));
    p.set("limit", String(q.limit ?? 300));
    return request<G.EventPage>("GET", `/sessions/${enc(id)}/events?${p}`);
  },
  /** The diffs of a session's changes, as its agent last read them. */
  sessionDiff: (id: string) => request<G.SessionDiff>("GET", `/sessions/${enc(id)}/diff`),
  /** One changed file's diff; `repo` (`owner/name`) for another repository than the primary one. */
  fileDiff: (id: string, path: string, repo?: string) => {
    const p = new URLSearchParams({ path });
    if (repo) p.set("repo", repo);
    return request<G.FileDiff>("GET", `/sessions/${enc(id)}/diff?${p}`);
  },
  /** Deletes a published screenshot before it expires, by its link's token. */
  unpublish: (token: string) => request<G.Ok>("DELETE", `/published/${enc(token)}`),
  follow: (id: string) => request<G.Session>("PUT", `/sessions/${enc(id)}/follow`, {}),
  unfollow: (id: string) => request<G.Session>("DELETE", `/sessions/${enc(id)}/follow`),
  shares: (id: string) => request<G.ShareList>("GET", `/sessions/${enc(id)}/shares`),
  share: (id: string, b: G.CreateShareRequest) =>
    request<G.ShareList>("POST", `/sessions/${enc(id)}/shares`, b),
  unshare: (id: string, user: string) =>
    request<G.ShareList>("DELETE", `/sessions/${enc(id)}/shares/${enc(user)}`),

  notifications: () => request<G.Notifications>("GET", "/me/notifications"),
  updateNotifications: (b: G.UpdateNotificationsRequest) =>
    request<G.Notifications>("PATCH", "/me/notifications", b),
  addPushDevice: (b: G.AddPushDeviceRequest) => request<G.PushDevice>("POST", "/me/notifications/devices", b),
  removePushDevice: (id: string) =>
    request<G.Notifications>("DELETE", `/me/notifications/devices/${enc(id)}`),
  testNotification: () => request<G.PushTestResult>("POST", "/me/notifications/test", {}),

  claudeToken: (b: G.AddClaudeTokenRequest) => request<G.Me>("POST", "/me/claude/token", b),
  claudeOnRunners: (b: G.AddClaudeOnRunnersRequest = {}) => request<G.Me>("POST", "/me/claude/on-runners", b),
  claudeLogin: () => request<G.ClaudeLoginJob>("POST", "/me/claude/login", {}),
  claudeLoginJob: (id: string) => request<G.ClaudeLoginJob>("GET", `/me/claude/login/${enc(id)}`),
  claudeLoginCode: (id: string, code: string) =>
    request<G.ClaudeLoginJob>("POST", `/me/claude/login/${enc(id)}/code`, { code }),
  claudeDefault: (id: string) => request<G.Me>("POST", `/me/claude/${enc(id)}/default`, {}),
  claudeRemove: (id: string) => request<G.Me>("DELETE", `/me/claude/${enc(id)}`),
  /** Names a connection; `null` takes its name away. */
  claudeRename: (id: string, label: string | null) =>
    request<G.Me>("PATCH", `/me/claude/${enc(id)}`, { label } satisfies G.UpdateClaudeCredentialRequest),

  runners: () => request<G.RunnerList>("GET", "/runners"),
  createRunner: (b: G.CreateRunnerRequest) => request<G.RunnerRegistration>("POST", "/runners", b),
  updateRunner: (id: string, b: G.UpdateRunnerRequest) =>
    request<G.Runner>("PATCH", `/runners/${enc(id)}`, b),
  deleteRunner: (id: string) => request<G.Ok>("DELETE", `/runners/${enc(id)}`),
  rotateRunner: (id: string) => request<G.RunnerRegistration>("POST", `/runners/${enc(id)}/token`, {}),
  /** Lets a runner that waits in a workspace you are an admin of run everyone's sessions there. */
  approveRunner: (id: string) => request<G.Runner>("POST", `/runners/${enc(id)}/approve`, {}),
  /** Removes a runner that waits for approval: its token stops working. */
  rejectRunner: (id: string) => request<G.Ok>("POST", `/runners/${enc(id)}/reject`, {}),
  /** A runner's AWS Lambda microVMs: each one, how they are, and their settings for those who manage it. */
  runnerMicrovms: (id: string) => request<G.RunnerMicrovms>("GET", `/runners/${enc(id)}/microvms`),
  /** Sets a runner's microVM settings; its host runs new microVMs with them at once. */
  putRunnerMicrovms: (id: string, settings: G.MicrovmSettings) =>
    request<G.RunnerMicrovms>("PUT", `/runners/${enc(id)}/microvms`, {
      settings,
    } satisfies G.PutRunnerMicrovmsRequest),

  users: () => request<G.UserList>("GET", "/admin/users"),
  updateUser: (id: string, b: G.UpdateUserRequest) => request<G.User>("PATCH", `/admin/users/${enc(id)}`, b),
  deleteUser: (id: string) => request<G.Ok>("DELETE", `/admin/users/${enc(id)}`),
  /** The link, or, where the instance sends email, `emailed`: then it went to them alone. */
  resetLink: (id: string) =>
    request<{ url?: string; emailed?: boolean; expires_in: number }>(
      "POST",
      `/admin/users/${enc(id)}/reset-link`,
      {},
    ),
  resetTwoFactor: (id: string) => request<G.User>("DELETE", `/admin/users/${enc(id)}/two-factor`),
  /** Unlinks someone's accounts of a provider, for when theirs was recreated, and signs them out everywhere (admins). */
  adminUnlink: (id: string, provider: string) =>
    request<G.User>("DELETE", `/admin/users/${enc(id)}/identities/${enc(provider)}`),
  allowlist: () => request<G.AllowList>("GET", "/admin/allowlist"),
  allow: (b: G.CreateAllowRequest) => request<G.CreatedAllow>("POST", "/admin/allowlist", b),
  disallow: (id: string) =>
    request<{ ok: boolean; disabled: string[]; disconnected?: string[] }>(
      "DELETE",
      `/admin/allowlist/${enc(id)}`,
    ),
  adminTokens: () => request<G.AdminTokenList>("GET", "/admin/tokens"),
  createAdminToken: (b: G.CreateAdminTokenRequest) =>
    request<G.CreatedAdminToken>("POST", "/admin/tokens", b),
  revokeAdminToken: (id: string) => request<G.Ok>("DELETE", `/admin/tokens/${enc(id)}`),
  reservedSlugs: () => request<G.ReservedSlugList>("GET", "/admin/reserved-slugs"),
  reserveSlug: (b: G.ReserveSlugRequest) => request<G.ReservedSlug>("POST", "/admin/reserved-slugs", b),
  unreserveSlug: (slug: string) => request<G.Ok>("DELETE", `/admin/reserved-slugs/${enc(slug)}`),
  createInvite: (b: G.CreateInviteRequest) => request<G.Invite>("POST", "/admin/invites", b),
  revokeInvite: (id: string) => request<G.Ok>("DELETE", `/admin/invites/${enc(id)}`),
  accessRequests: () => request<G.AccessRequestList>("GET", "/admin/access-requests"),
  removeAccessRequest: (id: string) => request<G.Ok>("DELETE", `/admin/access-requests/${enc(id)}`),
  transferInstance: (userId: string) => request<G.User>("POST", "/admin/transfer", { user_id: userId }),
  adminWorkspaces: () => request<G.AdminWorkspaceList>("GET", "/admin/workspaces"),
  adminDeleteWorkspace: (id: string, name: string) =>
    request<G.Ok>("POST", `/admin/workspaces/${enc(id)}/delete`, { name }),
  adminWorkspacePrimary: (id: string, userId: string) =>
    request<G.Ok>("POST", `/admin/workspaces/${enc(id)}/primary`, { user_id: userId }),
  adminGithub: () => request<G.GithubInstallations>("GET", "/admin/github"),
  adminDisconnectGithub: (account: string, workspace: string) =>
    request<G.GithubInstallations>("DELETE", `/admin/github/${enc(account)}/workspaces/${enc(workspace)}`),
  audit: (before?: number) => request<G.AuditList>("GET", `/admin/audit${before ? `?before=${before}` : ""}`),
  /** What every account's sessions run on, where the instance lets its admins see it. */
  adminClaude: () => request<G.ClaudeOverview>("GET", "/admin/claude"),
  instanceSettings: () => request<G.InstanceSettings>("GET", "/admin/settings"),
  /** How people sign in: the providers, the domains that require one and whom they cover (admins). */
  signIn: () => request<G.SignInOverview>("GET", "/admin/sign-in"),
  /** What saving `rules` as the instance's sign-in rules would do, before anything changes (admins). */
  signInPreview: (rules: G.SignInRule[]) =>
    request<G.SignInPreview>("POST", "/admin/sign-in/preview", { rules } satisfies G.SignInPreviewRequest),
  /** What saving `policy` as the instance's session policy would end at once, before anything changes (admins). */
  sessionPolicyPreview: (policy: G.SessionPolicy) =>
    request<G.SessionPolicyPreview>("POST", "/admin/sign-in/sessions/preview", policy),
  updateInstanceSettings: (b: G.UpdateInstanceSettingsRequest) =>
    request<G.InstanceSettings>("PATCH", "/admin/settings", b),
};

/** Workspaces: theirs, their people, runners, GitHub accounts and logs. */
export const workspaces = {
  list: () => request<G.WorkspaceList>("GET", "/workspaces"),
  get: (id: string) => request<G.Workspace>("GET", `/workspaces/${enc(id)}`),
  create: (b: G.CreateWorkspaceRequest) => request<G.Workspace>("POST", "/workspaces", b),
  update: (id: string, b: G.UpdateWorkspaceRequest) =>
    request<G.Workspace>("PATCH", `/workspaces/${enc(id)}`, b),
  remove: (id: string, name: string) => request<G.Ok>("POST", `/workspaces/${enc(id)}/delete`, { name }),
  /** Uploads its avatar image (already made square and small by the caller). */
  setAvatar: (id: string, image: Blob) => putAvatar<G.Workspace>(`/workspaces/${enc(id)}/avatar`, image),
  removeAvatar: (id: string) => request<G.Workspace>("DELETE", `/workspaces/${enc(id)}/avatar`),
  members: (id: string) => request<G.WorkspaceMemberList>("GET", `/workspaces/${enc(id)}/members`),
  /** What each member's sessions there run on, as much as its admins see (its admins). */
  claude: (id: string) => request<G.ClaudeOverview>("GET", `/workspaces/${enc(id)}/claude`),
  setRole: (id: string, user: string, role: G.WorkspaceRole) =>
    request<G.WorkspaceMemberList>("PATCH", `/workspaces/${enc(id)}/members/${enc(user)}`, { role }),
  /** Removes someone, or leaves (your own id). */
  removeMember: (id: string, user: string) =>
    request<G.WorkspaceMemberList | G.Ok>("DELETE", `/workspaces/${enc(id)}/members/${enc(user)}`),
  invite: (id: string, b: G.InviteToWorkspaceRequest) =>
    request<G.WorkspaceInvitation>("POST", `/workspaces/${enc(id)}/invitations`, b),
  revokeInvitation: (id: string, invitation: string) =>
    request<G.WorkspaceMemberList>("DELETE", `/workspaces/${enc(id)}/invitations/${enc(invitation)}`),
  transfer: (id: string, userId: string) =>
    request<G.WorkspaceMemberList>("POST", `/workspaces/${enc(id)}/transfer`, { user_id: userId }),
  updateMembership: (id: string, b: G.UpdateMembershipRequest) =>
    request<G.Workspace>("PATCH", `/workspaces/${enc(id)}/membership`, b),
  /** Puts your workspaces in order: the ones named first, the others after them as they were. */
  order: (workspaces: string[]) =>
    request<G.WorkspaceList>("PUT", "/me/workspace-order", { workspaces } satisfies G.WorkspaceOrderRequest),
  audit: (id: string, before?: number) =>
    request<G.AuditList>("GET", `/workspaces/${enc(id)}/audit${before ? `?before=${before}` : ""}`),
  runners: (id: string) => request<G.RunnerList>("GET", `/workspaces/${enc(id)}/runners`),
  snapshots: (id: string) => request<G.WorkspaceSnapshots>("GET", `/workspaces/${enc(id)}/snapshots`),
  // Without `personal`: only your sessions as a member, everyone's as an admin.
  createRunner: (id: string, name: string, personal?: boolean) =>
    request<G.RunnerRegistration>("POST", `/workspaces/${enc(id)}/runners`, {
      name,
      personal,
    } satisfies G.CreateRunnerRequest),
  addRunner: (id: string, runner: string, personal?: boolean) =>
    request<G.RunnerList>("PUT", `/workspaces/${enc(id)}/runners/${enc(runner)}`, {
      personal,
    } satisfies G.AddRunnerRequest),
  removeRunner: (id: string, runner: string) =>
    request<G.RunnerList>("DELETE", `/workspaces/${enc(id)}/runners/${enc(runner)}`),
  /** Its enrollment tokens (its admins), newest first. */
  enrollmentTokens: (id: string) =>
    request<G.EnrollmentTokenList>("GET", `/workspaces/${enc(id)}/enrollment-tokens`),
  /** A new enrollment token, with its secret, shown once. */
  createEnrollmentToken: (id: string, b: G.CreateEnrollmentTokenRequest) =>
    request<G.CreatedEnrollmentToken>("POST", `/workspaces/${enc(id)}/enrollment-tokens`, b),
  /** Revokes one: it enrolls no more runners, and those it enrolled stay. */
  revokeEnrollmentToken: (id: string, token: string) =>
    request<G.EnrollmentToken>("DELETE", `/workspaces/${enc(id)}/enrollment-tokens/${enc(token)}`),
  /** Changes a pool as it runs: its name, labels, placement and limit; its runners follow at once. */
  updateEnrollmentToken: (id: string, token: string, b: G.UpdateEnrollmentTokenRequest) =>
    request<G.EnrollmentToken>("PATCH", `/workspaces/${enc(id)}/enrollment-tokens/${enc(token)}`, b),
  /** What the pools the caller manages need now, and every session of the workspace that waits. */
  demand: (id: string) => request<G.WorkspaceDemand>("GET", `/workspaces/${enc(id)}/runners/demand`),
  github: (id: string) => request<G.WorkspaceGithub>("GET", `/workspaces/${enc(id)}/github`),
  // Which app posts review agents' reviews on each of its GitHub accounts.
  reviewApp: (id: string) => request<G.WorkspaceReviewApp>("GET", `/workspaces/${enc(id)}/github/review-app`),
  // The link to the GitHub sign-in that connects the account.
  connectGithub: (id: string, b: G.ConnectGithubRequest) =>
    request<G.ConnectGithubLink>("POST", `/workspaces/${enc(id)}/github/connect`, b),
  disconnectGithub: (id: string, account: string) =>
    request<G.WorkspaceGithub>("DELETE", `/workspaces/${enc(id)}/github/${enc(account)}`),
  // Connects what you chose of what your GitHub sign-in offered you of the account.
  chooseGithub: (id: string, account: string, b: G.ChooseGithubRepos) =>
    request<G.WorkspaceGithub>("POST", `/workspaces/${enc(id)}/github/offers/${enc(account)}`, b),
  dismissGithubOffer: (id: string, account: string) =>
    request<G.WorkspaceGithub>("DELETE", `/workspaces/${enc(id)}/github/offers/${enc(account)}`),
  linear: (id: string) => request<G.WorkspaceLinear>("GET", `/workspaces/${enc(id)}/linear`),
  // The link to the Linear sign-in that installs fctl's app in a Linear workspace and connects it.
  connectLinear: (id: string, b: G.ConnectLinearRequest = {}) =>
    request<G.LinearLink>("POST", `/workspaces/${enc(id)}/linear/connect`, b),
  disconnectLinear: (id: string, organization: string) =>
    request<G.WorkspaceLinear>("DELETE", `/workspaces/${enc(id)}/linear/${enc(organization)}`),
  linearTeams: (id: string, organization: string) =>
    request<G.LinearTeamList>("GET", `/workspaces/${enc(id)}/linear/${enc(organization)}/teams`),
  /** The Slack workspaces it works in, and what it lets people and agents do there (members read it). */
  slack: (id: string) => request<G.WorkspaceSlack>("GET", `/workspaces/${enc(id)}/slack`),
  // The link to the Slack sign-in that installs fctl's app in a Slack workspace and connects it.
  /** `team` has Slack's sign-in offer that Slack workspace alone, as when connecting one again. */
  connectSlack: (id: string, team?: string) =>
    request<G.SlackLink>("POST", `/workspaces/${enc(id)}/slack/connect`, {
      team,
    } satisfies G.ConnectSlackRequest),
  /** What it names changes, the rest stays (its admins). */
  updateSlack: (id: string, team: string, b: G.UpdateSlackRequest) =>
    request<G.WorkspaceSlack>("PATCH", `/workspaces/${enc(id)}/slack/${enc(team)}`, b),
  disconnectSlack: (id: string, team: string) =>
    request<G.WorkspaceSlack>("DELETE", `/workspaces/${enc(id)}/slack/${enc(team)}`),
  /**
   * Public channels of a Slack workspace it works in, those whose names have `query`: for its admins,
   * and for `project`'s maintainers choosing where its events go.
   */
  slackChannels: (id: string, team: string, query?: string, project?: string) => {
    const q = new URLSearchParams();
    if (query) q.set("query", query);
    if (project) q.set("project", project);
    const qs = q.toString();
    return request<G.SlackChannelList>(
      "GET",
      `/workspaces/${enc(id)}/slack/${enc(team)}/channels${qs ? `?${qs}` : ""}`,
    );
  },
  /** The project a channel's mentions start sessions in, and whether agents read it; fctl's app joins it. */
  setSlackChannel: (id: string, team: string, channel: string, b: G.SetSlackChannelRequest) =>
    request<G.WorkspaceSlack>("PUT", `/workspaces/${enc(id)}/slack/${enc(team)}/channels/${enc(channel)}`, b),
  accept: (invitation: string) => request<G.Workspace>("POST", `/invitations/${enc(invitation)}/accept`, {}),
  decline: (invitation: string) => request<G.Ok>("POST", `/invitations/${enc(invitation)}/decline`, {}),
};

/** Your email addresses. */
export const emails = {
  update: (email: string, b: G.UpdateEmailRequest) => request<G.Me>("PATCH", `/me/emails/${enc(email)}`, b),
  remove: (email: string) => request<G.Me>("DELETE", `/me/emails/${enc(email)}`),
  /** Accepts an instance invitation by connecting its address to the signed-in account. */
  connectInvite: (token: string) => request<G.Me>("POST", `/invites/${enc(token)}/connect`, {}),
};

/**
 * Where the browser links your Linear account, by signing in to Linear, and comes back to: the
 * project's settings (Tickets), else Settings.
 */
export function linearLinkUrl(project?: string): string {
  return `/api/v1/linear/link${project ? `?project=${enc(project)}` : ""}`;
}

/**
 * Where the browser links your Slack account, by signing in with Slack: for the Slack workspace
 * `team`, and the thread that asked you to (whose request then starts). Back at Settings → Slack,
 * or at the session the thread's request started.
 */
export function slackLinkUrl(at: { team?: string; thread?: string } = {}): string {
  const q = new URLSearchParams();
  if (at.team) q.set("team", at.team);
  if (at.thread) q.set("thread", at.thread);
  const query = q.toString();
  return `/api/v1/slack/link${query ? `?${query}` : ""}`;
}

export function wsUrl(path: string): string {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  return `${proto}//${location.host}/api/v1${path}`;
}
