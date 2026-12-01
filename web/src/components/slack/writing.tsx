// How agents write in Slack (Integrations → Slack, under What agents post): the instructions agents
// get for what they post in a session's thread, fctl's guidance to start from, rules to add with a
// click, and a save bar once it changed. Its admins edit it; everyone else reads it.

import { useMutation } from "@tanstack/react-query";
import { Plus, RotateCcw } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { UnsavedGuard } from "@/components/settings/form";
import { SaveBar, Textarea, toast } from "@/components/ui";
import type * as G from "@/gen";
import { workspaces } from "@/lib/api";
import { cn } from "@/lib/cn";
import { keys, queryClient } from "@/lib/queries";
import {
  charactersLeft,
  DEFAULT_SLACK_INSTRUCTIONS,
  hasRule,
  MAX_SLACK_INSTRUCTIONS,
  RULES,
  shownWriting,
  withRule,
  writingChanged,
  writingHint,
  writingKind,
  writingSaved,
  writingUpdate,
} from "@/lib/slack-writing";

/** The counter shows once this few characters are left. */
const COUNT_FROM = 400;

export function SlackWriting({
  w,
  c,
  admin,
  className,
}: {
  w: G.Workspace;
  c: G.SlackConnection;
  admin: boolean;
  className?: string;
}) {
  const heading = useId();
  const about = useId();
  const hint = useId();
  const textarea = useRef<HTMLTextAreaElement>(null);
  const stored = c.settings.instructions;
  // What an admin typed, until it's saved or dropped: the stored text shows otherwise.
  const [draft, setDraft] = useState<string | null>(null);
  const text = draft ?? shownWriting(stored);
  // As the stored text changes (saved here, or by another admin), the draft goes where it says what
  // the new text says, or changed nothing of the old one (a space at the end); one that says more,
  // typed while it saved, stays, and stays unsaved.
  const before = useRef(stored);
  useEffect(() => {
    const old = before.current;
    before.current = stored;
    setDraft((d) => (d !== null && writingChanged(d, stored) && writingChanged(d, old) ? d : null));
  }, [stored]);
  const kind = writingKind(text);
  const dirty = draft !== null && writingChanged(draft, stored);
  const left = charactersLeft(text);
  const save = useMutation({
    mutationFn: (instructions: string | null) => workspaces.updateSlack(w.id, c.team, { instructions }),
    // The draft stays until the stored text changes to it (below): the cache tells the page of the
    // saved one only on a timer, and the old one would show in between.
    onSuccess: (s, sent) => {
      queryClient.setQueryData(keys.workspaceSlack(w.id), s);
      toast(writingSaved(sent));
    },
  });
  const submit = () => {
    if (dirty && left >= 0 && !save.isPending) save.mutate(writingUpdate(text));
  };
  const edit = (next: string) => {
    // A draft typed back to what's stored is none. Only exactly: trimmed, a space or a new line at
    // the end would snap back as it's typed.
    setDraft(next === shownWriting(stored) ? null : next);
    if (save.isError) save.reset();
  };
  /** Adds a rule at the end, and puts the caret after it, to go on from there. */
  const add = (line: string) => {
    const next = withRule(text, line);
    edit(next);
    requestAnimationFrame(() => {
      const el = textarea.current;
      if (!el) return;
      el.focus();
      el.setSelectionRange(next.length, next.length);
    });
  };
  const turns = c.settings.agent_replies
    ? "the last message of each of their turns, and their own replies"
    : "the last message of each of their turns";
  return (
    <div className={className}>
      <div className="flex items-baseline justify-between gap-3">
        <h3 id={heading} className="text-[13.5px] font-medium text-ink">
          How agents write there
        </h3>
        {admin && kind !== "fctl" && (
          <button
            type="button"
            onClick={() => edit(DEFAULT_SLACK_INSTRUCTIONS)}
            className="inline-flex shrink-0 items-center gap-1 text-[12px] text-ink-3 transition-colors hover:text-ink"
          >
            <RotateCcw className="size-3" aria-hidden="true" />
            Use fctl's guidance
          </button>
        )}
      </div>
      <p id={about} className="mt-1 text-[12.5px] leading-relaxed text-ink-3">
        What agents are told about the messages they post in a session's thread: {turns}. A thread reads best
        a few lines at a time, so fctl's guidance keeps them short.
      </p>
      {admin ? (
        <>
          <Textarea
            ref={textarea}
            aria-labelledby={heading}
            aria-describedby={`${about} ${hint}`}
            aria-invalid={left < 0 || save.isError || undefined}
            value={text}
            onChange={(e) => edit(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                e.preventDefault();
                submit();
              }
            }}
            minRows={5}
            maxRows={18}
            placeholder="Nothing: agents write in Slack as they would anywhere."
            className="mt-3 text-[13.5px]"
          />
          <div className="mt-1.5 flex items-start justify-between gap-4 text-[12.5px]">
            {save.error ? (
              <p role="alert" className="animate-rise text-danger [overflow-wrap:anywhere]">
                {save.error.message}
              </p>
            ) : (
              <p id={hint} className="text-ink-3">
                {writingHint(kind, w.name, true)}
              </p>
            )}
            {left < COUNT_FROM && (
              <span
                aria-live="polite"
                className={cn("shrink-0 tabular-nums", left < 0 ? "text-danger" : "text-ink-4")}
              >
                {left < 0
                  ? `${(-left).toLocaleString()} ${left === -1 ? "character" : "characters"} too many`
                  : `${left.toLocaleString()} ${left === 1 ? "character" : "characters"} left`}
              </span>
            )}
          </div>
          <Rules text={text} onAdd={add} />
          <UnsavedGuard dirty={dirty && !save.isPending} page="how agents write in Slack" />
          {(dirty || save.isPending) && (
            <SaveBar
              pending={save.isPending}
              disabled={left < 0}
              hint={
                left < 0
                  ? `Shorten it first: it holds ${MAX_SLACK_INSTRUCTIONS.toLocaleString()} characters.`
                  : "Sessions take it as they next start or resume."
              }
              onSave={submit}
              onReset={() => {
                setDraft(null);
                save.reset();
              }}
            />
          )}
        </>
      ) : kind === "none" ? (
        <p className="mt-3 border-y border-line py-3 text-[13px] text-ink-4">
          None: agents are told nothing about writing in Slack, and write as they would anywhere.
        </p>
      ) : (
        <>
          <div className="mt-3 rounded-[9px] border border-line bg-sunken/40 px-3 py-2 text-[13.5px] leading-relaxed whitespace-pre-wrap text-ink-2 [overflow-wrap:anywhere]">
            {text.trim()}
          </div>
          <p className="mt-1.5 text-[12.5px] text-ink-3">{writingHint(kind, w.name, false)}</p>
        </>
      )}
    </div>
  );
}

/** The rules the text doesn't have yet, each added with a click. */
function Rules({ text, onAdd }: { text: string; onAdd: (line: string) => void }) {
  const label = useId();
  const missing = RULES.filter((r) => !hasRule(text, r.line));
  if (missing.length === 0) return null;
  return (
    <div className="mt-3 flex flex-wrap items-center gap-x-2 gap-y-1.5">
      <span id={label} className="text-[12px] text-ink-4">
        Add a rule
      </span>
      <ul aria-labelledby={label} className="flex flex-wrap gap-1.5">
        {missing.map((r) => (
          <li key={r.label}>
            <button
              type="button"
              title={r.line.slice(2)}
              aria-label={`Add the rule: ${r.line.slice(2)}`}
              onClick={() => onAdd(r.line)}
              className="inline-flex h-7 items-center gap-1 rounded-full border border-dashed border-line-strong px-2.5 text-[12.5px] text-ink-3 transition-colors hover:border-solid hover:bg-hover hover:text-ink"
            >
              <Plus className="size-3" aria-hidden="true" />
              {r.label}
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}
