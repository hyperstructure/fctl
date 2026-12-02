// A tool call in the transcript: one quiet line that opens into its details.
// A subagent's opens into what it was asked and what it did, step by step.
// Calls in a row fold into a run: a line that says what they did, which
// opens into them.

import {
  Bot,
  FilePenLine,
  FilePlus,
  FileText,
  FolderOpen,
  FolderSearch,
  Globe,
  Link,
  ListTodo,
  MessageSquareText,
  NotebookPen,
  Plug,
  Terminal,
  TextSearch,
  Wrench,
} from "lucide-react";
import {
  type CSSProperties,
  createContext,
  type MouseEvent,
  memo,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useState,
} from "react";
import { DiffLines } from "@/components/diff";
import { CodeBlock, Markdown } from "@/components/markdown";
import { plainClick, Thumbnail, useLightbox } from "@/components/ui";
import type * as G from "@/gen";
import type { Json } from "@/lib/claude-types";
import { cn } from "@/lib/cn";
import { counts, firstLine, fromStrings, fromStructured, type Hunk } from "@/lib/diff";
import { bytes, day, duration } from "@/lib/format";
import { langOf } from "@/lib/highlight";
import { formatOf, imageName, KEPT_DAYS, keptImageUrl, keptNow, type ToolImage } from "@/lib/kept-images";
import { languageOf } from "@/lib/languages";
import {
  callsIn,
  changed,
  changedIn,
  describe,
  type Lines,
  parts,
  runTook,
  summary,
  type Target,
  took,
  type Work,
} from "@/lib/runs";
import {
  type BackgroundTask,
  isSubagent,
  type Step,
  type Subagent,
  subagentReport,
  subagentRuns,
  type Tool,
} from "@/lib/transcript";
import { useRevealed, useWanted } from "./find";
import { Busy, OpenLine, RailIcon, Thread, Tile, Unreadable } from "./lines";
import { PathText } from "./path";
import { Thinking } from "./thinking";
import { newDay, newMinute, RowTime, RunEndsContext } from "./times";

const ICONS: Record<string, ReactNode> = {
  Bash: <Terminal />,
  Read: <FileText />,
  Write: <FilePlus />,
  Edit: <FilePenLine />,
  MultiEdit: <FilePenLine />,
  NotebookEdit: <NotebookPen />,
  Grep: <TextSearch />,
  Glob: <FolderSearch />,
  LS: <FolderOpen />,
  WebFetch: <Link />,
  WebSearch: <Globe />,
  Task: <Bot />,
  Agent: <Bot />,
  TodoWrite: <ListTodo />,
};

/** A tool's icon: its own, a plug for an MCP server's, else a wrench. */
export const toolIcon = (name: string) => ICONS[name] ?? (name.startsWith("mcp__") ? <Plug /> : <Wrench />);

/** The directory Claude Code works in, which paths in the transcript start from. */
export const WorkDir = createContext<string | undefined>(undefined);

/** The session whose transcript this is, which keeps the images its agent read. */
export const SessionImages = createContext<string | undefined>(undefined);

const str = (v: Json | undefined) => (typeof v === "string" ? v : "");

/** How long something has run, by the second: "12 s", "1m 4s". */
const ranFor = (s: number) => (s < 60 ? `${Math.round(s)} s` : duration(s * 1000));

/** A call that took this long (ms) says so on its line. */
const SLOW = 10_000;

/**
 * What Claude Code runs on its own, by the key of the call that started each, where the page
 * follows that (the new session page): a call that left work in the background says how it goes.
 */
export const CallTasks = createContext<ReadonlyMap<string, BackgroundTask> | undefined>(undefined);

/** What a call left running in the background: that it runs, for how long so far; then how it went. */
function InBackground({ task }: { task: BackgroundTask }) {
  const running = !task.ended;
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!running) return;
    setNow(Date.now());
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [running]);
  const s = Math.max(0, ((task.endTs ?? now) - task.ts) / 1000);
  if (running)
    return (
      <span className="flex items-center gap-1.5 text-ink-3" title="It runs in the background">
        <span aria-hidden="true" className="size-1.5 animate-pulse-soft rounded-full bg-accent" />
        In the background · {ranFor(s)}
      </span>
    );
  if (task.ended === "failed") return <span className="text-danger">Failed after {ranFor(s)}</span>;
  if (task.ended === "stopped" || task.ended === "killed") return <span>Stopped after {ranFor(s)}</span>;
  return <span>{ranFor(s)} in the background</span>;
}

/**
 * What an edit changed: Claude Code's hunks, numbered as the file has them,
 * when its result has them; else what the edit's strings make, unnumbered.
 * Highlighted as the file's language is.
 */
function DiffView({ hunks, numbered, path }: { hunks: Hunk[]; numbered: boolean; path?: string }) {
  const { added, removed } = counts(hunks);
  const lang = langOf(path ?? "", firstLine(hunks));
  return (
    <div className="overflow-hidden rounded-md border border-line bg-sunken">
      {path && (
        <div className="flex items-center justify-between gap-3 border-b border-line px-3 py-1.5 font-mono text-[11.5px] text-ink-3">
          <span className="truncate">{path}</span>
          <span className="shrink-0 tabular-nums">
            <span className="text-added">+{added}</span> <span className="text-danger">−{removed}</span>
          </span>
        </div>
      )}
      <div className="max-h-[420px] overflow-auto py-1">
        <DiffLines hunks={hunks} lang={lang} numbers={numbered} headers={numbered && hunks.length > 1} />
      </div>
    </div>
  );
}

/** An edit's diff: from Claude Code's result when it has hunks, else from the strings it replaced. */
function editDiff(structured: unknown, before: string, after: string): { hunks: Hunk[]; numbered: boolean } {
  const numbered = fromStructured(structured);
  return numbered
    ? { hunks: numbered, numbered: true }
    : { hunks: fromStrings(before, after), numbered: false };
}

function Output({ text, error }: { text: string; error: boolean }) {
  const [all, setAll] = useState(false);
  const lines = text.split("\n");
  const long = lines.length > 24;
  const shown = all || !long ? text : lines.slice(0, 24).join("\n");
  if (!text.trim()) return <div className="text-[12.5px] text-ink-4 italic">No output</div>;
  return (
    <div
      className={cn(
        "overflow-hidden rounded-md border bg-sunken",
        error ? "border-danger/25" : "border-line",
      )}
    >
      <pre
        className={cn(
          "max-h-[480px] overflow-auto px-3 py-2 font-mono text-[12.25px] leading-[1.6] whitespace-pre-wrap break-words",
          error ? "text-danger" : "text-ink-2",
        )}
      >
        {shown}
      </pre>
      {long && (
        <button
          type="button"
          onClick={() => setAll(!all)}
          className="w-full border-t border-line py-1 text-[11.5px] text-ink-4 hover:text-ink"
        >
          {all ? "Show less" : `Show ${lines.length - 24} more lines`}
        </button>
      )}
    </div>
  );
}

function Todos({ input, find }: { input: Record<string, Json>; find: string }) {
  const todos = Array.isArray(input.todos)
    ? (input.todos as { content?: string; status?: string; activeForm?: string }[])
    : [];
  return (
    <ul data-find={find} className="flex flex-col gap-1.5 py-1">
      {todos.map((t, i) => (
        <li key={i} className="flex items-start gap-2.5 text-[13.5px]">
          <span
            className={cn(
              "mt-[3px] flex size-3.5 shrink-0 items-center justify-center rounded-full border",
              t.status === "completed"
                ? "border-accent bg-accent text-accent-ink"
                : t.status === "in_progress"
                  ? "border-blue"
                  : "border-line-strong",
            )}
          >
            {t.status === "completed" && (
              <svg viewBox="0 0 12 12" className="size-2.5" aria-hidden="true">
                <path
                  d="M2.5 6.2 5 8.5l4.5-5"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.8"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                />
              </svg>
            )}
            {t.status === "in_progress" && (
              <span className="size-1.5 animate-pulse-soft rounded-full bg-blue" />
            )}
          </span>
          <span
            className={cn(
              t.status === "completed" ? "text-ink-3 line-through decoration-ink-4" : "text-ink-2",
            )}
          >
            {t.content}
          </span>
        </li>
      ))}
    </ul>
  );
}

function Details({ t }: { t: Tool }) {
  const input = t.input;
  const result = t.result;
  switch (t.name) {
    case "Edit": {
      // A failed edit changed nothing: its strings say what it meant to.
      const structured = result?.isError ? undefined : result?.structured;
      const d = editDiff(structured, str(input.old_string), str(input.new_string));
      return (
        <div className="flex flex-col gap-2">
          <DiffView hunks={d.hunks} numbered={d.numbered} path={str(input.file_path)} />
          {result?.isError && <Output text={result.text} error />}
        </div>
      );
    }
    case "MultiEdit": {
      const path = str(input.file_path);
      const all = result?.isError ? undefined : fromStructured(result?.structured);
      if (all) return <DiffView hunks={all} numbered path={path} />;
      const edits = Array.isArray(input.edits)
        ? (input.edits as { old_string?: string; new_string?: string }[])
        : [];
      return (
        <div className="flex flex-col gap-2">
          {edits.map((e, i) => (
            <DiffView
              key={i}
              hunks={fromStrings(e.old_string ?? "", e.new_string ?? "")}
              numbered={false}
              path={i === 0 ? path : undefined}
            />
          ))}
        </div>
      );
    }
    case "Write": {
      const path = str(input.file_path);
      // Over a file that was there: what changed in it, as Claude Code's result says.
      const changed =
        !result?.isError && (result?.structured as { type?: string } | undefined)?.type === "update"
          ? fromStructured(result?.structured)
          : undefined;
      if (changed) return <DiffView hunks={changed} numbered path={path} />;
      const content = str(input.content);
      const lines = content.split("\n");
      const language = languageOf(path, lines[0]);
      return (
        <div className="flex flex-col gap-1.5">
          <div className="font-mono text-[11.5px] text-ink-3">
            {path} · {lines.length} lines
          </div>
          <CodeBlock
            code={lines.slice(0, 80).join("\n") + (lines.length > 80 ? "\n…" : "")}
            lang={language.id}
            label={language.label}
          />
        </div>
      );
    }
    case "Bash":
      return (
        <div className="flex flex-col gap-2">
          <div data-find={`cmd:${t.key}`}>
            <CodeBlock code={str(input.command)} lang="bash" />
          </div>
          {result && <Output text={result.text} error={result.isError} />}
        </div>
      );
    case "TodoWrite":
      return <Todos input={input} find={`todo:${t.key}`} />;
    case "Read":
      return result ? (
        <div className="text-[12.5px] text-ink-3">
          {result.isError ? (
            <Output text={result.text} error />
          ) : result.images?.length ? (
            <ImageFacts images={result.images} />
          ) : (
            `${result.text.split("\n").length} lines read`
          )}
        </div>
      ) : null;
    default:
      return (
        <div className="flex flex-col gap-2">
          <CodeBlock code={JSON.stringify(input, null, 2)} lang="json" />
          {result && (result.text.trim() || !result.images?.length) && (
            <Output text={result.text} error={result.isError} />
          )}
          {result?.images?.length ? (
            <div className="text-[12.5px] text-ink-3">
              <ImageFacts images={result.images} />
            </div>
          ) : null}
        </div>
      );
  }
}

/** What the images a call read are, a line each, and those the session no longer keeps say so. */
function ImageFacts({ images }: { images: ToolImage[] }) {
  return images.map((image, i) => {
    const k = image.kept;
    const facts = [
      `${formatOf(image.mediaType) ?? "An"} image`,
      k && `${k.width}×${k.height}`,
      image.size !== undefined && bytes(image.size),
    ].filter(Boolean);
    return (
      <div key={k?.id ?? i}>
        {facts.join(", ")}
        {k && !keptNow(image) && <span className="text-ink-4"> · deleted after {KEPT_DAYS} days</span>}
      </div>
    );
  });
}

/**
 * An image a call read, small, which a click shows at full size over the page among the transcript's other pictures;
 * with a modifier key, the browser opens it in a new tab.
 */
function ImageThumb({ kept, name, session }: { kept: G.KeptImage; name: string; session: string }) {
  const [failed, setFailed] = useState(false);
  const src = keptImageUrl(session, kept.id);
  const { ref, open, lightbox } = useLightbox<HTMLAnchorElement>(
    failed
      ? undefined
      : {
          file: {
            name,
            media_type: kept.media_type,
            size: kept.size,
            width: kept.width,
            height: kept.height,
          },
          src,
          download: true,
        },
  );
  // Deleted sooner: the session had more than it keeps.
  if (failed) return null;
  const view = (e: MouseEvent) => {
    if (!plainClick(e)) return;
    e.preventDefault();
    open();
  };
  return (
    <>
      <a
        ref={ref}
        href={src}
        target="_blank"
        rel="noreferrer"
        onClick={view}
        aria-label={`View ${name}`}
        title={name}
        className="block cursor-zoom-in overflow-hidden rounded-md border border-line bg-raised/50 transition-[border-color] duration-150 hover:border-line-strong"
      >
        <Thumbnail
          src={src}
          alt={name}
          width={kept.width}
          height={kept.height}
          row={96}
          widest={288}
          onError={() => setFailed(true)}
        />
      </a>
      {lightbox}
    </>
  );
}

/** The images calls read, while the session keeps them: under a call's line, or under a run's while it is folded. */
function ReadImages({ calls, nested }: { calls: Tool[]; nested?: boolean }) {
  const session = useContext(SessionImages);
  const now = Date.now();
  const shown = calls.flatMap((t) =>
    (t.result?.images ?? []).flatMap((image, i) => {
      const kept = keptNow(image, now);
      return kept ? [{ kept, name: imageName(t.input, kept.media_type, i) }] : [];
    }),
  );
  if (!session || !shown.length) return null;
  return (
    <div className={cn("mt-0.5 mb-1.5 flex flex-wrap items-start gap-2", nested ? "ml-[22px]" : "ml-[34px]")}>
      {shown.map((s) => (
        <ImageThumb key={s.kept.id} kept={s.kept} name={s.name} session={session} />
      ))}
    </div>
  );
}

/** What the agent asked of a subagent: a line that opens into it. `call`: the key of the call that started it. */
function Prompt({ text, agent, call }: { text: string; agent: string; call: string }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  useRevealed(`prompt:${call}`, () => setOpen(true));
  if (!text.trim()) return null;
  return (
    <div>
      <OpenLine
        icon={
          <RailIcon className="text-ink-4 group-hover/line:text-ink-3">
            <MessageSquareText />
          </RailIcon>
        }
        open={open}
        onToggle={() => setOpen(!open)}
        controls={id}
      >
        <span className="shrink-0 text-ink-3 group-hover/line:text-ink-2">Prompt</span>
        {agent && <span className="min-w-0 truncate font-mono text-[12px] text-ink-4">{agent}</span>}
      </OpenLine>
      {open && (
        <div
          id={id}
          data-find={`prompt:${call}`}
          className="mt-1 mb-2 ml-[34px] max-h-[420px] animate-rise overflow-auto rounded-md border border-line bg-sunken px-3 py-2 text-[13px] leading-relaxed whitespace-pre-wrap wrap-anywhere text-ink-2"
        >
          {text}
        </div>
      )}
    </div>
  );
}

function Prose({ text, find }: { text: string; find: string }) {
  return (
    <div data-find={find} className="py-1.5 text-[13.5px] text-ink-2">
      <Markdown text={text} className="prose-note" />
    </div>
  );
}

/** How a subagent ended, and after how long. */
function Ended({ agent }: { agent?: Subagent }) {
  if (!agent?.ended) return null;
  const took = agent.durationMs ? duration(agent.durationMs) : "";
  const failed = agent.ended === "failed";
  const text =
    agent.ended === "completed"
      ? `Finished${took && ` in ${took}`}`
      : `${failed ? "Failed" : "Stopped"}${took && ` after ${took}`}`;
  return <div className={cn("py-1 text-[11.5px]", failed ? "text-danger" : "text-ink-4")}>{text}</div>;
}

/**
 * What a subagent was asked and what it did: its prose and its work, in
 * runs, as they come while it works, then its report.
 */
function SubagentDetails({ t, running, up }: { t: Tool; running: boolean; up: boolean }) {
  const steps = t.agent?.steps ?? [];
  const last = steps[steps.length - 1];
  const report = subagentReport(t);
  // From the background, its last words are its report.
  const reported = report && !(last?.kind === "prose" && last.text.trim() === report.trim());
  const waiting = running && !(last?.kind === "tool" && !last.result);
  return (
    <div className="flex flex-col">
      <Prompt text={str(t.input.prompt)} agent={str(t.input.subagent_type)} call={t.key} />
      <WorkList steps={steps} running={running} up={up} />
      {reported && <Prose text={report} find={`report:${t.key}`} />}
      {waiting && <div className="text-shimmer self-start py-1.5 text-[12.5px] text-ink-3">Working</div>}
      {t.result?.isError && (
        <div className="mt-1.5">
          <Output text={t.result.text} error />
        </div>
      )}
      <Ended agent={t.agent} />
    </div>
  );
}

/** A subagent's work: what it said, and its tool calls and thoughts in runs. */
function WorkList({ steps, running, up }: { steps: Step[]; running: boolean; up: boolean }) {
  const ps = parts(steps);
  return ps.map((p, n) => (
    <Unreadable key={p.key}>
      {p.kind === "run" ? (
        <Run steps={p.steps} running={running} active={running && n === ps.length - 1} up={up} />
      ) : p.item.kind === "tool" ? (
        <ToolRow t={p.item} running={running} up={up} />
      ) : (
        <Prose text={p.item.text} find={`prose:${p.item.key}`} />
      )}
    </Unreadable>
  ));
}

/**
 * What a call is about: a file (its name brighter than its directory, which gives way first), code or words.
 * `find`: what finding in the transcript knows it as.
 */
function TargetText({ target, find }: { target: Target; find: string }) {
  if (target.kind === "path") {
    return (
      <PathText
        data-find={find}
        path={target.text}
        className="font-mono text-[0.925em]"
        nameClassName="text-ink-3"
      />
    );
  }
  return (
    <span
      data-find={find}
      className={cn("min-w-0 truncate text-ink-3", target.kind === "code" && "font-mono text-[0.925em]")}
    >
      {target.text}
    </span>
  );
}

/** Lines added and taken out: "+12 −3", in color when there are any. */
function LinesChanged({ lines }: { lines: Lines }) {
  return (
    <span className="font-mono text-[11px]">
      <span className={cn(lines.added > 0 && "text-added/80")}>+{lines.added}</span>{" "}
      <span className={cn(lines.removed > 0 && "text-danger/80")}>−{lines.removed}</span>
    </span>
  );
}

/** What a line says about itself at its right, in order, with dots between. */
function Facts({ children }: { children: ReactNode[] }) {
  const shown = children.filter(Boolean);
  if (!shown.length) return null;
  return (
    <span className="flex items-center gap-1.5">
      {shown.map((c, i) => (
        <span key={i} className="flex items-center gap-1.5">
          {i > 0 && <span aria-hidden="true">·</span>}
          {c}
        </span>
      ))}
    </span>
  );
}

export const ToolRow = memo(function ToolRow({
  t,
  running,
  up = false,
  seconds: elapsed,
  open: shown,
  onToggle,
  nested,
}: {
  t: Tool;
  /** Whether the agent works on the turn this call is in, as far as the page knows. */
  running: boolean;
  /** Whether its Claude Code runs, as far as the page knows: subagents in the background work on after their turn. */
  up?: boolean;
  /** How long it has run, as Claude Code reports it while it does. */
  seconds?: number;
  /** Whether it is open, when the run it is in keeps that; `onToggle` gets its key. */
  open?: boolean;
  onToggle?: (key: string) => void;
  /** In a run: smaller, its icon bare. */
  nested?: boolean;
}) {
  const [own, setOwn] = useState(t.name === "TodoWrite");
  const open = shown ?? own;
  const id = useId();
  // Its own line, not one a run keeps open: finding opens it to a match in it.
  useRevealed(shown === undefined ? t.key : undefined, () => setOwn(true));
  const { verb, target } = describe(t.name, t.input, useContext(WorkDir));
  const agent = isSubagent(t);
  const error = !!t.result?.isError || t.agent?.ended === "failed";
  const pending = agent ? subagentRuns(t, running, up) : !t.result && running;
  const lines = changed(t);
  const ms = took(t);
  const command = t.name === "Bash" ? str(t.input.command) : "";
  // Work it left in the background, a subagent's aside, which says how it goes on its own.
  const task = useContext(CallTasks)?.get(t.key);
  const left = task && !agent ? task : undefined;
  return (
    <div>
      <OpenLine
        icon={
          <Tile nested={nested} error={error}>
            {pending ? <Busy className="size-3.5 text-accent" /> : toolIcon(t.name)}
          </Tile>
        }
        open={open}
        onToggle={onToggle ? () => onToggle(t.key) : () => setOwn(!open)}
        controls={id}
        nested={nested}
        error={error}
        // A command's line says what it is for; the command shows where the pointer rests.
        title={command && command !== verb ? command.slice(0, 500) : undefined}
        meta={
          <Facts>
            {[
              t.children > 0 &&
                `${t.children} ${t.children === 1 ? "step" : "steps"}${t.childLast ? ` · ${t.childLast}` : ""}`,
              lines && <LinesChanged lines={lines} />,
              left ? (
                <InBackground key="left" task={left} />
              ) : pending ? (
                elapsed !== undefined && elapsed > 2 && ranFor(elapsed)
              ) : (
                !agent && ms !== undefined && ms >= SLOW && duration(ms)
              ),
            ]}
          </Facts>
        }
      >
        <span
          data-find={target ? undefined : `line:${t.key}`}
          className={cn(target ? "shrink-0" : "min-w-0 truncate", pending && "text-shimmer")}
        >
          {verb}
        </span>
        {target && <TargetText target={target} find={`line:${t.key}`} />}
      </OpenLine>
      {!agent && <ReadImages calls={[t]} nested={nested} />}
      {open &&
        (agent ? (
          <Thread id={id} nested={nested} className="mt-0.5 mb-2 animate-rise">
            <SubagentDetails t={t} running={pending} up={up} />
          </Thread>
        ) : (
          <div id={id} className={cn("mt-1 mb-2 animate-rise", nested ? "ml-[22px]" : "ml-[34px]")}>
            <Details t={t} />
          </div>
        ))}
    </div>
  );
});

const none: ReadonlySet<string> = new Set();

/**
 * A run of the agent's work: tool calls and thoughts in a row. Two calls or
 * more fold into a line that says what they did and opens into them; while
 * the run goes on, its newest step shows under that line as it happens.
 * Steps the reader opens stay in view, open or not, until the run folds
 * again.
 */
export const Run = memo(
  function Run({
    steps,
    running,
    active,
    up = false,
    progress,
    timed = false,
  }: {
    steps: Work[];
    /** Whether the agent works on the turn the run is in, as far as the page knows. */
    running: boolean;
    /** The run goes on: it is the newest work of the turn the agent works on. */
    active: boolean;
    /** Whether Claude Code runs, as far as the page knows (for subagents in the background). */
    up?: boolean;
    /** How long its call in progress has run, as Claude Code reports it. */
    progress?: { id: string; seconds: number };
    /**
     * A run of the transcript's own, whose row has its first step's time (times.tsx): each step
     * after the first shows its own, beside its line.
     */
    timed?: boolean;
  }) {
    const [open, setOpen] = useState(false);
    const [shown, setShown] = useState(none);
    const [opened, setOpened] = useState(none);
    const id = useId();
    // Finding shows the steps it gets to on their own, and opens them for a match in what they open into.
    const keys = useMemo(() => steps.map((s) => s.key), [steps]);
    const wanted = useWanted(keys);
    useLayoutEffect(() => {
      const how = wanted.split(" ");
      const show = keys.filter((_, i) => how[i]);
      if (!show.length) return;
      const open = keys.filter((_, i) => how[i] === "open");
      const add = (more: string[]) => (set: ReadonlySet<string>) =>
        more.every((k) => set.has(k)) ? set : new Set([...set, ...more]);
      setShown(add(show));
      if (open.length) setOpened(add(open));
    }, [wanted, keys]);
    const toggle = useCallback((key: string) => {
      setOpened((o) => {
        const next = new Set(o);
        if (!next.delete(key)) next.add(key);
        return next;
      });
      setShown((s) => (s.has(key) ? s : new Set(s).add(key)));
    }, []);
    const tasks = useContext(CallTasks);
    const calls = callsIn(steps);
    const step = (s: Work, nested: boolean) => (
      <Unreadable key={s.key}>
        {s.kind === "tool" ? (
          <ToolRow
            t={s}
            running={running}
            up={up}
            seconds={progress?.id === s.id ? progress.seconds : undefined}
            open={opened.has(s.key)}
            onToggle={toggle}
            nested={nested}
          />
        ) : (
          <Thinking
            text={s.text}
            open={opened.has(s.key)}
            onToggle={() => toggle(s.key)}
            nested={nested}
            find={`thought:${s.key}`}
          />
        )}
      </Unreadable>
    );
    // When each step came, after the run's first, whose time the row has.
    const time = (s: Work, i: number, shown: Work[], line: "nested" | "step") => {
      const before = i > 0 ? shown[i - 1] : steps[0];
      return timed && s !== steps[0] ? (
        <RowTime
          ts={s.ts}
          lead={newMinute(s.ts, before?.ts)}
          day={newDay(s.ts, before?.ts) ? day(s.ts) : undefined}
          step={line}
        />
      ) : null;
    };
    // Folded, a run that goes on shows what it does now: its calls in
    // progress, or else its newest step.
    const pending = running ? calls.filter((t) => !t.result) : [];
    const now = active ? (pending.length ? pending : steps.slice(-1)) : [];
    const newest = new Set(now.map((s) => s.key));
    const visible = open ? steps : steps.filter((s) => shown.has(s.key) || newest.has(s.key));
    // The line after the run goes on from the last step it shows (times.tsx).
    const ends = useContext(RunEndsContext);
    const first = steps[0]?.key;
    const end = timed ? (calls.length < 2 ? steps : visible).at(-1)?.ts : undefined;
    useLayoutEffect(() => {
      if (ends && first) ends.set(first, end);
    }, [ends, first, end]);
    useLayoutEffect(() => () => void (ends && first && ends.set(first, undefined)), [ends, first]);
    // A call on its own is a line of its own.
    if (calls.length < 2)
      return steps.map((s, i) =>
        timed && i > 0 ? (
          <div key={s.key} className="time-scope relative">
            {time(s, i, steps, "step")}
            {step(s, false)}
          </div>
        ) : (
          step(s, false)
        ),
      );
    // Its line says what its calls did, and only while none has, what they do.
    const done = pending.length ? calls.filter((t) => !pending.includes(t)) : calls;
    const failed = calls.filter((t) => t.result?.isError).length;
    const left = calls.filter((t) => {
      const task = tasks?.get(t.key);
      return !!task && !task.ended && !isSubagent(t);
    }).length;
    const lines = changedIn(calls);
    const ms = runTook(steps);
    return (
      <div>
        <OpenLine
          icon={<Tile stacked>{toolIcon(calls[0]?.name ?? "")}</Tile>}
          open={open}
          onToggle={() => {
            setOpen(!open);
            if (open) {
              setShown(none);
              setOpened(none);
            }
          }}
          controls={id}
          meta={
            <Facts>
              {[
                lines && <LinesChanged lines={lines} />,
                failed > 0 && <span className="text-danger/80">{failed} failed</span>,
                // Folded, it says what its calls left running in the background.
                left > 0 && (
                  <span key="left" className="flex items-center gap-1.5 text-ink-3">
                    <span aria-hidden="true" className="size-1.5 animate-pulse-soft rounded-full bg-accent" />
                    {left} in the background
                  </span>
                ),
                !active && ms >= 1000 && duration(ms),
              ]}
            </Facts>
          }
          // What a run did is all its line says: it wraps rather than lose any of it.
          wrap={{
            text: done.length ? summary(done) : summary(pending, true),
            className: cn(active && "text-shimmer"),
          }}
        />
        {/* Folded, it shows the images its calls read: those of the steps it shows are under them. */}
        {!open && <ReadImages calls={calls.filter((t) => !visible.includes(t))} />}
        {visible.length > 0 && (
          <Thread id={id} className="mb-1">
            {visible.map((s, i) => (
              <div
                key={s.key}
                className={cn("step-in", timed && "time-scope relative")}
                style={{ "--i": i } as CSSProperties}
              >
                {time(s, i, visible, "nested")}
                {step(s, true)}
              </div>
            ))}
          </Thread>
        )}
      </div>
    );
  },
  (a, b) =>
    a.running === b.running &&
    a.active === b.active &&
    a.timed === b.timed &&
    a.up === b.up &&
    a.progress?.id === b.progress?.id &&
    a.progress?.seconds === b.progress?.seconds &&
    a.steps.length === b.steps.length &&
    a.steps.every((s, i) => s === b.steps[i]),
);
