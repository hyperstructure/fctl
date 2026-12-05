// A Claude connection's row in Settings → Claude: its name, which its person changes in place, and
// the workspaces whose sessions run on it.

import { useMutation } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Pencil } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Input, toast } from "@/components/ui";
import { WorkspaceAvatar } from "@/components/workspace/avatar";
import type * as G from "@/gen";
import { api } from "@/lib/api";
import { claudeName, kindName, workspacesOn } from "@/lib/claude";
import { cn } from "@/lib/cn";
import { keys, queryClient } from "@/lib/queries";

/** What a connection goes by without a name of its own: its account, else its kind. */
const unnamed = (c: G.ClaudeCredentialInfo) => c.account_email ?? kindName(c);

/**
 * A connection's name, which its person changes in place: Enter or leaving the field saves, Escape
 * cancels, and an empty name takes it away, so that it goes by its account or its kind again. The
 * pencil shows on hover and focus, and always on touch; where `invite` (more connections than one,
 * and this one has no name of its own), it always shows, as naming is what tells them apart. A token
 * an admin token set keeps the name its admins gave it, which they read: it doesn't rename here.
 */
export function ConnectionName({
  credential: c,
  invite,
  children,
}: {
  credential: G.ClaudeCredentialInfo;
  invite?: boolean;
  /** What goes after the name, before the pencil, such as a tag. */
  children?: React.ReactNode;
}) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(c.label ?? "");
  const input = useRef<HTMLInputElement>(null);
  const rename = useMutation({
    mutationFn: (label: string | null) => api.claudeRename(c.id, label),
    onSuccess: (m, label) => {
      queryClient.setQueryData(keys.me, m);
      setEditing(false);
      // The pickers and the session pages name it too: say where it shows.
      toast(label ? `Named it ${label}: your workspaces' pickers say so` : `It goes by ${unnamed(c)} again`);
    },
    onError: (e) => toast(e.message, "error"),
  });
  useEffect(() => {
    if (editing) input.current?.select();
  }, [editing]);
  const stop = () => {
    setDraft(c.label ?? "");
    setEditing(false);
  };
  const save = () => {
    const next = draft.trim().replace(/\s+/g, " ");
    if (next === (c.label ?? "")) stop();
    else rename.mutate(next || null);
  };
  // Its admins named it, and read the name: it stays theirs to change.
  if (c.provisioned)
    return (
      <div className="flex min-w-0 items-center gap-2" title="Your admins set this token, and its name">
        <span className="truncate">{claudeName(c)}</span>
        {children}
      </div>
    );
  if (editing)
    return (
      <form
        className="min-w-0 flex-1"
        onSubmit={(e) => {
          e.preventDefault();
          save();
        }}
      >
        <Input
          ref={input}
          value={draft}
          placeholder={unnamed(c)}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={save}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              // The field's own, not the page's or a dialog's.
              e.preventDefault();
              stop();
            }
          }}
          maxLength={80}
          aria-label="The connection's name"
          aria-describedby={`${c.id}-name-hint`}
          className="h-8 max-w-xs"
          disabled={rename.isPending}
        />
        <p id={`${c.id}-name-hint`} className="mt-1 text-[12px] text-ink-4">
          Say what it's for, such as a team or a plan. Only you see it. Empty, it goes by {unnamed(c)}.
        </p>
      </form>
    );
  return (
    <button
      type="button"
      className="group flex max-w-full min-w-0 items-center gap-2 rounded text-left"
      onClick={() => {
        setDraft(c.label ?? "");
        setEditing(true);
      }}
      title={c.label ? "Rename it" : "Name it"}
    >
      <span className="truncate">{claudeName(c)}</span>
      {children}
      <Pencil
        aria-hidden="true"
        className={cn(
          "size-3 shrink-0 text-ink-4 transition-opacity group-hover:text-ink-2",
          invite
            ? "opacity-100"
            : // Touch screens have no hover to show it on.
              "opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100 pointer-coarse:opacity-100",
        )}
      />
      <span className="sr-only">{c.label ? ": rename it" : ": name it"}</span>
    </button>
  );
}

/** How many workspaces a row names before it counts the rest. */
const SHOWN = 4;

/**
 * The workspaces whose sessions run on a connection, as small chips, or, for one that stopped
 * working, those that chose it and run on another until it's reconnected. Nothing where none does.
 */
export function ConnectionWorkspaces({
  credential: c,
  me,
  workspaces,
}: {
  credential: G.ClaudeCredentialInfo;
  me: G.Me;
  workspaces: readonly G.Workspace[];
}) {
  const { runs, waits } = workspacesOn(c, me, workspaces);
  const shown = runs.length ? runs : waits;
  if (!shown.length) return null;
  const more = shown.length - SHOWN;
  return (
    <div className="flex flex-wrap items-center gap-1.5 text-[12px] text-ink-3">
      <span className={cn(!runs.length && "text-danger")}>
        {runs.length ? "Runs your sessions in" : "Chosen in"}
      </span>
      {shown.slice(0, SHOWN).map((w) => (
        <span
          key={w.id}
          className="inline-flex max-w-48 items-center gap-1.5 rounded-md border border-line bg-raised py-0.5 pr-2 pl-0.5 text-ink-2"
        >
          <WorkspaceAvatar workspace={w} size={16} title={false} />
          <span className="truncate">{w.name}</span>
        </span>
      ))}
      {more > 0 && <span>and {more} more</span>}
      {!runs.length && <span>· their sessions run on your default until you reconnect it</span>}
      {/* A link sits after the chips, so it doesn't look like one of them. */}
      <Link
        to="/settings"
        search={{ tab: "workspaces" }}
        className="ml-1 text-ink-4 underline decoration-line-strong underline-offset-2 hover:text-ink-2"
      >
        Choose per workspace
      </Link>
    </div>
  );
}
