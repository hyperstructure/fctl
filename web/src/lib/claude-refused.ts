// When Claude refuses the Claude connection a session runs on: a long-lived token that ran out or
// was revoked, a login Claude ended. Claude Code says so in a message of its own ("Failed to
// authenticate. API Error: 401 OAuth access token is invalid.", "Not logged in · Please run
// /login"), and asks for /login, which it can't run without a terminal. The session's page says
// what happened instead, and how to go on: connect Claude again, then continue the session on the
// new connection, since messages keep a session on the connection it runs on
// (components/session/claude-refused.tsx).

import type * as G from "@/gen";
import type { AssistantMessage } from "./claude-types";
import { takeOverOf, workspaceConnection } from "./subscription";

/**
 * How Claude Code put it: Claude refused the credential it was given (`refused`), or it had none
 * it could use (`signed_out`: "Not logged in").
 */
export type Refusal = "refused" | "signed_out";

/** Claude Code's name for the error of a request Claude refused the credential of. */
const AUTHENTICATION_FAILED = "authentication_failed";

/** What Claude Code says when it has no sign-in it can use. */
const SIGNED_OUT = /^not logged in\b/i;

/**
 * What Claude Code says when Claude refuses its credential, from versions that didn't say so in
 * `error` yet: only in a message it made itself, never in what Claude writes.
 */
const REFUSED =
  /^(failed to authenticate\b|invalid api key\b|oauth token (has expired|(has been )?revoked)\b)/i;

/** A message's text, its text blocks joined. */
const textOf = (m: AssistantMessage) =>
  m.message.content
    .flatMap((b) => (b.type === "text" && "text" in b ? [b.text] : []))
    .join("\n\n")
    .trim();

/** Whether Claude Code made the message itself, of an error or a command, rather than Claude. */
const fromClaudeCode = (m: AssistantMessage) =>
  m.message.model === "<synthetic>" || m.is_api_error_message === true || m.isApiErrorMessage === true;

/**
 * Whether a message is Claude Code saying Claude refused the session's credential, or that it had
 * none, and what it said.
 */
export function refusalOf(m: AssistantMessage): { why: Refusal; text: string } | undefined {
  const text = textOf(m);
  const said = fromClaudeCode(m) && (SIGNED_OUT.test(text) || REFUSED.test(text));
  if (m.error !== AUTHENTICATION_FAILED && !said) return undefined;
  const signedOut = m.api_error === "no_credential" || SIGNED_OUT.test(text);
  return { why: signedOut ? "signed_out" : "refused", text: text || "Claude refused the credential" };
}

/**
 * The sign-in command (`/login`, `/logout`) a message is Claude Code's answer to, and what it said,
 * when it answers that it can't run it: a session's Claude Code has no terminal to sign in from,
 * and its sign-in comes from fctl.
 */
export function signInCommandOf(m: AssistantMessage): { command: string; text: string } | undefined {
  const text = textOf(m);
  const command = /^\/(login|logout)\b/.exec(text)?.[0];
  if (!command) return undefined;
  const unavailable =
    m.local_command_outcome?.kind === "unavailable_headless" ||
    (fromClaudeCode(m) && /isn['’]t available in this environment/.test(text));
  return unavailable ? { command, text } : undefined;
}

/** Whether a message is an answer from Claude, which means it took the credential again. */
export function answered(m: AssistantMessage): boolean {
  return !m.error && !fromClaudeCode(m);
}

/** Whether what someone is about to send is a sign-in command, which a session's Claude Code can't run. */
export const isSignInCommand = (text: string) => /^\/(login|logout)(\s|$)/.test(text.trim());

/** The kind of connection Claude refused, as the reader may know it. */
export type RefusedKind = "login" | "token" | "runners" | "connection";

/** What the session's page offers about a connection Claude refused, to whoever reads it. */
export interface Fix {
  /** Whose connection it is when it isn't the reader's: their name. */
  whose?: string;
  /** What kind of connection it is: the reader's own, when the page knows which; else `connection`. */
  kind: RefusedKind;
  /**
   * The reader may put it right: connect Claude and go on with the session on it. Not for a
   * review agent's session, nor an autopilot's own, which move with what they work for.
   */
  canAct: boolean;
  /**
   * The reader's working connection the session would go on on (the one they chose for its
   * workspace, else their default, else their newest), once it isn't the one Claude refused. With
   * `chosenRefused`, the one they'd choose for the workspace instead.
   */
  next?: G.ClaudeCredentialInfo;
  /**
   * How the session goes on on `next`: taking it over (it rests: `continue`), or resuming it (it
   * failed, and the reader owns it: `resume`). None while it is at work, or for those who can't.
   */
  carryOn?: "continue" | "resume";
  /**
   * The reader's sessions in its workspace still run on the connection Claude refused, which they
   * chose for the workspace, though another of theirs works (`next`): they choose that one there
   * first, and nothing here moves the session meanwhile. Only while the refusal stands.
   */
  chosenRefused?: boolean;
}

/**
 * What the page offers about a connection Claude refused at `at` in `session`, for a reader in
 * `role`; `at` is unknown while no refusal stands, when someone connects Claude from a /login.
 * `mine` is the connection the session runs on when it's the reader's (`Session.claude_connection`,
 * which only the session's own request has), `null` once that request names none of theirs (the
 * one it ran on was removed); `chosen` the one they chose for its workspace (`Workspace.claude`).
 */
export function fixOf(
  session: G.Session,
  role: G.SessionRole | undefined,
  me: Pick<G.Me, "user" | "claude"> | null | undefined,
  connections: { mine?: string | null; chosen?: string },
  at: number | undefined,
): Fix {
  const runsOn = session.claude ?? session.created_by;
  const yours = !!me && runsOn.id === me.user.id;
  const { mine, chosen } = connections;
  const own = yours && mine ? me?.claude.find((c) => c.id === mine) : undefined;
  const kind: RefusedKind = !own
    ? "connection"
    : own.on_runners
      ? "runners"
      : own.kind === "oauth"
        ? "login"
        : "token";
  const canAct =
    !!me && (role === "editor" || role === "owner") && !session.review && session.autopilot?.role !== "pilot";
  const active = me?.claude.filter((c) => c.status === "active") ?? [];
  const nowId = workspaceConnection(active, chosen);
  const now = active.find((c) => c.id === nowId);
  // The workspace keeps your sessions on the connection Claude refused, which you chose for it,
  // while another of yours works: that one, once chosen there.
  const others = active.filter((c) => c.id !== mine);
  const instead = others.find((c) => c.id === workspaceConnection(others, undefined));
  const chosenRefused = at !== undefined && yours && !!mine && chosen === mine && nowId === mine && !!instead;
  // On your own session it helps only when it isn't the one Claude refused: one connected since,
  // when the page doesn't know which one that was.
  const next = chosenRefused
    ? instead
    : !now
      ? undefined
      : !yours
        ? now
        : mine !== undefined
          ? now.id !== mine
            ? now
            : undefined
          : now.created_at > (at ?? 0)
            ? now
            : undefined;
  const takeOver = canAct && next && !chosenRefused ? takeOverOf(session, role, me, connections) : undefined;
  const carryOn = takeOver
    ? "continue"
    : canAct && next && !chosenRefused && session.status === "failed" && role === "owner"
      ? "resume"
      : undefined;
  return {
    ...(yours ? {} : { whose: runsOn.name }),
    kind,
    canAct,
    ...(next ? { next } : {}),
    ...(carryOn ? { carryOn } : {}),
    ...(chosenRefused ? { chosenRefused } : {}),
  };
}
