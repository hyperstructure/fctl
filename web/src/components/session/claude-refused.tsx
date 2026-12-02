// When Claude refuses the Claude connection a session runs on (lib/claude-refused.ts): what Claude
// Code said becomes a card in the transcript that says what most likely happened (the login or
// token expired) and the two steps that put it right, which tick off as they're done: connect
// Claude again, in a dialog over the session, then continue the session on the new connection,
// since messages keep a session on the connection Claude refused. The line over the message box
// says so too, where people are about to write "try again" or /login.

import { Link } from "@tanstack/react-router";
import { ArrowRight, Check, KeyRound, LogIn, Radio, ShieldCheck } from "lucide-react";
import { createContext, type ReactNode, useContext, useId, useState } from "react";
import { ConnectClaude, type Way } from "@/components/claude/connect";
import { Button, Dialog } from "@/components/ui";
import type * as G from "@/gen";
import { runsOutWords } from "@/lib/claude-oversight";
import type { Fix, Refusal, RefusedKind } from "@/lib/claude-refused";
import { cn } from "@/lib/cn";
import type { Item } from "@/lib/transcript";
import { useRevealed } from "./find";
import { Milestone, MilestoneButton, Thread } from "./lines";

type RefusedItem = Extract<Item, { kind: "refused" }>;
type SignInItem = Extract<Item, { kind: "sign_in" }>;

/** What the session's page knows and can do about a connection Claude refused. */
export interface RefusalActions {
  fix: Fix;
  /** Opens the dialog that connects Claude, and then goes on with the session on it. */
  connect: () => void;
  /** Goes on with the session on `fix.next`: takes it over, or resumes it (`fix.carryOn`). */
  carryOn: () => void;
  /** Going on is under way. */
  carrying: boolean;
  /**
   * Claude's refusal stands: nothing settled the newest one yet. Without one, connecting Claude
   * from a /login is changing the connection the session runs on, not mending it.
   */
  refused: boolean;
}

/** The session page's, for its transcript: without it, a refusal says what happened and nothing more. */
export const RefusalContext = createContext<RefusalActions | undefined>(undefined);

/** A refusal's line on the rail: what happened, in a few words. */
const happened = (why: Refusal) =>
  why === "signed_out"
    ? "Claude Code couldn't sign in to Claude"
    : "Claude refused the session's Claude connection";

/** The connection, in a sentence. */
const WHAT: Record<RefusedKind, string> = {
  login: "login",
  token: "long-lived token",
  runners: "token your runners keep",
  connection: "Claude connection",
};

/** What most likely happened, as the card's heading says it. */
export function refusedTitle(fix: Fix): string {
  if (fix.whose) return `${fix.whose}'s Claude connection has most likely expired`;
  switch (fix.kind) {
    case "login":
      return "Your Claude login has most likely expired";
    case "token":
      return "Your Claude token has most likely expired";
    case "runners":
      return "The Claude token on your runners has most likely expired";
    default:
      return "Your Claude connection has most likely expired";
  }
}

/** Why the agent can't go on, and why a message won't help. */
export function refusedText(fix: Fix, why: Refusal): string {
  if (fix.whose) {
    const lead =
      why === "signed_out"
        ? `Claude Code couldn't sign in with ${fix.whose}'s Claude connection, which this session runs on.`
        : `Claude no longer accepts ${fix.whose}'s Claude connection, which this session runs on.`;
    return fix.canAct
      ? `${lead} ${fix.whose} can connect Claude again in their settings, or you can continue the session on your own subscription.`
      : `${lead} Messages to the agent fail the same way until ${fix.whose} connects Claude again and the session moves to it.`;
  }
  const lead =
    why === "signed_out"
      ? `Claude Code couldn't sign in with the ${WHAT[fix.kind]} this session runs on`
      : `Claude no longer accepts the ${WHAT[fix.kind]} this session runs on`;
  const because =
    fix.kind === "login"
      ? ": Claude ends logins after a while."
      : fix.kind === "token" || fix.kind === "runners"
        ? ": it ran out a year after claude setup-token made it, or it was revoked."
        : ".";
  return `${lead}${because} Messages to the agent fail the same way until the session moves to a connection that works.`;
}

/** What kind of connection it is, as Settings → Claude names one without a name of its own. */
const kindName = (c: G.ClaudeCredentialInfo) =>
  c.on_runners ? "Token on your runners" : c.kind === "oauth" ? "Claude login" : "Long-lived token";

/** A connection by what people know it as: its account, its label, else its kind. */
function connectionName(c: G.ClaudeCredentialInfo): string {
  return c.account_email ?? c.label ?? kindName(c);
}

/**
 * What else there is to know of a connection, beside its name: its kind when the name isn't it,
 * whether new sessions run on it, and when a token runs out.
 */
function connectionDetails(c: G.ClaudeCredentialInfo): string {
  const named = !!(c.account_email ?? c.label);
  const facts = [
    named && kindName(c),
    c.is_default && "used for new sessions",
    c.kind !== "oauth" && c.expires_at && runsOutWords(c.expires_at, c.expiry_estimated),
  ].filter((f): f is string => !!f);
  const line = facts.join(" · ");
  return line.charAt(0).toUpperCase() + line.slice(1);
}

/**
 * Claude refused the session's connection, or Claude Code had none: the card that says what most
 * likely happened and how to go on, while it stands; once something settled it (Claude answered
 * again, the session started again, Claude refused again later), a line that opens to what Claude
 * Code said.
 */
export function RefusedNotice({ item }: { item: RefusedItem }) {
  const actions = useContext(RefusalContext);
  if (item.settled) return <SettledRefusal item={item} />;
  return <RefusedCard item={item} actions={actions} />;
}

/** A refusal something settled: a line on the rail, which opens to what Claude Code said. */
function SettledRefusal({ item }: { item: RefusedItem }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  useRevealed(`refused:${item.key}`, () => setOpen(true));
  return (
    <div className="py-1.5">
      <MilestoneButton
        icon={<KeyRound />}
        open={open}
        onToggle={() => setOpen(!open)}
        controls={id}
        more
        // Refused again later: the card under it says the rest. Otherwise it's behind the session now.
        className={item.settled === "again" ? "text-danger/80" : "text-ink-4"}
      >
        {happened(item.why)}
      </MilestoneButton>
      {open && (
        <Thread id={id} className="mt-1 animate-rise text-[12.5px] leading-relaxed text-ink-3">
          <ClaudeCodeSaid item={item} />
        </Thread>
      )}
    </div>
  );
}

/** What Claude Code said, in its words, and why its /login is no way out. */
function ClaudeCodeSaid({ item }: { item: RefusedItem }) {
  return (
    <p className="[overflow-wrap:anywhere]">
      <span className="text-ink-3">Claude Code said </span>
      <span data-find={`refused:${item.key}`} className="font-mono text-[11.5px] text-ink-2">
        {item.text}
      </span>
      {/\/login\b/.test(item.text) && (
        <span className="text-ink-4"> · /login doesn't work in a session: fctl signs Claude Code in.</span>
      )}
    </p>
  );
}

/** The card for a refusal that stands: what most likely happened, and the steps that put it right. */
function RefusedCard({ item, actions }: { item: RefusedItem; actions?: RefusalActions }) {
  const title = useId();
  const fix = actions?.fix ?? { kind: "connection", canAct: false };
  return (
    <div className="animate-rise py-1.5">
      <Milestone icon={<KeyRound />} tone="error">
        {happened(item.why)}
      </Milestone>
      <section
        aria-labelledby={title}
        className={cn(
          "mt-1.5 ml-[34px] overflow-hidden rounded-xl border border-danger/25 bg-surface",
          "bg-[linear-gradient(to_bottom,var(--c-danger-soft),transparent_70%)]",
        )}
      >
        <div className="px-4 pt-3.5 pb-4">
          <h3 id={title} className="text-[15px] leading-snug font-medium text-pretty text-ink">
            {refusedTitle(fix)}
          </h3>
          <p className="mt-1 text-[13px] leading-relaxed text-pretty text-ink-3">
            {refusedText(fix, item.why)}
          </p>
          {actions && fix.canAct && <FixSteps actions={actions} />}
        </div>
        <div className="border-t border-line bg-sunken/40 px-4 py-2.5 text-[12px] leading-relaxed">
          <ClaudeCodeSaid item={item} />
        </div>
      </section>
    </div>
  );
}

/** Connecting Claude again, then going on with the session on it, each ticking off as it's done. */
function FixSteps({ actions }: { actions: RefusalActions }) {
  const { fix, connect, carryOn, carrying } = actions;
  const next = fix.next;
  const theirs = !!fix.whose;
  return (
    <ol className="mt-4" aria-label="To go on">
      <FixStep
        n={1}
        done={!!next}
        title={
          next
            ? fix.chosenRefused
              ? "Another of your connections works"
              : theirs
                ? "Your Claude is connected"
                : "Claude is connected again"
            : theirs
              ? "Connect your Claude"
              : "Connect Claude again"
        }
      >
        {next ? (
          <ConnectionLine connection={next} />
        ) : (
          <>
            <p>Sign in with Claude, or connect a long-lived token, which lasts a year.</p>
            <Button size="sm" variant="primary" icon={<KeyRound className="size-3.5" />} onClick={connect}>
              Connect Claude
            </Button>
          </>
        )}
      </FixStep>
      <FixStep
        n={2}
        done={false}
        pending={!next && !fix.chosenRefused}
        title={
          fix.carryOn === "resume"
            ? "Resume the session on it"
            : theirs
              ? "Continue the session on yours"
              : "Continue the session on it"
        }
      >
        {fix.chosenRefused ? (
          <p>
            Your sessions in this workspace run on the connection Claude refused, which you chose for it.
            Choose the one that works for it in{" "}
            <Link
              to="/settings"
              search={{ tab: "workspaces" }}
              className="text-ink-2 underline decoration-ink-4/60 underline-offset-2 hover:text-ink hover:decoration-ink"
            >
              Settings → Workspaces
            </Link>
            .
          </p>
        ) : (
          <p>
            {theirs
              ? "It runs on your subscription from then on, and Claude picks up the same conversation."
              : "It starts again on the new connection, and Claude picks up the same conversation."}
          </p>
        )}
        {next && fix.carryOn && (
          <Button
            size="sm"
            variant="primary"
            loading={carrying}
            trailing={<ArrowRight className="size-3.5" />}
            onClick={carryOn}
          >
            {fix.carryOn === "resume"
              ? "Resume the session"
              : theirs
                ? "Continue on mine"
                : "Continue the session"}
          </Button>
        )}
      </FixStep>
    </ol>
  );
}

/** A step to put it right: its number, or a check once it is done; muted until its turn comes. */
function FixStep({
  n,
  done,
  pending,
  title,
  children,
}: {
  n: number;
  done: boolean;
  pending?: boolean;
  title: string;
  children: ReactNode;
}) {
  return (
    <li className="group relative flex gap-3 pb-4 last:pb-0">
      {/* The line to the next step, behind the numbers. */}
      <span aria-hidden="true" className="absolute top-6 bottom-1 left-2.5 w-px bg-line group-last:hidden" />
      <span
        className={cn(
          "relative flex size-5 shrink-0 items-center justify-center rounded-full border font-mono text-[10.5px] transition-colors duration-300 motion-reduce:transition-none",
          done ? "border-accent bg-accent text-accent-ink" : "border-line-strong bg-surface text-ink-3",
        )}
      >
        {done ? <Check className="size-3" strokeWidth={3} aria-label="Done" /> : n}
      </span>
      <div className={cn("min-w-0 flex-1 transition-opacity duration-300", pending && "opacity-55")}>
        <p className="text-[13.5px] leading-5 font-medium text-ink">{title}</p>
        <div className="mt-1 flex flex-col items-start gap-2.5 text-[12.5px] leading-relaxed text-ink-3">
          {children}
        </div>
      </div>
    </li>
  );
}

/** A connection of yours: its icon, its name, and what it is. */
function ConnectionLine({ connection: c }: { connection: G.ClaudeCredentialInfo }) {
  const details = connectionDetails(c);
  return (
    <span className="flex min-w-0 max-w-full items-center gap-2.5">
      <span
        aria-hidden="true"
        className="flex size-7 shrink-0 items-center justify-center rounded-md border border-accent/30 bg-accent-soft text-accent [&_svg]:size-3.5"
      >
        {c.on_runners ? <ShieldCheck /> : c.kind === "oauth" ? <Radio /> : <KeyRound />}
      </span>
      <span className="min-w-0">
        <span className="block truncate text-[13px] text-ink">{connectionName(c)}</span>
        {details && <span className="block truncate text-[12px] text-ink-4">{details}</span>}
      </span>
    </span>
  );
}

/**
 * Claude Code's answer to /login or /logout typed into the session, which it can't run: where its
 * sign-in comes from instead, and the way to connect Claude again.
 */
export function SignInNotice({ item }: { item: SignInItem }) {
  const actions = useContext(RefusalContext);
  return (
    <div className="animate-rise py-1.5">
      <Milestone icon={<LogIn />} tone="info">
        {item.command} doesn't work in a session
      </Milestone>
      <Thread className="flex flex-col items-start gap-2.5 text-[13px] leading-relaxed text-ink-3">
        <p className="text-pretty">
          Claude Code signs in with the Claude connection fctl gives the session, from Settings → Claude. To
          sign it in again, connect Claude there, then continue the session on the new connection.
        </p>
        {actions?.fix.canAct && (
          <Button size="sm" icon={<KeyRound className="size-3.5" />} onClick={actions.connect}>
            Connect Claude
          </Button>
        )}
        <p className="text-[12px] [overflow-wrap:anywhere]">
          <span>Claude Code said </span>
          <span data-find={`sign_in:${item.key}`} className="font-mono text-[11.5px] text-ink-2">
            {item.text}
          </span>
        </p>
      </Thread>
    </div>
  );
}

/**
 * The line over the message box while Claude refuses the session's connection: messages fail the
 * same way, so it says so where people write, with the step that's next.
 */
export function RefusedLine({ actions }: { actions: RefusalActions }) {
  const { fix } = actions;
  const go =
    fix.next && fix.carryOn
      ? {
          label:
            fix.carryOn === "resume" ? "Resume on it" : fix.whose ? "Continue on mine" : "Continue on it",
          onClick: actions.carryOn,
        }
      : fix.canAct && fix.chosenRefused
        ? { label: "Choose another", onClick: actions.connect }
        : fix.canAct && !fix.next
          ? { label: "Connect Claude", onClick: actions.connect }
          : undefined;
  return (
    <span className="animate-fade flex min-w-0 items-center gap-1.5">
      <KeyRound aria-hidden="true" className="size-3 shrink-0 text-danger" />
      <span className="truncate">Claude refused this session's connection.</span>
      {go && (
        <LineButton onClick={go.onClick} busy={actions.carrying}>
          {go.label}
        </LineButton>
      )}
    </span>
  );
}

/** The line over the message box while someone types /login, which a session's Claude Code can't run. */
export function SignInHint({ command, onConnect }: { command: string; onConnect?: () => void }) {
  return (
    <span className="animate-fade flex min-w-0 items-center gap-1.5">
      <span className="truncate">{command} doesn't work here: fctl signs Claude Code in.</span>
      {onConnect && <LineButton onClick={onConnect}>Connect Claude</LineButton>}
    </span>
  );
}

/** A link-styled button in the line over the message box, as "Continue on mine" is there. */
function LineButton({
  onClick,
  busy,
  children,
}: {
  onClick: () => void;
  busy?: boolean;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={busy}
      className="shrink-0 rounded font-medium text-ink-2 underline decoration-ink-4/60 underline-offset-2 transition-colors hover:text-ink hover:decoration-ink disabled:cursor-progress disabled:opacity-60"
    >
      {children}
    </button>
  );
}

/**
 * Connecting Claude from the session: the two ways Settings → Claude offers, and once one works,
 * going on with the session on it. It stays open between the two, which follow from the account
 * as it updates.
 */
export function ConnectClaudeDialog({
  open,
  onClose,
  me,
  actions,
}: {
  open: boolean;
  onClose: () => void;
  me: Pick<G.Me, "claude">;
  actions: RefusalActions;
}) {
  const [way, setWay] = useState<Way | null>(null);
  const { fix } = actions;
  const theirs = !!fix.whose;
  // The connections there were as it opened: one connected since is the new one, where the session
  // wouldn't go on on it (its workspace keeps it on the one it runs on).
  const [known, setKnown] = useState<ReadonlySet<string> | null>(null);
  if (open && !known) setKnown(new Set(me.claude.map((c) => c.id)));
  if (!open && known) setKnown(null);
  const added = known ? me.claude.find((c) => c.status === "active" && !known.has(c.id)) : undefined;
  const shown = fix.next ?? added;
  const connected = !!(shown || fix.chosenRefused);
  // Opened to connect, it keeps its width as Claude connects, rather than snapping narrower.
  const [cameToConnect, setCameToConnect] = useState(false);
  if (open && !connected && !cameToConnect) setCameToConnect(true);
  if (!open && cameToConnect) setCameToConnect(false);
  if (connected) {
    return (
      <Dialog
        open={open}
        onClose={onClose}
        wide={cameToConnect}
        title={
          fix.chosenRefused && !added
            ? "Another of your connections works"
            : theirs
              ? "Your Claude is connected"
              : "Claude is connected"
        }
        description={
          fix.chosenRefused
            ? "Your sessions in this workspace still run on the connection Claude refused, which you chose for it."
            : fix.next && fix.carryOn
              ? `${fix.carryOn === "resume" ? "Resume" : "Continue"} the session on it now: Claude picks up the same conversation, and messages from then on run on it too.`
              : "New sessions run on it."
        }
      >
        {shown && (
          <div className="animate-fade rounded-lg border border-line bg-sunken/40 px-3 py-2.5">
            <ConnectionLine connection={shown} />
          </div>
        )}
        {fix.chosenRefused && (
          <p className="mt-3 text-[13px] leading-relaxed text-ink-3">
            Choose it for the workspace in{" "}
            <Link
              to="/settings"
              search={{ tab: "workspaces" }}
              onClick={onClose}
              className="text-ink-2 underline decoration-ink-4/60 underline-offset-2 hover:text-ink"
            >
              Settings → Workspaces
            </Link>
            , then continue the session on it.
          </p>
        )}
        <div className="mt-5 flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {fix.next && fix.carryOn ? "Not now" : "Done"}
          </Button>
          {fix.next && fix.carryOn && (
            <Button
              variant="primary"
              loading={actions.carrying}
              trailing={<ArrowRight className="size-3.5" />}
              onClick={actions.carryOn}
            >
              {fix.carryOn === "resume"
                ? "Resume the session"
                : theirs
                  ? "Continue on mine"
                  : "Continue the session"}
            </Button>
          )}
        </div>
      </Dialog>
    );
  }
  return (
    <Dialog
      open={open}
      onClose={onClose}
      wide
      fit
      title={theirs ? "Connect your Claude" : actions.refused ? "Connect Claude again" : "Connect Claude"}
      description={
        theirs
          ? "Sessions you continue run on your own Claude subscription. Connect it, then continue the session on it."
          : actions.refused
            ? "Claude refused the connection this session runs on. Connect Claude again, then continue the session on the new connection."
            : "Claude Code signs in with the Claude connection fctl gives the session. Connect Claude, then continue the session on the new connection."
      }
    >
      {/* The ways scroll under the title, on a short screen too. */}
      <div className="-mx-6 -mb-6 min-h-0 flex-auto overflow-y-auto px-6 pb-6">
        <ConnectClaude me={me} way={way} onWay={setWay} heading={false} />
      </div>
    </Dialog>
  );
}
