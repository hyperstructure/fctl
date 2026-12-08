// A project's Autopilot tab (experimental): an agent that runs the project, or its whole workspace,
// on its own. Before it's on, the tab says what it does and offers directions to start from; once
// on, it's where people watch it work and steer it: where it stands, what it asks them (secrets
// too, typed in here and never into a transcript), their notes, its plan, the sessions it started
// and its log, all live while the tab is open.

import { useInfiniteQuery, useMutation, useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  ArrowRight,
  BookMarked,
  BookOpenCheck,
  Check,
  ChevronDown,
  CircleAlert,
  Clock,
  Ellipsis,
  FileCode,
  FileText,
  Flame,
  FlaskConical,
  FolderOpen,
  FolderPlus,
  Gauge,
  GitFork,
  KeyRound,
  ListChecks,
  MessageCircleQuestion,
  Network,
  NotebookPen,
  Pause,
  Pencil,
  Play,
  Plus,
  Power,
  RefreshCw,
  Repeat,
  Route,
  Send,
  Settings2,
  ShieldCheck,
  Sparkles,
  SquareTerminal,
  Undo2,
  UserRoundCheck,
  UsersRound,
  Waypoints,
  X,
  Zap,
} from "lucide-react";
import { type DragEvent, type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { Markdown } from "@/components/markdown";
import { asksToWake, PausedHint, sayHeard, WakeOrNot } from "@/components/project/paused-answer";
import { ProjectMark } from "@/components/project/project-icon";
import { AttachButton, DraftTray, DropHint, useAttachments } from "@/components/session/attachments";
import { ScheduleNamed } from "@/components/session/autopilot";
import { ON_RUNNER, useMoveOff } from "@/components/session/move-off";
import { runsOnWhenWoken } from "@/components/session/paused-pilot";
import {
  AutopilotIcon,
  Avatar,
  Banner,
  Button,
  CopyButton,
  Dialog,
  IconButton,
  Input,
  Menu,
  MenuItem,
  MenuSeparator,
  SecretInput,
  Select,
  type SelectOption,
  Skeleton,
  Spinner,
  StatusDot,
  statusLabel,
  Textarea,
  toast,
} from "@/components/ui";
import type * as G from "@/gen";
import { ApiFailure, api } from "@/lib/api";
import { dragHasFiles, filesFromPaste } from "@/lib/attachments";
import {
  atWork,
  CHECK_INS,
  CREW_MAX,
  checkInWords,
  DEFAULT_CHECK_IN,
  DEFAULT_CREW,
  DIRECTIONS,
  type DirectionIdea,
  defaultPowers,
  HANDOFF_CHOICES,
  type HandoffChoice,
  handoffChoice,
  handoffWords,
  hasPlaceholders,
  openAsks,
  POWERS,
  phase,
  planDone,
  runnerAway,
  wakeWords,
} from "@/lib/autopilot";
import { connectionIn } from "@/lib/claude";
import { cn } from "@/lib/cn";
import { MAX_TOKENS, MIN_TOKENS, parseTokens, tokensText, validWindow } from "@/lib/context";
import { ago, agoShort, agoShortWords, bytes, clock, day, num, stamp } from "@/lib/format";
import { EFFORTS, effortLabel, modelLabel, modelOffers } from "@/lib/models";
import { keys, queryClient, useMe, useProjects, useWorkspace } from "@/lib/queries";
import { planOf } from "@/lib/usage";

// ───────────────────────────── the tab ─────────────────────────────

/** What the tab shows: the autopilot once it is on or paused, else what putting it on does. */
export function AutopilotTab({ project }: { project: G.Project }) {
  const q = useAutopilot(project.id);
  const [engaging, setEngaging] = useState<Draft | null>(null);
  const a = q.data;
  if (q.isPending)
    return (
      <div className="flex flex-col gap-4">
        <Skeleton className="h-28 w-full rounded-2xl" />
        <Skeleton className="h-40 w-full rounded-2xl" />
      </div>
    );
  if (q.isError) return <Banner tone="error">The autopilot didn't load: {q.error.message}</Banner>;
  if (!a || a.state === "off") {
    if (engaging)
      return (
        <Engage
          project={project}
          draft={engaging}
          before={a ?? undefined}
          onCancel={() => setEngaging(null)}
          onDone={() => setEngaging(null)}
        />
      );
    return <Intro project={project} before={a ?? undefined} onStart={setEngaging} />;
  }
  return <Cockpit project={project} a={a} />;
}

/** The autopilot of `project` (id or slug), or null while it has none; polled while the tab shows it. */
export function useAutopilot(project: string, enabled = true) {
  return useQuery({
    queryKey: keys.autopilot(project),
    enabled,
    queryFn: () =>
      api.autopilot(project).catch((e) => {
        if (e instanceof ApiFailure && e.status === 404) return null;
        throw e;
      }),
    // While it works, what it does shows within seconds; resting, within a quarter minute.
    refetchInterval: (q) => {
      const a = q.state.data;
      if (!a || a.state === "off") return false;
      return atWork(a) ? 4_000 : 15_000;
    },
  });
}

function patched(a: G.Autopilot) {
  queryClient.setQueryData(keys.autopilot(a.project_id), a);
  queryClient.setQueryData(keys.autopilot(a.project_slug), a);
  void queryClient.invalidateQueries({ queryKey: keys.autopilotLog(a.project_id) });
  // Its tab's mark and count, in the project and the lists.
  void queryClient.invalidateQueries({ queryKey: ["project"] });
  void queryClient.invalidateQueries({ queryKey: keys.projects });
  void queryClient.invalidateQueries({ queryKey: keys.autopilotAsks });
}

function failed(e: unknown, what: string) {
  toast(`${what}: ${e instanceof Error ? e.message : "something went wrong"}`, "error");
}

/** "Experimental", beside the feature's name wherever it is introduced. */
export function ExperimentalPill({ className }: { className?: string }) {
  return (
    <span
      title="An experimental feature of fctl: it may change, and the autopilot acts on its own"
      className={cn(
        "inline-flex h-5 items-center gap-1 rounded-full border border-pink/30 bg-pink-soft px-2 text-[11px] font-medium text-pink",
        className,
      )}
    >
      <FlaskConical className="size-3" aria-hidden="true" />
      Experimental
    </span>
  );
}

/** The Claude plans the notice weighs an autopilot's appetite against, by `planOf`'s names. */
const PLANS: { plan: string; name: string; enough: boolean; words: string }[] = [
  { plan: "pro", name: "Pro", enough: false, words: "May hit the five-hour limit" },
  { plan: "max", name: "Max", enough: true, words: "Usually enough" },
  { plan: "Ultra", name: "Ultra", enough: true, words: "Usually enough" },
];

/**
 * That autopilots are token hungry: several sessions at once, kept going without anyone, drain a
 * Claude plan's usage fast, so a fresh build can hit Pro's five-hour limit, where Max and Ultra
 * usually keep up. Beside the workspace's switch and in the tab's intro, before anyone puts one
 * on; the plan of the connection the reader's sessions in `workspace` run on (`connectionIn`) is
 * marked as theirs. `null` while the workspace loads, which marks none until it's known.
 */
export function TokenHungry({
  workspace,
  className,
}: {
  workspace: Pick<G.Workspace, "claude"> | null | undefined;
  className?: string;
}) {
  const me = useMe().data;
  const credential = workspace === null ? undefined : connectionIn(me, workspace);
  const yours = credential && planOf(credential);
  return (
    <aside
      aria-label="Autopilots are token hungry"
      className={cn(
        "rounded-xl border border-amber/30 bg-surface bg-[linear-gradient(to_bottom,var(--c-amber-soft),transparent_60%)] px-4 py-3.5",
        className,
      )}
    >
      <p className="flex items-center gap-2 text-[13.5px] font-medium text-amber">
        <Flame className="size-4 shrink-0" aria-hidden="true" />
        Autopilots are token hungry
      </p>
      <p className="mt-1.5 text-[13px] leading-relaxed text-pretty text-ink-3">
        An autopilot runs several sessions at once and keeps them going on its own, so it can drain a Claude
        plan's usage quickly. On a fresh build at full speed, those sessions may hit the plan's ceiling and
        pause there until the limit resets.
      </p>
      {/* Each plan as wide as its words: where they don't fit on a line, a plan moves to the next one whole. */}
      <ul className="mt-3 flex flex-wrap gap-x-8 gap-y-3 border-t border-amber/20 pt-3">
        {PLANS.map((p) => (
          <li key={p.plan} className="flex flex-col items-start gap-y-0.5 text-[12.5px]">
            <span className="flex items-center gap-2 font-medium text-ink">
              Claude {p.name}
              {yours === p.plan && (
                <span className="rounded-full bg-raised px-1.5 text-[10.5px] leading-[17px] font-normal text-ink-2 shadow-[inset_0_0_0_1px_var(--c-line)]">
                  Your plan
                </span>
              )}
            </span>
            <span className={cn("flex items-center gap-1.5", p.enough ? "text-ink-3" : "text-amber")}>
              {p.enough ? (
                <Check className="size-3.5 shrink-0" aria-hidden="true" />
              ) : (
                <Gauge className="size-3.5 shrink-0" aria-hidden="true" />
              )}
              {p.words}
            </span>
          </li>
        ))}
      </ul>
    </aside>
  );
}

/** Its mark in a tile, lit while it works. */
export function AutopilotTile({
  live,
  size = 40,
  className,
}: {
  live?: boolean;
  size?: number;
  className?: string;
}) {
  return (
    <span
      aria-hidden="true"
      style={{ width: size, height: size }}
      className={cn(
        "relative flex shrink-0 items-center justify-center rounded-xl bg-raised text-ink shadow-[inset_0_0_0_1px_var(--c-line)]",
        live && "shadow-[inset_0_0_0_1px_var(--c-line),0_0_0_4px_var(--c-accent-soft)]",
        className,
      )}
    >
      <AutopilotIcon live={live} className={size >= 36 ? "size-5" : "size-4"} />
    </span>
  );
}

// ───────────────────────────── before it's on ─────────────────────────────

/** What a form to put a project on autopilot starts from. */
interface Draft {
  direction?: string;
}

const POINTS: { key: string; icon: ReactNode; text: (crew: number, every: string) => ReactNode }[] = [
  {
    key: "plans",
    icon: <ListChecks />,
    text: (crew) => (
      <>
        <span className="text-ink">Plans and delegates.</span> The autopilot keeps a plan and starts up to{" "}
        {crew} sessions at a time to work through it. It merges each session's pull request once checks pass,
        so the next one builds on it.
      </>
    ),
  },
  {
    key: "sets-up",
    icon: <Settings2 />,
    text: () => (
      <>
        <span className="text-ink">Sets up what the work needs.</span> The project's settings, repositories,
        schedules and secrets, as far as you let the autopilot.
      </>
    ),
  },
  {
    key: "keeps-going",
    icon: <Repeat />,
    text: (_, every) => (
      <>
        <span className="text-ink">Keeps going.</span> The autopilot wakes when a session it started finishes
        or when you steer it, and {every} at least. If the autopilot's own session stops, it starts a fresh
        one.
      </>
    ),
  },
  {
    key: "asks",
    icon: <MessageCircleQuestion />,
    text: () => (
      <>
        <span className="text-ink">Asks without waiting.</span> Decisions and credentials come to you here
        while the autopilot works on what it can. Secrets go into the project's secrets, never into a
        transcript.
      </>
    ),
  },
];

function Intro({
  project,
  before,
  onStart,
}: {
  project: G.Project;
  before?: G.Autopilot;
  onStart: (d: Draft) => void;
}) {
  const can = project.role === "owner" || project.role === "maintainer";
  const allowed = project.autopilot?.allowed ?? false;
  const workspace = project.workspace?.name ?? "The workspace";
  const space = useWorkspace(project.workspace?.id);
  return (
    <div className="flex animate-rise flex-col gap-12 py-2">
      <div className="grid items-center gap-x-12 gap-y-10 md:grid-cols-[minmax(0,1fr)_300px]">
        <div>
          <ExperimentalPill />
          <h2 className="mt-4 font-display text-[28px] leading-[1.15] font-medium tracking-[-0.018em] text-ink">
            A project that runs itself
          </h2>
          <p className="mt-3 max-w-xl text-[15px] leading-relaxed text-ink-3">
            Give {project.name} a direction, and the autopilot, an agent, takes it from there: it plans the
            work, starts sessions to do it, and sets up what they need. The autopilot acts as you, on your
            Claude subscription, and asks you when only a person can decide.
          </p>
          <ul className="mt-6 flex max-w-xl flex-col gap-3">
            {POINTS.map((p) => (
              <li key={p.key} className="flex gap-3 text-[13.5px] leading-relaxed text-ink-2">
                <span aria-hidden="true" className="mt-[3px] shrink-0 text-ink-3 [&_svg]:size-4">
                  {p.icon}
                </span>
                <span className="min-w-0">{p.text(DEFAULT_CREW, checkInWords(DEFAULT_CHECK_IN))}</span>
              </li>
            ))}
          </ul>
          <TokenHungry
            workspace={project.workspace ? (space.data ?? null) : undefined}
            className="mt-7 max-w-xl"
          />
        </div>
        {/* On a phone the directions below say it, and come sooner. */}
        <div className="max-sm:hidden">
          <Preview />
        </div>
      </div>
      {!allowed ? (
        <Banner tone="info">
          {workspace}'s admins let projects have autopilots in the workspace's settings, where autopilots are
          an experimental feature.
          {project.workspace && (
            <>
              {" "}
              <Link
                to="/w/$slug"
                params={{ slug: project.workspace.slug }}
                search={{ tab: "settings" }}
                className="underline underline-offset-2"
              >
                Workspace settings
              </Link>
            </>
          )}
        </Banner>
      ) : !can ? (
        <p className="text-[13px] text-ink-4">
          The project's maintainers and owners put the project on autopilot, on their own Claude subscription.
        </p>
      ) : (
        <section aria-labelledby="directions-heading">
          <div className="mb-3 flex flex-wrap items-end justify-between gap-3">
            <div>
              <h3 id="directions-heading" className="text-[14px] font-semibold text-ink">
                {before ? "Put the project on autopilot again" : "Start from a direction"}
              </h3>
              {before && (
                <p className="mt-1 text-[12.5px] text-ink-3">
                  The autopilot keeps the direction, notes, plan and log it had, and what it still asks:
                  change the direction as you put the project back on autopilot.
                </p>
              )}
            </div>
            <Button
              size="sm"
              variant={before ? "primary" : "secondary"}
              icon={before ? <Play className="size-3.5" /> : <Plus className="size-3.5" />}
              onClick={() => onStart({ direction: before?.direction })}
            >
              {before ? "Put on autopilot again…" : "Write your own"}
            </Button>
          </div>
          <ul className="border-t border-line">
            {DIRECTIONS.map((d) => (
              <li key={d.key}>
                <button
                  type="button"
                  onClick={() => onStart({ direction: d.direction })}
                  className="group flex w-full items-center gap-3.5 border-b border-line px-3 py-3 text-left transition-colors hover:bg-hover/40 focus-visible:bg-hover/40 focus-visible:outline-none"
                >
                  <span
                    aria-hidden="true"
                    className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-raised text-ink-2 shadow-[inset_0_0_0_1px_var(--c-line)] [&_svg]:size-4"
                  >
                    {IDEA_ICONS[d.key]}
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="block text-[14px] text-ink">{d.name}</span>
                    <span className="mt-0.5 block text-[12.5px] leading-snug text-ink-3">{d.line}</span>
                  </span>
                  <ArrowRight className="size-3.5 shrink-0 text-ink-4 transition-transform duration-200 group-hover:translate-x-0.5" />
                </button>
              </li>
            ))}
          </ul>
          <p className="mt-4 max-w-2xl text-[12.5px] leading-relaxed text-ink-4">
            Experimental: the autopilot acts on its own with a maintainer's permissions in {project.name}, on
            your subscription. Watch what it does here, and pause it or take the project off autopilot at any
            time.
          </p>
        </section>
      )}
    </div>
  );
}

const IDEA_ICONS: Record<string, ReactNode> = {
  build: <Sparkles />,
  healthy: <ShieldCheck />,
  issues: <BookOpenCheck />,
  polish: <Waypoints />,
};

/** What an autopilot looks like at work: its state, its plan and the sessions it runs, small and made up. */
function Preview() {
  return (
    <div aria-hidden="true" className="relative select-none max-md:max-w-sm">
      <div className="overflow-hidden rounded-xl border border-line bg-surface shadow-[0_18px_50px_-24px_rgb(0_0_0/0.35)]">
        <div className="flex items-center gap-2.5 border-b border-line px-3.5 py-3">
          <AutopilotTile live size={28} className="rounded-lg" />
          <div className="min-w-0">
            <p className="text-[13px] font-medium text-ink">At work</p>
            <p className="text-[11.5px] text-ink-3">Checks in every hour</p>
          </div>
        </div>
        <ul className="flex flex-col gap-1.5 px-3.5 py-3 text-[12px]">
          {[
            ["Contacts and companies", true],
            ["Pipeline board", false],
            ["Import from CSV", false],
          ].map(([item, done]) => (
            <li key={String(item)} className="flex items-center gap-2">
              <span
                className={cn(
                  "flex size-3.5 items-center justify-center rounded-[4px] border",
                  done ? "border-accent bg-accent text-highlight-ink" : "border-line-strong",
                )}
              >
                {done && <Check className="size-2.5" strokeWidth={3} />}
              </span>
              <span className={done ? "text-ink-4 line-through" : "text-ink-2"}>{item}</span>
            </li>
          ))}
        </ul>
      </div>
      <div className="mt-3 flex flex-col gap-1.5 rounded-xl border border-line bg-surface px-3.5 py-2.5 text-[12px] shadow-[0_18px_50px_-30px_rgb(0_0_0/0.35)]">
        {(
          [
            ["#12", "Pipeline board with drag and drop", "running"],
            ["#11", "Contacts and companies", "stopped"],
          ] as const
        ).map(([n, title, status]) => (
          <div key={n} className="flex items-center gap-2">
            <StatusDot status={status} />
            <span className="font-mono text-ink-4">{n}</span>
            <span className="min-w-0 flex-1 truncate text-ink-2">{title}</span>
          </div>
        ))}
      </div>
      <div className="mt-3 rounded-xl border border-blue/30 bg-surface bg-[linear-gradient(to_bottom,var(--c-blue-soft),transparent_80%)] px-3.5 py-2.5 text-[12px] shadow-[0_18px_50px_-30px_rgb(0_0_0/0.35)]">
        <p className="flex items-center gap-1.5 font-medium text-blue">
          <KeyRound className="size-3" />
          The autopilot needs a secret
        </p>
        <p className="mt-1 text-ink-3">
          <span className="font-mono text-ink-2">CLOUDFLARE_API_TOKEN</span> to deploy from CI
        </p>
      </div>
    </div>
  );
}

// ───────────────────────────── putting it on ─────────────────────────────

/** The form that puts the project on autopilot. */
function Engage({
  project,
  draft,
  before,
  onCancel,
  onDone,
}: {
  project: G.Project;
  draft: Draft;
  before?: G.Autopilot;
  onCancel: () => void;
  onDone: () => void;
}) {
  const workspace = useWorkspace(project.workspace?.id);
  const admin = workspace.data?.role === "owner" || workspace.data?.role === "admin";
  const taken = workspace.data?.autopilot && workspace.data.autopilot.project_id !== project.id;
  const [direction, setDirection] = useState(draft.direction ?? "");
  const [scope, setScope] = useState<G.AutopilotScope>(before?.scope ?? "project");
  const [powers, setPowers] = useState<G.AutopilotPower[]>(before?.powers ?? defaultPowers("project"));
  const [checkIn, setCheckIn] = useState(before?.check_in_minutes ?? DEFAULT_CHECK_IN);
  const [crew, setCrew] = useState(before?.crew_max ?? DEFAULT_CREW);
  const [model, setModel] = useState(before?.model ?? "");
  const [effort, setEffort] = useState(before?.effort ?? "");
  const text = useRef<HTMLTextAreaElement>(null);
  const form = useRef<HTMLFormElement>(null);
  useEffect(() => {
    form.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
    text.current?.focus();
  }, []);
  // A workspace's autopilot may create projects; a project's may not.
  useEffect(() => {
    setPowers((p) =>
      scope === "workspace"
        ? p.includes("projects")
          ? p
          : [...p, "projects"]
        : p.filter((x) => x !== "projects"),
    );
  }, [scope]);
  const put = useMutation({
    mutationFn: () =>
      api.putAutopilot(project.id, {
        direction,
        scope,
        powers,
        check_in_minutes: checkIn,
        crew_max: crew,
        model: model || "default",
        effort: effort || "default",
      }),
    onSuccess: (a) => {
      patched(a);
      toast(`${project.name} is on autopilot, which wakes now`);
      onDone();
    },
    onError: (e) => failed(e, "The autopilot isn't on"),
  });
  const placeholders = hasPlaceholders(direction);
  const empty = !direction.trim();
  return (
    <form
      ref={form}
      onSubmit={(e) => {
        e.preventDefault();
        if (!empty) put.mutate();
      }}
      className="animate-rise scroll-mt-6 rounded-2xl border border-line-strong bg-surface shadow-[0_24px_60px_-30px_rgb(0_0_0/0.4)]"
    >
      <div className="flex items-start gap-3.5 border-b border-line px-5 py-4">
        <AutopilotTile size={36} />
        <div className="min-w-0 flex-1">
          <h2 className="flex flex-wrap items-center gap-2 text-[16px] font-semibold text-ink">
            Put {project.name} on autopilot
            <ExperimentalPill />
          </h2>
          <p className="mt-0.5 text-[13px] text-ink-3">
            Say where to take {project.name}. You can change the direction, and steer the autopilot with
            notes, at any time.
          </p>
        </div>
        <IconButton type="button" label="Cancel" onClick={onCancel}>
          <X className="size-4" />
        </IconButton>
      </div>
      <div className="flex flex-col gap-7 px-5 py-5">
        <div>
          <div className="mb-2 flex flex-wrap items-center gap-1.5">
            <span className="mr-1 text-[12.5px] text-ink-4">Start from</span>
            {DIRECTIONS.map((d: DirectionIdea) => (
              <button
                key={d.key}
                type="button"
                onClick={() => {
                  setDirection(d.direction);
                  text.current?.focus();
                }}
                className={cn(
                  "inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-[12.5px] transition-colors [&_svg]:size-3.5",
                  direction === d.direction
                    ? "border-ink-4 bg-raised text-ink"
                    : "border-line text-ink-3 hover:border-line-strong hover:text-ink",
                )}
              >
                {IDEA_ICONS[d.key]}
                {d.name}
              </button>
            ))}
          </div>
          <label htmlFor="autopilot-direction" className="sr-only">
            Where the autopilot should take {project.name}
          </label>
          <Textarea
            id="autopilot-direction"
            ref={text}
            value={direction}
            onChange={(e) => setDirection(e.target.value)}
            minRows={7}
            maxRows={22}
            placeholder={`Where should the autopilot take ${project.name}? What to build or reach, for whom, and what to leave alone.`}
            className="font-[inherit] text-[14px]"
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && !empty) {
                e.preventDefault();
                put.mutate();
              }
            }}
          />
          <p className={cn("mt-1.5 text-[12.5px]", placeholders ? "text-amber" : "text-ink-4")}>
            {placeholders
              ? "Fill in the parts in brackets: they're what makes the direction this project's."
              : "Markdown. The more the autopilot knows of why, the better it decides what you didn't say."}
          </p>
        </div>
        {before?.scope === "workspace" && (
          <p className="text-[12.5px] text-ink-3">
            The autopilot ran all of {workspace.data?.name ?? "the workspace"} before, and what it kept
            reaches every project, so it still runs the whole workspace.
          </p>
        )}
        {admin && !taken && before?.scope !== "workspace" && (
          <fieldset>
            <legend className="mb-2 text-[12.5px] font-medium text-ink-2">What the autopilot runs</legend>
            <div className="grid gap-2 sm:grid-cols-2">
              {(
                [
                  [
                    "project",
                    `${project.name}`,
                    "Works in this project's sessions, settings and repositories.",
                  ],
                  [
                    "workspace",
                    `All of ${workspace.data?.name ?? "the workspace"}`,
                    "Every project of the workspace, from this one: the autopilot starts sessions in any of them and creates new projects.",
                  ],
                ] as const
              ).map(([value, label, line]) => (
                <label
                  key={value}
                  className={cn(
                    "flex cursor-pointer items-start gap-3 rounded-xl border px-3.5 py-3 transition-colors",
                    scope === value ? "border-ink-4 bg-raised" : "border-line hover:border-line-strong",
                  )}
                >
                  <input
                    type="radio"
                    name="autopilot-scope"
                    value={value}
                    checked={scope === value}
                    onChange={() => setScope(value)}
                    className="mt-1 accent-[var(--c-ink)]"
                  />
                  <span className="min-w-0">
                    <span className="block text-[13.5px] text-ink">{label}</span>
                    <span className="mt-0.5 block text-[12.5px] leading-snug text-ink-3">{line}</span>
                  </span>
                </label>
              ))}
            </div>
          </fieldset>
        )}
        <PowersField scope={scope} powers={powers} onChange={setPowers} />
        <div className="grid gap-5 sm:grid-cols-2">
          <RhythmFields checkIn={checkIn} setCheckIn={setCheckIn} crew={crew} setCrew={setCrew} />
        </div>
        <ModelFields
          project={project}
          model={model}
          setModel={setModel}
          effort={effort}
          setEffort={setEffort}
        />
      </div>
      <div className="flex flex-wrap items-center justify-end gap-x-4 gap-y-3 border-t border-line px-5 py-3.5">
        <p className="mr-auto max-w-md text-[12.5px] leading-snug text-ink-3">
          The autopilot runs on your Claude subscription and acts as you
          {scope === "workspace" ? " in every project" : ""}: its own sessions and those it starts.
        </p>
        <Button type="button" variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
        <Button
          type="submit"
          variant="primary"
          loading={put.isPending}
          disabled={empty}
          icon={<AutopilotIcon className="size-4" />}
        >
          Put on autopilot
        </Button>
      </div>
    </form>
  );
}

/** What it may do besides starting and steering sessions, which it always does. */
function PowersField({
  scope,
  powers,
  onChange,
}: {
  scope: G.AutopilotScope;
  powers: G.AutopilotPower[];
  onChange: (p: G.AutopilotPower[]) => void;
}) {
  const shown = POWERS.filter((p) => scope === "workspace" || !p.workspace);
  return (
    <fieldset>
      <legend className="mb-2 text-[12.5px] font-medium text-ink-2">What the autopilot may do</legend>
      <ul className="overflow-hidden rounded-xl border border-line">
        <li className="flex items-start gap-3 bg-sunken/40 px-3.5 py-2.5">
          <input type="checkbox" checked disabled className="mt-1" aria-describedby="power-sessions" />
          <span className="min-w-0">
            <span className="block text-[13.5px] text-ink">Start and steer sessions</span>
            <span id="power-sessions" className="mt-0.5 block text-[12.5px] leading-snug text-ink-3">
              Always: the autopilot works through them, up to as many at once as you allow, and messages,
              stops and resumes those it started.
            </span>
          </span>
        </li>
        {shown.map((p) => {
          const on = powers.includes(p.power);
          const id = `power-${p.power}`;
          return (
            <li key={p.power} className="border-t border-line">
              <label
                htmlFor={id}
                className="flex cursor-pointer items-start gap-3 px-3.5 py-2.5 hover:bg-hover/30"
              >
                <input
                  id={id}
                  type="checkbox"
                  checked={on}
                  onChange={() => onChange(on ? powers.filter((x) => x !== p.power) : [...powers, p.power])}
                  className="mt-1 accent-[var(--c-ink)]"
                />
                <span className="min-w-0">
                  <span className="block text-[13.5px] text-ink">{p.label}</span>
                  <span className="mt-0.5 block text-[12.5px] leading-snug text-ink-3">{p.line}</span>
                </span>
              </label>
            </li>
          );
        })}
      </ul>
      <p className="mt-1.5 text-[12.5px] text-ink-4">
        Never: people and their roles, access tokens, runners, GitHub accounts, deleting projects.
      </p>
    </fieldset>
  );
}

function RhythmFields({
  checkIn,
  setCheckIn,
  crew,
  setCrew,
}: {
  checkIn: number;
  setCheckIn: (n: number) => void;
  crew: number;
  setCrew: (n: number) => void;
}) {
  const checkIns: SelectOption[] = CHECK_INS.map((c) => ({ value: String(c.minutes), label: c.label }));
  const crews: SelectOption[] = Array.from({ length: CREW_MAX }, (_, i) => ({
    value: String(i + 1),
    label: i === 0 ? "1 session at a time" : `${i + 1} sessions at once`,
  }));
  return (
    <>
      <div className="flex flex-col gap-1.5">
        <span className="text-[12.5px] font-medium text-ink-2">The autopilot checks in</span>
        <Select
          aria-label="How often the autopilot checks in"
          value={String(checkIn)}
          options={checkIns}
          onChange={(v) => setCheckIn(Number(v))}
        />
        <span className="text-[12.5px] text-ink-4">
          At least: the autopilot wakes sooner when something needs it.
        </span>
      </div>
      <div className="flex flex-col gap-1.5">
        <span className="text-[12.5px] font-medium text-ink-2">The autopilot runs</span>
        <Select
          aria-label="How many sessions the autopilot runs at once"
          value={String(crew)}
          options={crews}
          onChange={(v) => setCrew(Number(v))}
        />
        <span className="text-[12.5px] text-ink-4">Each on your subscription and a runner's slot.</span>
      </div>
    </>
  );
}

function ModelFields({
  project,
  model,
  setModel,
  effort,
  setEffort,
}: {
  project: G.Project;
  model: string;
  setModel: (m: string) => void;
  effort: string;
  setEffort: (e: string) => void;
}) {
  const own = project.settings.model ?? "";
  const models: SelectOption[] = [
    { value: "", label: `The project's (${modelLabel(own)})` },
    ...modelOffers(project, model)
      .filter((o) => o.value)
      .map((o) => ({ value: o.value, label: o.label })),
  ];
  const ownEffort = project.settings.effort ?? "";
  const efforts: SelectOption[] = [
    { value: "", label: `The project's (${effortLabel(ownEffort)})` },
    ...EFFORTS.map((e) => ({ value: e.value, label: e.label })),
  ];
  return (
    <div>
      <span className="mb-1.5 block text-[12.5px] font-medium text-ink-2">
        The autopilot's own sessions think with
      </span>
      <div className="grid gap-2 sm:grid-cols-2">
        <Select aria-label="The autopilot's model" value={model} options={models} onChange={setModel} />
        <Select
          aria-label="The autopilot's effort level"
          value={effort}
          options={efforts}
          onChange={setEffort}
        />
      </div>
      <p className="mt-1.5 text-[12.5px] text-ink-4">
        Planning and steering take judgment: the most capable model at high effort serves the autopilot well.
        The sessions it starts choose their own.
      </p>
    </div>
  );
}

// ───────────────────────────── on ─────────────────────────────

function Cockpit({ project, a }: { project: G.Project; a: G.Autopilot }) {
  const asks = openAsks(a);
  const can = a.can.steer;
  // A workspace's autopilot works across the workspace: what it does is its admins' to see.
  if (!a.can.read)
    return (
      <div className="flex animate-rise flex-col gap-6">
        <Header project={project} a={a} />
        <div className="grid gap-x-8 gap-y-6 md:grid-cols-[minmax(0,1fr)_288px]">
          <Card title="What the autopilot does" icon={<ShieldCheck />}>
            <p className="text-[13.5px] leading-relaxed text-ink-3">
              The autopilot works across {project.workspace?.name ?? "the workspace"}, in projects you may not
              see, so its plan, files, sessions, asks and log are for the workspace's admins, who steer it.
              The sessions it starts in your projects show there, with the autopilot's mark.
            </p>
          </Card>
          <Rules a={a} project={project} />
        </div>
      </div>
    );
  return (
    <div className="flex animate-rise flex-col gap-6">
      <Header project={project} a={a} />
      {asks.length > 0 && (
        <section aria-labelledby="asks-heading" className="flex flex-col gap-3">
          <h2 id="asks-heading" className="flex items-center gap-2 text-[14px] font-semibold text-ink">
            The autopilot asks you
            <span className="inline-flex h-[18px] min-w-[18px] items-center justify-center rounded-full bg-blue px-1.5 text-[10.5px] font-semibold text-white tabular-nums">
              {asks.length}
            </span>
          </h2>
          {asks.map((ask) => (
            <AskCard key={ask.id} a={a} ask={ask} />
          ))}
        </section>
      )}
      {can && a.state !== "off" && <Steer a={a} />}
      <div className="grid gap-x-8 gap-y-6 md:grid-cols-[minmax(0,1fr)_288px]">
        <div className="flex min-w-0 flex-col gap-6 max-md:order-2">
          <Log a={a} />
        </div>
        <aside
          className="flex min-w-0 flex-col gap-4 max-md:order-1"
          aria-label="The autopilot's direction, plan, files and sessions"
        >
          <Direction a={a} />
          <Plan a={a} />
          <Files a={a} />
          <Crew a={a} />
          <Rules a={a} project={project} />
        </aside>
      </div>
    </div>
  );
}

/** Each phase's tone: its word, its dot, the wash from the card's corner and the card's border. */
export const TONES: Record<
  "accent" | "blue" | "pink" | "ink",
  { word: string; dot: string; glow: string; border: string }
> = {
  accent: {
    word: "text-accent",
    dot: "bg-accent",
    glow: "bg-[radial-gradient(120%_140%_at_0%_0%,var(--c-accent-soft),transparent_60%)]",
    border: "border-line-strong",
  },
  blue: {
    word: "text-blue",
    dot: "bg-blue",
    glow: "bg-[radial-gradient(120%_140%_at_0%_0%,var(--c-blue-soft),transparent_60%)]",
    border: "border-line",
  },
  pink: {
    word: "text-pink",
    dot: "bg-pink",
    glow: "bg-[radial-gradient(120%_140%_at_0%_0%,var(--c-pink-soft),transparent_60%)]",
    border: "border-pink/25",
  },
  ink: { word: "text-ink-3", dot: "bg-ink-4", glow: "", border: "border-line" },
};

/** Where it stands, and what people do with it from here. */
function Header({ project, a }: { project: G.Project; a: G.Autopilot }) {
  const now = useNow(15_000);
  const p = phase(a, now);
  const tone = TONES[p.tone];
  const live = atWork(a);
  const [off, setOff] = useState(false);
  const [settings, setSettings] = useState(false);
  const [taking, setTaking] = useState(false);
  const me = useMe().data;
  const mine = !!me && a.owner?.id === me.user.id;
  const { fresh } = useMoves(a);
  const moveOff = useMoveOff(a.session?.id ?? "");
  return (
    <section
      aria-label="Where the autopilot stands"
      // Nothing clips the card, so that its ⋯ menu reaches past its foot; its glow and problem strip round
      // their own corners (its radius less its border).
      className={cn("relative rounded-2xl border bg-surface", tone.border)}
    >
      <div
        aria-hidden="true"
        className={cn("pointer-events-none absolute inset-0 rounded-[15px]", tone.glow)}
      />
      <div className="relative flex flex-wrap items-start gap-x-4 gap-y-4 px-5 py-4.5">
        {/* On a phone its mark sits beside its name, rather than in a row of its own. */}
        <AutopilotTile live={live} size={44} className="max-sm:hidden" />
        <div className="min-w-[min(100%,16rem)] flex-1">
          <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
            <AutopilotTile live={live} size={28} className="rounded-lg sm:hidden" />
            <h2 className="text-[15px] font-semibold text-ink">
              {a.scope === "workspace"
                ? `${project.workspace?.name ?? "The workspace"}'s autopilot`
                : "Autopilot"}
            </h2>
            <ExperimentalPill />
          </div>
          <p aria-live="polite" className="mt-1.5 flex items-start gap-2 text-[14px] leading-snug">
            <span className="relative mt-[6px] inline-flex size-2 shrink-0">
              {live && (
                <span
                  className={cn(
                    "absolute inset-0 animate-ping rounded-full opacity-60 [animation-duration:2s]",
                    tone.dot,
                  )}
                />
              )}
              <span className={cn("relative inline-flex size-2 rounded-full", tone.dot)} />
            </span>
            <span className="min-w-0">
              <span className={cn("font-medium", tone.word)}>{p.word}</span>
              <span className="text-ink-3"> · {p.line}</span>
            </span>
          </p>
          <p className="mt-2 text-[12.5px] text-ink-4">
            {a.owner
              ? `On ${a.owner.id === me?.user.id ? "your" : `${a.owner.name}'s`} Claude subscription`
              : "The autopilot's owner is gone"}
            {" · "}
            {a.check_ins === 1 ? "1 check-in" : `${a.check_ins} check-ins`}
            {a.woken_at ? `, the last ${ago(a.woken_at, now)}` : ""}
            {/* A workspace's autopilot's own session is its admins', who steer it. */}
            {a.session && (a.scope === "project" || a.can.steer) && (
              <>
                {" · "}
                <Link
                  to="/s/$id"
                  params={{ id: a.session.id }}
                  className="text-ink-3 underline-offset-2 hover:text-ink hover:underline"
                >
                  Autopilot session #{a.session.number}
                </Link>
              </>
            )}
          </p>
        </div>
        {a.can.steer && (
          <div className="flex shrink-0 items-center gap-1.5">
            <MoveButtons a={a} />
            <Menu
              trigger={(toggle, open) => (
                <IconButton label="More" aria-expanded={open} onClick={toggle}>
                  <Ellipsis className="size-4" />
                </IconButton>
              )}
            >
              {(close) => (
                <>
                  <MenuItem
                    icon={<Settings2 />}
                    onClick={() => {
                      close();
                      setSettings(true);
                    }}
                  >
                    Change how the autopilot works…
                  </MenuItem>
                  {!mine && me && (
                    <MenuItem
                      icon={<UserRoundCheck />}
                      onClick={() => {
                        close();
                        setTaking(true);
                      }}
                    >
                      Run autopilot on your subscription…
                    </MenuItem>
                  )}
                  {a.session && (
                    <MenuItem icon={<SquareTerminal />} link={{ href: `/s/${a.session.id}` }} onClick={close}>
                      Watch the autopilot's session
                    </MenuItem>
                  )}
                  {a.state === "on" && a.session && (
                    <MenuItem
                      icon={<RefreshCw />}
                      onClick={() => {
                        close();
                        fresh.mutate();
                      }}
                    >
                      Hand off to a fresh session
                    </MenuItem>
                  )}
                  {a.session?.runner && ON_RUNNER.has(a.session.status) && (
                    <MenuItem
                      icon={<Route />}
                      onClick={() => {
                        close();
                        moveOff.mutate();
                      }}
                    >
                      Move the autopilot's session to another runner
                    </MenuItem>
                  )}
                  <MenuSeparator />
                  <MenuItem
                    danger
                    icon={<Power />}
                    onClick={() => {
                      close();
                      setOff(true);
                    }}
                  >
                    Take off autopilot…
                  </MenuItem>
                </>
              )}
            </Menu>
          </div>
        )}
      </div>
      {a.problem && (
        <div className="relative flex items-start gap-2 rounded-b-[15px] border-t border-amber/25 bg-amber-soft px-5 py-2.5 text-[12.5px] text-ink-2">
          <CircleAlert className="mt-0.5 size-3.5 shrink-0 text-amber" aria-hidden="true" />
          {a.problem}
        </div>
      )}
      <OffDialog a={a} project={project} open={off} onClose={() => setOff(false)} />
      <SettingsDialog a={a} project={project} open={settings} onClose={() => setSettings(false)} />
      <TakeOverDialog a={a} project={project} open={taking} onClose={() => setTaking(false)} />
    </section>
  );
}

/**
 * What people do with it from where it stands: wake it (in a fresh session too) or pause it while it's on,
 * resume it once paused.
 */
export function useMoves(a: G.Autopilot) {
  const me = useMe().data;
  const mine = !!me && a.owner?.id === me.user.id;
  const wake = useMutation({
    mutationFn: () => api.wakeAutopilot(a.project_id),
    onSuccess: (x) => {
      patched(x);
      toast("The autopilot wakes now");
    },
    onError: (e) => failed(e, "The autopilot didn't wake"),
  });
  // Its session at work finishes its turn first.
  const fresh = useMutation({
    mutationFn: () => api.wakeAutopilot(a.project_id, { fresh: true }),
    onSuccess: (x) => {
      patched(x);
      toast(
        runnerAway(x)
          ? "A fresh session takes over on another runner as soon as one would run it"
          : atWork(x)
            ? "A fresh session takes over once this turn ends"
            : "A fresh session takes over now",
      );
    },
    onError: (e) => failed(e, "No fresh session took over"),
  });
  const pause = useMutation({
    mutationFn: () => api.pauseAutopilot(a.project_id),
    onSuccess: (x) => {
      patched(x);
      toast("Paused: the autopilot wakes no more until you resume it");
    },
    onError: (e) => failed(e, "The autopilot isn't paused"),
  });
  const resume = useMutation({
    mutationFn: () => api.resumeAutopilot(a.project_id),
    onSuccess: (x) => {
      patched(x);
      toast(
        !mine && takenBy(x, me)
          ? "Resumed, on your subscription: the autopilot wakes now"
          : "Resumed: the autopilot wakes now",
      );
    },
    onError: (e) => failed(e, "The autopilot isn't resumed"),
  });
  return { wake, fresh, pause, resume, mine };
}

/** *Wake now* and *Pause* while it's on, *Resume* once paused: for those who steer it. */
export function MoveButtons({ a }: { a: G.Autopilot }) {
  const { wake, pause, resume, mine } = useMoves(a);
  if (a.state === "off") return null;
  return a.state === "on" ? (
    <>
      <Button
        size="sm"
        icon={<Zap className="size-3.5" />}
        loading={wake.isPending}
        onClick={() => wake.mutate()}
        title="Wake the autopilot now, with what's new"
      >
        Wake now
      </Button>
      <Button
        size="sm"
        icon={<Pause className="size-3.5" />}
        loading={pause.isPending}
        onClick={() => pause.mutate()}
        title="The autopilot wakes no more until resumed, and its session stops"
      >
        Pause
      </Button>
    </>
  ) : (
    <Button
      size="sm"
      variant="primary"
      icon={<Play className="size-3.5" />}
      loading={resume.isPending}
      onClick={() => resume.mutate()}
      title={
        mine
          ? "The autopilot wakes at once"
          : a.keep_owner && a.owner
            ? `The autopilot wakes at once, on ${a.owner.name}'s Claude subscription`
            : "The autopilot wakes at once, on your Claude subscription from now on"
      }
    >
      Resume
    </Button>
  );
}

/** Now, every `every` milliseconds, for what says how long ago or until. */
export function useNow(every: number | undefined): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!every) return;
    const t = window.setInterval(() => setNow(Date.now()), every);
    return () => window.clearInterval(t);
  }, [every]);
  return now;
}

function OffDialog({
  a,
  project,
  open,
  onClose,
}: {
  a: G.Autopilot;
  project: G.Project;
  open: boolean;
  onClose: () => void;
}) {
  const working = a.crew.filter((c) =>
    ["queued", "provisioning", "preparing", "running", "idle", "paused"].includes(c.status),
  );
  const [stop, setStop] = useState(false);
  const off = useMutation({
    mutationFn: () => api.autopilotOff(a.project_id, { stop_sessions: stop }),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: keys.autopilot(a.project_id) });
      void queryClient.invalidateQueries({ queryKey: keys.autopilot(a.project_slug) });
      void queryClient.invalidateQueries({ queryKey: keys.projects });
      toast(`${project.name} is off autopilot`);
      onClose();
    },
    onError: (e) => failed(e, "The autopilot is still on"),
  });
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={`Take ${project.name} off autopilot?`}
      description="The autopilot's session stops and it wakes no more. Its direction, notes and log stay, for when you put the project on autopilot again."
    >
      {working.length > 0 && (
        <label className="mt-1 flex cursor-pointer items-start gap-3 rounded-xl border border-line px-3.5 py-3">
          <input
            type="checkbox"
            checked={stop}
            onChange={(e) => setStop(e.target.checked)}
            className="mt-1"
          />
          <span className="min-w-0 text-[13px] leading-snug text-ink-2">
            Also stop the {working.length === 1 ? "session" : `${working.length} sessions`} the autopilot
            started that {working.length === 1 ? "still works" : "still work"}
            <span className="mt-0.5 block text-[12.5px] text-ink-4">
              Otherwise they carry on, and you follow them like any other.
            </span>
          </span>
        </label>
      )}
      <div className="mt-6 flex justify-end gap-2">
        <Button variant="ghost" onClick={onClose}>
          Keep autopilot on
        </Button>
        <Button variant="danger" loading={off.isPending} onClick={() => off.mutate()}>
          Take off autopilot
        </Button>
      </div>
    </Dialog>
  );
}

/** Someone who steers it, not its owner, runs it on their own subscription from now on. */
function TakeOverDialog({
  a,
  project,
  open,
  onClose,
}: {
  a: G.Autopilot;
  project: G.Project;
  open: boolean;
  onClose: () => void;
}) {
  const take = useMutation({
    mutationFn: () => api.putAutopilot(a.project_id, { take_over: true }),
    onSuccess: (x) => {
      patched(x);
      toast("The autopilot runs on your subscription now");
      onClose();
    },
    onError: (e) => failed(e, "The autopilot isn't on your subscription"),
  });
  const where =
    a.scope === "workspace" ? ` in every project of ${project.workspace?.name ?? "the workspace"}` : "";
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title="Run the autopilot on your subscription?"
      description={`From now on the autopilot runs on your Claude subscription and acts as you${where}: its own sessions and those it starts.${a.owner ? ` It no longer runs on ${a.owner.name}'s Claude subscription${a.keep_owner ? ", and you choose whether it stays on yours when others change its settings" : ""}.` : ""}`}
    >
      <div className="mt-6 flex justify-end gap-2">
        <Button variant="ghost" onClick={onClose}>
          Cancel
        </Button>
        <Button variant="primary" loading={take.isPending} onClick={() => take.mutate()}>
          Run on my subscription
        </Button>
      </div>
    </Dialog>
  );
}

function SettingsDialog({
  a,
  project,
  open,
  onClose,
}: {
  a: G.Autopilot;
  project: G.Project;
  open: boolean;
  onClose: () => void;
}) {
  const me = useMe().data;
  const [powers, setPowers] = useState(a.powers);
  const [checkIn, setCheckIn] = useState(a.check_in_minutes);
  const [crew, setCrew] = useState(a.crew_max);
  const [model, setModel] = useState(a.model ?? "");
  const [effort, setEffort] = useState(a.effort ?? "");
  const [handoff, setHandoff] = useState(handoffChoice(a.handoff_at));
  const [handoffTyped, setHandoffTyped] = useState(typedSize(a.handoff_at));
  const [keep, setKeep] = useState(a.keep_owner);
  // The fields start from the autopilot as the dialog opens, and only then: the tab refetches it
  // every few seconds, and its session's context changes with each step, which mustn't undo what
  // someone is choosing or typing.
  const latest = useRef(a);
  latest.current = a;
  useEffect(() => {
    if (!open) return;
    const a = latest.current;
    setPowers(a.powers);
    setCheckIn(a.check_in_minutes);
    setCrew(a.crew_max);
    setModel(a.model ?? "");
    setEffort(a.effort ?? "");
    setHandoff(handoffChoice(a.handoff_at));
    setHandoffTyped(typedSize(a.handoff_at));
    setKeep(a.keep_owner);
  }, [open]);
  const mine = !!me && a.owner?.id === me.user.id;
  /** Where a fresh session takes over, as chosen: `null` for only after 12 hours, `undefined` for a size not read. */
  const handoffAt =
    handoff === ""
      ? null
      : handoff === "other"
        ? (() => {
            const t = parseTokens(handoffTyped);
            return t != null && validWindow(t) ? t : undefined;
          })()
        : Number(handoff);
  // What spends its owner's plan: managing people's sessions too wakes it for each of theirs.
  const costs =
    checkIn !== a.check_in_minutes ||
    crew !== a.crew_max ||
    model !== (a.model ?? "") ||
    effort !== (a.effort ?? "") ||
    (handoffAt !== undefined && handoffAt !== (a.handoff_at ?? null)) ||
    (powers.includes("others") && !a.powers.includes("others"));
  const save = useMutation({
    mutationFn: () => {
      if (handoffAt === undefined)
        throw new ApiFailure(400, {
          code: "validation",
          field: "handoff_at",
          message: `type a size from ${tokensText(MIN_TOKENS)} to ${tokensText(MAX_TOKENS)} tokens, like 200K`,
        });
      return api.putAutopilot(a.project_id, {
        powers,
        check_in_minutes: checkIn,
        crew_max: crew,
        model: model || "default",
        effort: effort || "default",
        // 0: only after 12 hours.
        handoff_at: handoffAt ?? 0,
        // Its owner's choice alone.
        ...(mine ? { keep_owner: keep } : {}),
      });
    },
    onSuccess: (x) => {
      patched(x);
      // Whose it is now, as the control plane decided: its owner may keep it, while they can run it.
      toast(
        !mine && takenBy(x, me) ? "Changed: the autopilot runs on your subscription from now on" : "Changed",
      );
      onClose();
    },
    onError: (e) => failed(e, "Not changed"),
  });
  return (
    <Dialog open={open} onClose={onClose} title="How the autopilot works" wide>
      <div className="flex flex-col gap-6">
        <PowersField scope={a.scope} powers={powers} onChange={setPowers} />
        <div className="grid gap-5 sm:grid-cols-2">
          <RhythmFields checkIn={checkIn} setCheckIn={setCheckIn} crew={crew} setCrew={setCrew} />
        </div>
        <ModelFields
          project={project}
          model={model}
          setModel={setModel}
          effort={effort}
          setEffort={setEffort}
        />
        <HandoffField
          choice={handoff}
          setChoice={setHandoff}
          typed={handoffTyped}
          setTyped={setHandoffTyped}
          context={a.session?.context_tokens}
        />
        {mine && <KeepField a={a} keep={keep} setKeep={setKeep} />}
        {!mine && costs && a.owner && (
          <Banner tone="info">
            {a.keep_owner
              ? `The autopilot stays on ${a.owner.name}'s Claude subscription when others change it, so your changes run on their subscription.`
              : `The autopilot runs on ${a.owner.name}'s Claude subscription. Changing how much it works moves it to yours from now on.`}
          </Banner>
        )}
      </div>
      <div className="mt-6 flex justify-end gap-2">
        <Button variant="ghost" onClick={onClose}>
          Cancel
        </Button>
        <Button variant="primary" loading={save.isPending} onClick={() => save.mutate()}>
          Save
        </Button>
      </div>
    </Dialog>
  );
}

/** A size as it is typed, for a size of people's own: "" for none or one offered. */
function typedSize(tokens?: number | null): string {
  return tokens != null && handoffChoice(tokens) === "other" ? tokensText(tokens) : "";
}

/** Where a fresh session of its own takes over from the one it works in. */
function HandoffField({
  choice,
  setChoice,
  typed,
  setTyped,
  context,
}: {
  choice: HandoffChoice;
  setChoice: (c: HandoffChoice) => void;
  typed: string;
  setTyped: (t: string) => void;
  /** Its session's context now, in tokens. */
  context?: number | null;
}) {
  const options: SelectOption<HandoffChoice>[] = [
    { value: "", label: "After 12 hours", description: "Whatever the session's context holds" },
    ...HANDOFF_CHOICES.map((t) => ({
      value: `${t}` as HandoffChoice,
      label: `At ${tokensText(t)} tokens of context`,
      short: `At ${tokensText(t)} tokens`,
      description: "Or after 12 hours",
    })),
    { value: "other", label: "At another size", description: "Or after 12 hours" },
  ];
  return (
    <div>
      <span className="mb-1.5 block text-[12.5px] font-medium text-ink-2">A fresh session takes over</span>
      <div className="grid gap-2 sm:grid-cols-2">
        <Select
          aria-label="When a fresh session takes over"
          value={choice}
          options={options}
          onChange={setChoice}
        />
        {choice === "other" && (
          <Input
            aria-label="Tokens of context"
            value={typed}
            onChange={(e) => setTyped(e.target.value)}
            placeholder="200K"
            autoComplete="off"
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
          />
        )}
      </div>
      <p className="mt-1.5 text-[12.5px] text-ink-4">
        Each wake reads the autopilot&rsquo;s whole conversation again, uncached after an hour&rsquo;s rest. A
        fresh session starts from the plan and log, and costs far less at each wake.
        {context != null && ` The current session holds ${num(context)} tokens now.`}
      </p>
    </div>
  );
}

/** Its owner's choice: whether it stays on their subscription when others change or resume it. */
function KeepField({ a, keep, setKeep }: { a: G.Autopilot; keep: boolean; setKeep: (k: boolean) => void }) {
  const who = a.scope === "workspace" ? "the workspace's admins" : "the project's maintainers and owners";
  return (
    <fieldset>
      <legend className="mb-2 text-[12.5px] font-medium text-ink-2">When others change the autopilot</legend>
      <label
        htmlFor="autopilot-keep"
        className="flex cursor-pointer items-start gap-3 rounded-xl border border-line px-3.5 py-2.5 hover:bg-hover/30"
      >
        <input
          id="autopilot-keep"
          type="checkbox"
          checked={keep}
          onChange={(e) => setKeep(e.target.checked)}
          className="mt-1 accent-[var(--c-ink)]"
          aria-describedby="autopilot-keep-line"
        />
        <span className="min-w-0">
          <span className="block text-[13.5px] text-ink">Keep the autopilot on my subscription</span>
          <span id="autopilot-keep-line" className="mt-0.5 block text-[12.5px] leading-snug text-ink-3">
            Those who steer the autopilot, {who}, then change how much it works and resume it on your Claude
            plan, rather than taking it over, and it goes on acting as you. Only for a project whose people
            you all trust.
          </span>
        </span>
      </label>
      {keep && !a.keep_owner && (
        <Banner tone="warn" className="mt-2">
          Any of them can then run the autopilot as hard as they choose on your plan: up to {CREW_MAX}{" "}
          sessions at once, checking in every 15 minutes.
        </Banner>
      )}
    </fieldset>
  );
}

/** Whether `a` now runs on the subscription of `me`. */
function takenBy(a: G.Autopilot, me: G.Me | null | undefined): boolean {
  return !!me && a.owner?.id === me.user.id;
}

// ───────────────────────────── what it asks ─────────────────────────────

function AskCard({ a, ask }: { a: G.Autopilot; ask: G.AutopilotAsk }) {
  const secret = ask.kind === "secret" && ask.secret;
  return (
    <article
      aria-label={secret ? `The autopilot needs the secret ${ask.secret?.name}` : "The autopilot asks you"}
      className="animate-rise rounded-2xl border border-blue/30 bg-surface bg-[linear-gradient(to_bottom,var(--c-blue-soft),transparent_70%)] p-4"
    >
      <div className="flex items-start gap-3">
        <span className="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-full bg-blue-soft text-blue">
          {secret ? <KeyRound className="size-3.5" /> : <MessageCircleQuestion className="size-4" />}
        </span>
        <div className="min-w-0 flex-1">
          <p className="flex flex-wrap items-baseline gap-x-2 text-[12px] font-medium text-blue">
            {secret ? "The autopilot needs a secret" : "The autopilot asks you"}
            <span className="font-normal text-ink-4" title={stamp(ask.created_at)}>
              {agoShort(ask.created_at)}
            </span>
          </p>
          {secret && ask.secret && (
            <p className="mt-1.5 flex flex-wrap items-center gap-2">
              <code className="rounded-md bg-sunken px-2 py-0.5 font-mono text-[13px] text-ink shadow-[inset_0_0_0_1px_var(--c-line)]">
                {ask.secret.name}
              </code>
              {ask.secret.project_slug !== a.project_slug && (
                <span className="text-[12.5px] text-ink-3">for {ask.secret.project_slug}</span>
              )}
            </p>
          )}
          <p className="mt-1.5 text-[15px] leading-relaxed whitespace-pre-line text-ink [overflow-wrap:anywhere]">
            {ask.text}
          </p>
          {ask.about && <AskedAbout a={a} about={ask.about} />}
          {ask.detail && <AskDetail text={ask.detail} />}
          {a.can.steer ? (
            secret && ask.secret ? (
              <SecretAnswer a={a} ask={ask} secret={ask.secret} />
            ) : (
              <QuestionAnswer a={a} ask={ask} />
            )
          ) : (
            <p className="mt-2.5 text-[12px] text-ink-4">
              {a.scope === "workspace"
                ? "The workspace's admins answer this."
                : "The project's maintainers and owners answer this."}
            </p>
          )}
        </div>
      </div>
    </article>
  );
}

/** `shop#41`: the session an ask is about. */
function aboutRef(about: G.AskedSession): string {
  return `${about.project_slug}#${about.number}`;
}

/** The session it asks about, a click away, with how it stands when it is one of its own. */
function AskedAbout({ a, about }: { a: G.Autopilot; about: G.AskedSession }) {
  const crew = a.crew.find((c) => c.id === about.id);
  return (
    <Link
      to="/s/$id"
      params={{ id: about.id }}
      title={`Open ${aboutRef(about)}: ${about.title}`}
      className="group mt-2.5 flex max-w-full items-center gap-2 rounded-lg border border-line bg-canvas/40 px-3 py-2 transition-colors hover:bg-hover sm:inline-flex"
    >
      {crew && <StatusDot status={crew.status} />}
      <span className="shrink-0 font-mono text-[12px] text-ink-3">{aboutRef(about)}</span>
      <span className="min-w-0 truncate text-[13px] text-ink-2 group-hover:text-ink">{about.title}</span>
      <ArrowRight
        aria-hidden="true"
        className="ml-auto size-3.5 shrink-0 text-ink-4 transition-transform duration-150 group-hover:translate-x-0.5 motion-reduce:transition-none"
      />
    </Link>
  );
}

/** What helps people answer: Markdown, with screenshots of the options. Long ones fold. */
function AskDetail({ text }: { text: string }) {
  const long = text.length > 600 || text.split("\n").length > 12;
  const [open, setOpen] = useState(!long);
  return (
    <div className="mt-3 rounded-xl border border-line bg-canvas/40 px-3.5 py-3">
      <div className={cn("relative text-[13.5px]", !open && "max-h-48 overflow-hidden")}>
        <Markdown text={text} className="prose-note" />
        {!open && (
          <div className="pointer-events-none absolute inset-x-0 bottom-0 h-16 bg-gradient-to-t from-surface to-transparent" />
        )}
      </div>
      {long && (
        <button
          type="button"
          onClick={() => setOpen(!open)}
          aria-expanded={open}
          className="mt-2 inline-flex items-center gap-1 text-[12.5px] text-ink-3 hover:text-ink"
        >
          <ChevronDown className={cn("size-3.5 transition-transform duration-200", open && "rotate-180")} />
          {open ? "Show less" : "Show all"}
        </button>
      )}
    </div>
  );
}

function QuestionAnswer({ a, ask }: { a: G.Autopilot; ask: G.AutopilotAsk }) {
  const [text, setText] = useState("");
  // What is on its way, and whether it wakes it: the option clicked, or what was typed.
  const [sending, setSending] = useState<{ value: string; wake?: boolean }>();
  // While it's paused, what waits for the reader to choose whether it wakes it; `nudge` brings the
  // focus back to the card as they send again.
  const [choosing, setChoosing] = useState<{ value: string; nudge: number }>();
  const [declining, setDeclining] = useState(false);
  const box = useRef<HTMLTextAreaElement>(null);
  const asks = asksToWake(a);
  // Files go with the answer: to the session it asks about, in a message from you, or else to its
  // own session that asked, which keeps them for it. Asked about a session that is gone since,
  // the answer takes words alone.
  const about = ask.about;
  const to = about ?? (ask.about_gone ? undefined : ask.session);
  const files = useAttachments(to ? { session: to.id } : undefined);
  // What the reader changes in the answer, its words or files, asks afresh as it goes: the card
  // would send the answer it opened for. Not while one is on its way, whose card shows how it goes;
  // nor as a failed send puts its files back, which the card then sends again.
  // Changed while one is on its way, the card goes should it fail, rather than send it again.
  const edited = useRef(false);
  const changed = () => {
    if (sending) edited.current = true;
    else setChoosing(undefined);
  };
  const addFiles = (added: File[], opts?: { pasted?: boolean }) => {
    changed();
    files.add(added, opts);
  };
  const removeFile = (key: string) => {
    changed();
    files.remove(key);
  };
  const drop = useCardDrop(addFiles, !!to);
  const send = async (value: string, wake?: boolean) => {
    const answer = value.trim();
    if (sending || (!answer && !files.drafts.length)) return;
    // Paused, it asks first whether the answer wakes it.
    if (asks && wake === undefined) {
      setChoosing((c) => ({ value, nudge: (c?.nudge ?? 0) + 1 }));
      return;
    }
    setSending({ value, wake });
    edited.current = false;
    let restore: (() => void) | undefined;
    try {
      // Waits for files still uploading.
      const taken = await files.take();
      restore = taken.restore;
      const attachments = taken.files.attachments.map((f) => f.id);
      const x = await api.answerAutopilot(a.project_id, ask.id, {
        answer: answer || undefined,
        attachments: attachments.length ? attachments : undefined,
        wake_autopilot: wake || undefined,
      });
      for (const url of Object.values(taken.files.previews)) URL.revokeObjectURL(url);
      setChoosing(undefined);
      patched(x);
      const these = attachments.length === 1 ? "the file" : `the ${attachments.length} files`;
      sayHeard(
        x,
        !!wake,
        !attachments.length
          ? "Answered"
          : about
            ? `Sent ${aboutRef(about)} ${these}`
            : `Answered, with ${these}`,
      );
    } catch (e) {
      restore?.();
      if (edited.current) setChoosing(undefined);
      failed(e, "Not answered");
    } finally {
      setSending(undefined);
    }
  };
  const options = ask.options ?? [];
  const ready = !!text.trim() || files.drafts.length > 0;
  return (
    <div className="relative mt-3 rounded-xl" {...drop.handlers}>
      {options.length > 0 && (
        <div className="flex flex-wrap gap-2">
          {options.map((o) => (
            <button
              key={o}
              type="button"
              disabled={!!sending}
              onClick={() => void send(o)}
              aria-pressed={choosing ? choosing.value === o : undefined}
              className={cn(
                "inline-flex min-h-8 max-w-full items-center gap-2 rounded-full border px-3.5 py-1 text-left text-[13px] transition-[background-color,border-color,color,transform] duration-150 active:scale-[0.97]",
                (sending ?? choosing)?.value === o
                  ? "border-blue/50 bg-blue-soft text-ink"
                  : "border-line-strong bg-raised text-ink-2 hover:border-blue/45 hover:bg-blue-soft hover:text-ink disabled:opacity-60",
              )}
            >
              {sending?.value === o && <Spinner className="size-3" />}
              <span className="[overflow-wrap:anywhere]">{o}</span>
            </button>
          ))}
        </div>
      )}
      <DraftTray drafts={files.drafts} onRemove={removeFile} onRetry={files.retry} className="mt-2.5" />
      <form
        className="mt-2.5 flex items-end gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          void send(text);
        }}
      >
        <Textarea
          ref={box}
          value={text}
          onChange={(e) => {
            setText(e.target.value);
            changed();
          }}
          minRows={1}
          maxRows={8}
          aria-label="Your answer"
          placeholder={options.length ? "Or answer in your own words" : "Your answer"}
          className="text-[13.5px]"
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
              e.preventDefault();
              void send(text);
            } else if (e.key === "Escape" && choosing) {
              e.preventDefault();
              setChoosing(undefined);
            }
          }}
          onPaste={(e) => {
            if (!to) return;
            const pasted = filesFromPaste(e.clipboardData);
            if (!pasted.length) return;
            e.preventDefault();
            addFiles(pasted, { pasted: true });
          }}
        />
        {to && <AttachButton field onFiles={addFiles} disabled={!!sending} />}
        <Button
          type="submit"
          size="field"
          disabled={!ready || !!sending}
          loading={!!sending && sending.value === text && ready}
        >
          <Send className="size-3.5" />
          <span className="sr-only">Send</span>
        </Button>
      </form>
      {choosing && (
        <WakeOrNot
          a={a}
          reply="answer"
          nudge={choosing.nudge}
          sending={sending ? (sending.wake ? "wake" : "not") : undefined}
          onWake={() => void send(choosing.value, true)}
          onNot={() => void send(choosing.value, false)}
          onClose={() => {
            setChoosing(undefined);
            box.current?.focus();
          }}
        />
      )}
      <div className="mt-2 flex items-start gap-3 text-[12px] leading-snug text-ink-4">
        {asks ? (
          // The card, while it shows, says it all.
          !choosing && (
            <PausedHint
              more={
                about
                  ? `Files you attach go to ${aboutRef(about)} with your answer, in a message from you.`
                  : to
                    ? "The autopilot hears of any files you attach with your answer."
                    : undefined
              }
            />
          )
        ) : (
          <span>
            {about
              ? `The autopilot goes on with what it can meanwhile. Files you attach go to ${aboutRef(about)} with your answer, in a message from you.`
              : to
                ? "The autopilot goes on with what it can meanwhile, and hears your answer at once, with any files you attach."
                : "The autopilot goes on with what it can meanwhile, and hears your answer at once."}
          </span>
        )}
        <button
          type="button"
          onClick={() => setDeclining(true)}
          className="ml-auto shrink-0 text-ink-3 hover:text-ink"
        >
          Decline…
        </button>
      </div>
      <DeclineDialog a={a} ask={ask} open={declining} onClose={() => setDeclining(false)} />
      {to && <DropHint show={drop.over} />}
    </div>
  );
}

/**
 * Files dropped on an ask's answer go to `onFiles`, while `enabled`: only
 * there, as the tab may show several asks. Returns the handlers to spread
 * on it, and whether files are dragged over it.
 */
function useCardDrop(onFiles: (files: File[]) => void, enabled: boolean) {
  const [over, setOver] = useState(false);
  const depth = useRef(0);
  const handlers = enabled
    ? {
        onDragEnter: (e: DragEvent) => {
          if (!dragHasFiles(e)) return;
          e.preventDefault();
          depth.current++;
          setOver(true);
        },
        onDragOver: (e: DragEvent) => {
          if (!dragHasFiles(e)) return;
          e.preventDefault();
          e.dataTransfer.dropEffect = "copy";
        },
        onDragLeave: (e: DragEvent) => {
          if (!dragHasFiles(e)) return;
          depth.current = Math.max(0, depth.current - 1);
          if (depth.current === 0) setOver(false);
        },
        onDrop: (e: DragEvent) => {
          if (!dragHasFiles(e)) return;
          e.preventDefault();
          depth.current = 0;
          setOver(false);
          const dropped = Array.from(e.dataTransfer.files);
          if (dropped.length) onFiles(dropped);
        },
      }
    : {};
  return { handlers, over };
}

function SecretAnswer({ a, ask, secret }: { a: G.Autopilot; ask: G.AutopilotAsk; secret: G.AskedSecret }) {
  const [value, setValue] = useState("");
  const [declining, setDeclining] = useState(false);
  // While it's paused, whether saving it wakes it waits for the reader; `nudge` brings the focus
  // back to the card as they save again.
  const [choosing, setChoosing] = useState<number>();
  const field = useRef<HTMLInputElement>(null);
  const asks = asksToWake(a);
  // Changed while it's on its way, the card goes should it fail, rather than save the old one again.
  const edited = useRef(false);
  const give = useMutation({
    mutationFn: (wake?: boolean) =>
      api.answerAutopilot(a.project_id, ask.id, { secret: value, wake_autopilot: wake || undefined }),
    onMutate: () => {
      edited.current = false;
    },
    onSuccess: (x, wake) => {
      setValue("");
      setChoosing(undefined);
      patched(x);
      void queryClient.invalidateQueries({ queryKey: keys.secrets(secret.project_id) });
      sayHeard(x, !!wake, `${secret.name} is set`, "the autopilot hears that it's set, never what it is");
    },
    onError: (e) => {
      if (edited.current) setChoosing(undefined);
      failed(e, "Not set");
    },
  });
  // Paused, it asks first whether saving it wakes it.
  const save = () => {
    if (!value || give.isPending) return;
    if (asks) setChoosing((n) => (n ?? 0) + 1);
    else give.mutate(undefined);
  };
  if (!a.can.secrets)
    return (
      <p className="mt-2.5 text-[12px] text-ink-4">
        Only {secret.project_slug}'s maintainers and owners can set this secret.
      </p>
    );
  return (
    <div className="mt-3">
      <form
        className="flex flex-col gap-2 sm:flex-row sm:items-start"
        onSubmit={(e) => {
          e.preventDefault();
          save();
        }}
      >
        <SecretInput
          ref={field}
          value={value}
          onChange={(e) => {
            setValue(e.target.value);
            // A changed secret asks afresh as it's saved: at once, or should the one on its way fail.
            if (give.isPending) edited.current = true;
            else setChoosing(undefined);
          }}
          onKeyDown={(e) => {
            if (e.key === "Escape" && choosing !== undefined) {
              e.preventDefault();
              setChoosing(undefined);
            }
          }}
          aria-label={`The value of ${secret.name}`}
          placeholder={`The value of ${secret.name}`}
          className="font-mono text-[13px]"
        />
        <Button
          type="submit"
          size="field"
          variant="primary"
          disabled={!value}
          loading={give.isPending && choosing === undefined}
          icon={<ShieldCheck className="size-3.5" />}
        >
          Save secret
        </Button>
      </form>
      {choosing !== undefined && (
        <WakeOrNot
          a={a}
          reply="secret"
          nudge={choosing}
          sending={give.isPending ? (give.variables ? "wake" : "not") : undefined}
          onWake={() => value && give.mutate(true)}
          onNot={() => value && give.mutate(false)}
          onClose={() => {
            setChoosing(undefined);
            field.current?.focus();
          }}
        />
      )}
      <p className="mt-2 text-[12px] leading-snug text-ink-4">
        The secret goes into {secret.project_slug}'s secrets, encrypted
        {secret.exists ? `, in place of the current ${secret.name}` : ""}. The autopilot hears only that the
        secret is set; sessions that start from now on have it as ${secret.name}.
        {asks && " The autopilot is paused: saving asks whether to wake it now."}
        <button type="button" onClick={() => setDeclining(true)} className="ml-2 text-ink-3 hover:text-ink">
          Decline…
        </button>
      </p>
      <DeclineDialog a={a} ask={ask} open={declining} onClose={() => setDeclining(false)} />
    </div>
  );
}

function DeclineDialog({
  a,
  ask,
  open,
  onClose,
}: {
  a: G.Autopilot;
  ask: G.AutopilotAsk;
  open: boolean;
  onClose: () => void;
}) {
  const [reason, setReason] = useState("");
  const asks = asksToWake(a);
  const runsOn = runsOnWhenWoken(a, useMe().data?.user.id);
  const decline = useMutation({
    mutationFn: (wake?: boolean) =>
      api.declineAutopilot(a.project_id, ask.id, {
        reason: reason.trim() || undefined,
        wake_autopilot: wake || undefined,
      }),
    onSuccess: (x, wake) => {
      patched(x);
      sayHeard(x, !!wake, "Declined");
      onClose();
    },
    onError: (e) => failed(e, "Not declined"),
  });
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title="Decline what the autopilot asks?"
      description={
        asks
          ? "The autopilot is paused, so it hears your no, with why if you say, once someone resumes it, or now if you wake it. Then it finds another way or leaves that part."
          : "The autopilot hears your no at once, with why if you say, and finds another way or leaves that part."
      }
    >
      <Textarea
        value={reason}
        onChange={(e) => setReason(e.target.value)}
        minRows={2}
        maxRows={6}
        placeholder="Why, for the autopilot (optional)"
        aria-label="Why"
      />
      {asks && runsOn && <p className="mt-2 text-[12.5px] text-ink-3">If you wake the autopilot: {runsOn}</p>}
      {asks ? (
        <div className="mt-5 flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
          <Button
            disabled={decline.isPending}
            loading={decline.isPending && !decline.variables}
            onClick={() => decline.mutate(false)}
            title="The autopilot stays paused, and hears your no once someone resumes it"
          >
            Decline without waking the autopilot
          </Button>
          <Button
            variant="primary"
            disabled={decline.isPending}
            loading={decline.isPending && !!decline.variables}
            icon={<Play className="size-3.5" />}
            onClick={() => decline.mutate(true)}
            title="The autopilot resumes and hears your no at once"
          >
            Wake the autopilot and decline
          </Button>
        </div>
      ) : (
        <div className="mt-5 flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" loading={decline.isPending} onClick={() => decline.mutate(undefined)}>
            Decline
          </Button>
        </div>
      )}
    </Dialog>
  );
}

// ───────────────────────────── steering ─────────────────────────────

/** Notes people give it: it hears each at once, and keeps it until someone removes it. */
function Steer({ a }: { a: G.Autopilot }) {
  const [text, setText] = useState("");
  const add = useMutation({
    mutationFn: () => api.addAutopilotNote(a.project_id, text.trim()),
    onSuccess: (x) => {
      setText("");
      patched(x);
      toast(
        x.state === "on"
          ? "The autopilot hears your note now"
          : "Noted: the autopilot hears your note once resumed",
      );
    },
    onError: (e) => failed(e, "Not added"),
  });
  const notes = a.notes;
  return (
    <section aria-labelledby="steer-heading" className="rounded-2xl border border-line bg-surface">
      <form
        className="px-4 pt-3.5 pb-3"
        onSubmit={(e) => {
          e.preventDefault();
          if (text.trim()) add.mutate();
        }}
      >
        <h2 id="steer-heading" className="mb-2 flex items-center gap-2 text-[13px] font-medium text-ink-2">
          <NotebookPen className="size-3.5 text-ink-4" aria-hidden="true" />
          Steer the autopilot
        </h2>
        <Textarea
          bare
          value={text}
          onChange={(e) => setText(e.target.value)}
          minRows={2}
          maxRows={10}
          aria-label="A note for the autopilot"
          placeholder="A priority, a constraint, context the autopilot should know: “Focus on the pipeline board this week”"
          className="text-[14px] leading-relaxed"
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && text.trim()) {
              e.preventDefault();
              add.mutate();
            }
          }}
        />
        <div className="mt-2 flex items-center justify-between gap-3">
          <p className="text-[12px] text-ink-4">
            {a.state === "on"
              ? "The autopilot hears your note at once, and keeps it until you remove it. A newer note wins."
              : "The autopilot is paused: it hears your note once resumed."}
          </p>
          <Button type="submit" size="sm" variant="primary" disabled={!text.trim()} loading={add.isPending}>
            Add note
          </Button>
        </div>
      </form>
      {notes.length > 0 && (
        <ul className="border-t border-line">
          {notes.map((n) => (
            <NoteRow key={n.id} a={a} note={n} />
          ))}
        </ul>
      )}
    </section>
  );
}

function NoteRow({ a, note }: { a: G.Autopilot; note: G.AutopilotNote }) {
  const remove = useMutation({
    mutationFn: () => api.removeAutopilotNote(a.project_id, note.id),
    onSuccess: (x) => {
      patched(x);
      toast("Removed: the autopilot no longer goes by the note");
    },
    onError: (e) => failed(e, "Not removed"),
  });
  return (
    <li className="group flex items-start gap-3 border-b border-line px-4 py-3 last:border-b-0">
      {note.author ? (
        <Avatar user={note.author} size={22} />
      ) : (
        <span className="size-[22px] rounded-full bg-raised" />
      )}
      <div className="min-w-0 flex-1">
        <p className="flex flex-wrap items-center gap-x-2 text-[12px] text-ink-4">
          <span className="font-medium text-ink-2">{note.author?.name ?? "Someone"}</span>
          <span title={stamp(note.created_at)}>{agoShort(note.created_at)}</span>
          {note.seen_at ? (
            <span
              className="inline-flex items-center gap-1"
              title={`Seen by the autopilot ${stamp(note.seen_at)}`}
            >
              <Check className="size-3" aria-hidden="true" />
              Seen
            </span>
          ) : (
            <span className="text-blue">Not seen yet</span>
          )}
        </p>
        <div className="mt-0.5 text-[13.5px] leading-relaxed text-ink">
          <Markdown text={note.text} className="prose-note" />
        </div>
      </div>
      <IconButton
        label="Remove the note"
        onClick={() => remove.mutate()}
        disabled={remove.isPending}
        className="size-7 opacity-0 group-hover:opacity-100 focus-visible:opacity-100 [@media(hover:none)]:opacity-100"
      >
        {remove.isPending ? <Spinner className="size-3" /> : <X className="size-3.5" />}
      </IconButton>
    </li>
  );
}

// ───────────────────────────── its direction, plan, sessions ─────────────────────────────

function Card({
  title,
  icon,
  action,
  children,
  footer,
}: {
  title: string;
  icon: ReactNode;
  action?: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
}) {
  return (
    <section className="rounded-2xl border border-line bg-surface">
      <div className="flex items-center gap-2 px-4 pt-3.5">
        <span aria-hidden="true" className="text-ink-4 [&_svg]:size-3.5">
          {icon}
        </span>
        <h2 className="flex-1 text-[13px] font-medium text-ink-2">{title}</h2>
        {action}
      </div>
      <div className="px-4 pt-2 pb-3.5">{children}</div>
      {footer && <div className="border-t border-line px-4 py-2.5 text-[12px] text-ink-4">{footer}</div>}
    </section>
  );
}

/**
 * Long text, clamped to `lines` with the rest a click away. Where it's cut it fades out, whatever
 * it's on: a card's surface, or a session's details rail.
 */
export function Clamped({
  text,
  lines = 8,
  className,
}: {
  text: string;
  lines?: number;
  className?: string;
}) {
  const long = text.split("\n").length > lines || text.length > lines * 70;
  const [open, setOpen] = useState(false);
  return (
    <div>
      <div
        className={cn(
          "relative text-[13px] leading-relaxed text-ink-2",
          className,
          long &&
            !open &&
            "max-h-44 overflow-hidden [mask-image:linear-gradient(to_bottom,#000_calc(100%-3rem),transparent)]",
        )}
      >
        <Markdown text={text} className="prose-note" />
      </div>
      {long && (
        <button
          type="button"
          onClick={() => setOpen(!open)}
          aria-expanded={open}
          className="mt-1.5 inline-flex items-center gap-1 text-[12px] text-ink-3 hover:text-ink"
        >
          <ChevronDown className={cn("size-3.5 transition-transform duration-200", open && "rotate-180")} />
          {open ? "Show less" : "Show all"}
        </button>
      )}
    </div>
  );
}

function Direction({ a }: { a: G.Autopilot }) {
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState(a.direction);
  const save = useMutation({
    mutationFn: () => api.putAutopilot(a.project_id, { direction: text }),
    onSuccess: (x) => {
      patched(x);
      setEditing(false);
      toast(
        x.state === "on"
          ? "The autopilot heads the new way now"
          : "Changed: the autopilot follows the new direction once resumed",
      );
    },
    onError: (e) => failed(e, "Not changed"),
  });
  return (
    <Card
      title="Direction"
      icon={<Waypoints />}
      action={
        a.can.steer &&
        !editing && (
          <IconButton
            label="Change the direction"
            className="size-7"
            onClick={() => {
              setText(a.direction);
              setEditing(true);
            }}
          >
            <Pencil className="size-3.5" />
          </IconButton>
        )
      }
      footer={
        !editing && (
          <>
            {a.direction_by ? `Set by ${a.direction_by.name}, ` : ""}
            <span title={stamp(a.direction_at)}>{agoShortWords(a.direction_at)}</span>
          </>
        )
      }
    >
      {editing ? (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (text.trim()) save.mutate();
          }}
        >
          <Textarea
            value={text}
            onChange={(e) => setText(e.target.value)}
            minRows={6}
            maxRows={18}
            autoFocus
            aria-label="The autopilot's direction"
            className="text-[13px]"
          />
          <div className="mt-2 flex justify-end gap-1.5">
            <Button type="button" size="sm" variant="ghost" onClick={() => setEditing(false)}>
              Cancel
            </Button>
            <Button
              type="submit"
              size="sm"
              variant="primary"
              disabled={!text.trim()}
              loading={save.isPending}
            >
              Save
            </Button>
          </div>
        </form>
      ) : (
        <Clamped text={a.direction} />
      )}
    </Card>
  );
}

function Plan({ a }: { a: G.Autopilot }) {
  const done = useMemo(() => planDone(a.plan), [a.plan]);
  return (
    <Card
      title="Plan"
      icon={<ListChecks />}
      action={
        done && <span className="text-[12px] text-ink-4 tabular-nums">{`${done.checked} of ${done.of}`}</span>
      }
      footer={a.plan_at && <span title={stamp(a.plan_at)}>Updated {agoShortWords(a.plan_at)}</span>}
    >
      {done && (
        <div className="mb-2.5 h-1 overflow-hidden rounded-full bg-sunken">
          <div
            className="h-full rounded-full bg-accent transition-[width] duration-500 ease-[var(--ease-out)]"
            style={{ width: `${(done.checked / done.of) * 100}%` }}
          />
        </div>
      )}
      {a.plan ? (
        <Clamped text={a.plan} lines={12} />
      ) : (
        <p className="text-[13px] leading-relaxed text-ink-4">
          The autopilot writes one as it starts: what it will do, in order. It keeps the plan current as the
          work goes.
        </p>
      )}
    </Card>
  );
}

/** Names of files that hold code, which get the code icon: scripts and the like. */
const CODE = /\.(sh|bash|zsh|py|js|mjs|cjs|ts|rb|go|rs|sql|json|jsonl|toml|ya?ml|jq|awk)$/i;

/**
 * The files it keeps across its sessions (`fctl autopilot files`): the scripts it relies on and
 * drafts, which its next session gets back in a new sandbox. Shown once it keeps any, each a row
 * that opens what it holds.
 */
function Files({ a }: { a: G.Autopilot }) {
  const q = useQuery({
    queryKey: keys.autopilotFiles(a.project_id),
    queryFn: () => api.autopilotFiles(a.project_id),
    refetchInterval: a.state === "on" ? (atWork(a) ? 5_000 : 20_000) : false,
  });
  const [open, setOpen] = useState<G.AutopilotFile | null>(null);
  const files = q.data?.files ?? [];
  if (!q.data || files.length === 0) return null;
  return (
    <Card
      title="Files"
      icon={<FolderOpen />}
      action={<span className="text-[12px] text-ink-4 tabular-nums">{bytes(q.data.bytes)}</span>}
      footer="Kept for the autopilot's next sessions, which start in a new sandbox"
    >
      <ul className="-mx-2 flex flex-col">
        {files.map((f) => (
          <li key={f.name}>
            <button
              type="button"
              onClick={() => setOpen(f)}
              className="group flex w-full items-center gap-2.5 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-hover"
              title={`Open ${f.name}`}
            >
              <span aria-hidden="true" className="shrink-0 text-ink-4 [&_svg]:size-3.5">
                {CODE.test(f.name) ? <FileCode /> : <FileText />}
              </span>
              <span className="min-w-0 flex-1 truncate font-mono text-[12.5px] text-ink-2 group-hover:text-ink">
                {f.name}
              </span>
              <span className="shrink-0 text-[11.5px] text-ink-4 tabular-nums" title={stamp(f.updated_at)}>
                {agoShort(f.updated_at)}
              </span>
            </button>
          </li>
        ))}
      </ul>
      <FileDialog a={a} file={open} onClose={() => setOpen(null)} />
    </Card>
  );
}

/** What one of its files holds, as it wrote it last, to read and copy. */
function FileDialog({
  a,
  file,
  onClose,
}: {
  a: G.Autopilot;
  file: G.AutopilotFile | null;
  onClose: () => void;
}) {
  const name = file?.name ?? "";
  const q = useQuery({
    queryKey: keys.autopilotFile(a.project_id, name),
    queryFn: () => api.autopilotFile(a.project_id, name),
    enabled: file !== null,
  });
  // The one it opened, or one it rewrote since: read again as it opens.
  const stale = q.data && file && q.data.updated_at !== file.updated_at;
  useEffect(() => {
    if (stale) void q.refetch();
  }, [stale, q.refetch]);
  return (
    <Dialog
      open={file !== null}
      onClose={onClose}
      wide
      fit
      title={<span className="font-mono text-[18px]">{name}</span>}
      description={
        file && (
          <>
            {bytes(file.size)}, written{" "}
            <span title={stamp(file.updated_at)}>{agoShortWords(file.updated_at)}</span>. The
            autopilot&rsquo;s next session gets the file back in a new sandbox.
          </>
        )
      }
    >
      {q.isError ? (
        <Banner tone="error">The file didn't load: {q.error.message}</Banner>
      ) : !q.data ? (
        <div className="flex justify-center py-10">
          <Spinner />
        </div>
      ) : (
        <>
          <pre className="min-h-0 flex-auto overflow-auto rounded-xl bg-sunken/60 px-3.5 py-3 font-mono text-[12px] leading-relaxed whitespace-pre-wrap text-ink-2 [overflow-wrap:anywhere]">
            {q.data.content || <span className="text-ink-4">Empty</span>}
          </pre>
          <div className="mt-3 flex justify-end">
            <CopyButton text={q.data.content ?? ""} />
          </div>
        </>
      )}
    </Dialog>
  );
}

const WORKING = new Set<G.SessionStatus>([
  "queued",
  "provisioning",
  "preparing",
  "running",
  "paused",
  "stopping",
]);

function Crew({ a }: { a: G.Autopilot }) {
  const count = crewCount(a);
  return (
    <Card
      title="Sessions"
      icon={<GitFork />}
      action={count && <span className="text-[12px] text-ink-4 tabular-nums">{count}</span>}
    >
      <CrewList a={a} />
    </Card>
  );
}

/** "3 working · 39 in all", once it started any. */
export function crewCount(a: G.Autopilot): string | undefined {
  if (a.crew_total === 0) return;
  return `${a.crew.filter((c) => WORKING.has(c.status)).length} working · ${a.crew_total} in all`;
}

/**
 * The sessions it started: five rows in all, those at work or waiting for a message first (all of
 * them when there are more), then the rest of the 20 newest a click away.
 */
export function CrewList({ a, className }: { a: G.Autopilot; className?: string }) {
  const [all, setAll] = useState(false);
  const working = a.crew.filter((c) => WORKING.has(c.status) || c.status === "idle");
  const rest = a.crew.filter((c) => !working.includes(c));
  const shown = all ? a.crew : [...working, ...rest.slice(0, Math.max(0, 5 - working.length))];
  const others = a.crew.length - shown.length;
  return (
    <>
      {a.crew.length === 0 ? (
        <p className={cn("text-[13px] leading-relaxed text-ink-4", className)}>
          The sessions the autopilot starts show here, live: up to {a.crew_max} at once.
        </p>
      ) : (
        <ul className="-mx-2 flex flex-col">
          {shown.map((c) => (
            <li key={c.id}>
              <CrewRow c={c} home={a.project_slug} />
            </li>
          ))}
        </ul>
      )}
      {others > 0 && (
        <button
          type="button"
          onClick={() => setAll(true)}
          className="mt-1.5 inline-flex items-center gap-1 text-[12px] text-ink-3 hover:text-ink"
        >
          <ChevronDown className="size-3.5" />
          Show {others} more
        </button>
      )}
    </>
  );
}

/** One of its sessions: its status, number and title, what it asks, and its pull requests' states. */
export function CrewRow({ c, home }: { c: G.AutopilotCrew; home?: string }) {
  return (
    <Link
      to="/s/$id"
      params={{ id: c.id }}
      className="group flex items-start gap-2.5 rounded-lg px-2 py-1.5 transition-colors hover:bg-hover"
      title={`${statusLabel(c.status)}: ${c.title}`}
    >
      <StatusDot status={c.status} className="mt-[6px]" />
      <span className="min-w-0 flex-1">
        <span className="flex items-baseline gap-1.5">
          <span className="shrink-0 font-mono text-[11.5px] text-ink-4">
            {c.project_slug !== home ? c.project_slug : ""}#{c.number}
          </span>
          <span className="min-w-0 flex-1 truncate text-[13px] text-ink-2 group-hover:text-ink">
            {c.title}
          </span>
        </span>
        {c.question ? (
          <span className="mt-0.5 flex items-center gap-1 text-[12px] text-blue">
            <MessageCircleQuestion className="size-3 shrink-0" aria-hidden="true" />
            <span className="truncate">{c.question}</span>
          </span>
        ) : (
          (c.pull_requests ?? []).length > 0 && (
            <span className="mt-0.5 block truncate text-[11.5px] text-ink-4">
              {(c.pull_requests ?? []).map((p) => `#${p.number} ${p.state ?? "open"}`).join(" · ")}
            </span>
          )
        )}
      </span>
    </Link>
  );
}

function Rules({ a, project }: { a: G.Autopilot; project: G.Project }) {
  return (
    <Card title="How the autopilot works" icon={<Settings2 />}>
      <ul className="flex flex-col gap-1.5 text-[12.5px] leading-snug text-ink-3">
        <li className="flex gap-2">
          <Clock className="mt-[2px] size-3.5 shrink-0 text-ink-4" aria-hidden="true" />
          Checks in {checkInWords(a.check_in_minutes)}, and runs up to{" "}
          {a.crew_max === 1 ? "1 session" : `${a.crew_max} sessions`} at once
        </li>
        <li className="flex gap-2">
          <UserRoundCheck className="mt-[2px] size-3.5 shrink-0 text-ink-4" aria-hidden="true" />
          Starts and steers sessions,{" "}
          {a.powers.includes("merge") ? "which merge their pull requests" : "which leave merging to people"}
          {a.powers.some((p) => p !== "merge" && p !== "others") &&
            `; ${a.powers
              .filter((p) => p !== "merge" && p !== "others")
              .map((p) => POWERS.find((x) => x.power === p)?.label.toLowerCase())
              .filter(Boolean)
              .join(", ")}`}
        </li>
        {a.powers.includes("others") && (
          <li className="flex gap-2">
            <Network className="mt-[2px] size-3.5 shrink-0 text-ink-4" aria-hidden="true" />
            Manages the sessions people start in{" "}
            {a.scope === "workspace" ? "the workspace's projects" : "the project"} too
          </li>
        )}
        {a.scope === "workspace" && (
          <li className="flex gap-2">
            <FolderPlus className="mt-[2px] size-3.5 shrink-0 text-ink-4" aria-hidden="true" />
            Works in every project of {project.workspace?.name ?? "the workspace"}
          </li>
        )}
        {a.keep_owner && <KeptLine a={a} />}
        <li className="flex gap-2">
          <Sparkles className="mt-[2px] size-3.5 shrink-0 text-ink-4" aria-hidden="true" />
          Thinks with {modelLabel(a.model ?? project.settings.model ?? "")}
          {(a.effort ?? project.settings.effort)
            ? ` at ${effortLabel(a.effort ?? project.settings.effort ?? "").toLowerCase()} effort`
            : ""}
        </li>
        <li className="flex gap-2">
          <Repeat className="mt-[2px] size-3.5 shrink-0 text-ink-4" aria-hidden="true" />
          <span>
            A fresh session takes over {handoffWords(a.handoff_at)}
            {a.session?.context_tokens != null && (
              <span className="text-ink-4"> · the current session holds {num(a.session.context_tokens)}</span>
            )}
          </span>
        </li>
      </ul>
    </Card>
  );
}

/** That its owner keeps it on their subscription when others change it. */
function KeptLine({ a }: { a: G.Autopilot }) {
  const me = useMe().data;
  const whose = !a.owner ? "the owner's" : me && a.owner.id === me.user.id ? "your" : `${a.owner.name}'s`;
  return (
    <li className="flex gap-2">
      <UsersRound className="mt-[2px] size-3.5 shrink-0 text-ink-4" aria-hidden="true" />
      Stays on {whose} subscription when others change or resume the autopilot
    </li>
  );
}

// ───────────────────────────── its log ─────────────────────────────

const ENTRY_ICONS: Record<G.AutopilotEntryKind, ReactNode> = {
  note: <NotebookPen />,
  woke: <AutopilotIcon />,
  session: <GitFork />,
  steered: <Send />,
  settings: <Settings2 />,
  secret: <KeyRound />,
  repository: <BookOpenCheck />,
  schedule: <Repeat />,
  project: <FolderPlus />,
  memory: <BookMarked />,
  plan: <ListChecks />,
  file: <FileText />,
  asked: <MessageCircleQuestion />,
  answered: <Check />,
  direction: <Waypoints />,
  state: <Power />,
  problem: <CircleAlert />,
  other: <Undo2 />,
};

function Log({ a }: { a: G.Autopilot }) {
  const working = atWork(a);
  const q = useInfiniteQuery({
    queryKey: keys.autopilotLog(a.project_id),
    queryFn: ({ pageParam }) => api.autopilotLog(a.project_id, pageParam, 40),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last) => (last.has_more ? last.entries[last.entries.length - 1]?.id : undefined),
    refetchInterval: a.state === "on" ? (working ? 5_000 : 20_000) : false,
  });
  const entries = useMemo(() => q.data?.pages.flatMap((p) => p.entries) ?? [], [q.data]);
  const days = useMemo(() => byDay(entries), [entries]);
  const crew = useMemo(() => new Map(a.crew.map((c) => [c.id, c])), [a.crew]);
  return (
    <section aria-labelledby="log-heading">
      <h2 id="log-heading" className="mb-3 flex items-center gap-2 text-[14px] font-semibold text-ink">
        Log
        <span className="text-[12px] font-normal text-ink-4">
          What the autopilot did, and what happened to it
        </span>
      </h2>
      {q.isPending ? (
        <div className="flex flex-col gap-2">
          <Skeleton className="h-10 w-full" />
          <Skeleton className="h-10 w-4/5" />
        </div>
      ) : entries.length === 0 ? (
        <p className="rounded-2xl border border-dashed border-line px-4 py-8 text-center text-[13px] text-ink-4">
          What the autopilot does shows here as it happens: the sessions it starts, what it sets up, and what
          it writes down.
        </p>
      ) : (
        <div className="flex flex-col gap-5">
          {days.map(([label, list]) => (
            <div key={label}>
              <h3 className="mb-1.5 text-[11.5px] font-medium text-ink-4">{label}</h3>
              <ol className="relative flex flex-col">
                {list.map((e) => (
                  <EntryRow key={e.id} e={e} crew={crew} home={a.project_slug} />
                ))}
              </ol>
            </div>
          ))}
          {q.hasNextPage && (
            <Button
              size="sm"
              variant="ghost"
              loading={q.isFetchingNextPage}
              onClick={() => void q.fetchNextPage()}
              className="self-start"
            >
              Show earlier
            </Button>
          )}
        </div>
      )}
    </section>
  );
}

/** Entries grouped by the day they happened, newest first: "Today", "Yesterday", "Nov 3". */
function byDay(entries: G.AutopilotEntry[]): [string, G.AutopilotEntry[]][] {
  const out: [string, G.AutopilotEntry[]][] = [];
  const today = new Date().setHours(0, 0, 0, 0);
  for (const e of entries) {
    const d = new Date(e.at).setHours(0, 0, 0, 0);
    const label = d === today ? "Today" : d === today - 86_400_000 ? "Yesterday" : day(e.at);
    const last = out[out.length - 1];
    if (last && last[0] === label) last[1].push(e);
    else out.push([label, [e]]);
  }
  return out;
}

function EntryRow({
  e,
  crew,
  home,
}: {
  e: G.AutopilotEntry;
  crew: Map<string, G.AutopilotCrew>;
  home: string;
}) {
  // Its wakes divide what it did from one check-in to the next.
  if (e.kind === "woke")
    return (
      <li className="flex items-center gap-2.5 py-1.5 pl-[3px] text-[12px] text-ink-4">
        <span className="flex size-[18px] shrink-0 items-center justify-center [&_svg]:size-3.5">
          <AutopilotIcon />
        </span>
        <span className="h-px w-3 bg-line" aria-hidden="true" />
        <span className="min-w-0 truncate">{e.text}</span>
        {e.session && (
          <Link to="/s/$id" params={{ id: e.session.id }} className="shrink-0 text-ink-3 hover:text-ink">
            #{e.session.number}
          </Link>
        )}
        <span className="h-px flex-1 bg-line" aria-hidden="true" />
        <time title={stamp(e.at)} className="shrink-0 tabular-nums">
          {clock(e.at)}
        </time>
      </li>
    );
  const person = !!e.by;
  const note = e.kind === "note";
  const problem = e.kind === "problem";
  const live = e.session ? crew.get(e.session.id) : undefined;
  return (
    <li className="group flex gap-3 py-2">
      <span
        aria-hidden="true"
        className={cn(
          "mt-0.5 flex size-6 shrink-0 items-center justify-center rounded-full [&_svg]:size-3.5",
          problem
            ? "bg-danger-soft text-danger"
            : person
              ? "bg-raised text-ink-3 shadow-[inset_0_0_0_1px_var(--c-line)]"
              : note
                ? "bg-accent-soft text-ink"
                : "bg-raised text-ink-2 shadow-[inset_0_0_0_1px_var(--c-line)]",
        )}
      >
        {person && e.by ? <Avatar user={e.by} size={24} /> : ENTRY_ICONS[e.kind]}
      </span>
      <div className="min-w-0 flex-1">
        <div className="flex items-start gap-3">
          <div
            className={cn("min-w-0 flex-1 text-[13.5px] leading-relaxed", note ? "text-ink" : "text-ink-2")}
          >
            <div className="[overflow-wrap:anywhere]">
              {e.schedule ? (
                // fctl's own line, with the schedule's name a link to it.
                <ScheduleNamed
                  text={e.text}
                  schedule={e.schedule}
                  slug={e.project_slug ?? home}
                  className="decoration-line-strong hover:text-ink hover:decoration-ink-3"
                />
              ) : (
                <Markdown text={e.text} className={cn("prose-note", !note && "[&>*:last-child]:inline")} />
              )}
            </div>
          </div>
          <time title={stamp(e.at)} className="mt-0.5 shrink-0 text-[11.5px] text-ink-4 tabular-nums">
            {clock(e.at)}
          </time>
        </div>
        {e.session && (
          <Link
            to="/s/$id"
            params={{ id: e.session.id }}
            className="mt-1.5 inline-flex max-w-full items-center gap-2 rounded-lg border border-line bg-surface px-2.5 py-1.5 text-[12.5px] transition-colors hover:border-line-strong hover:bg-hover/40"
          >
            {live ? (
              <StatusDot status={live.status} />
            ) : (
              <GitFork className="size-3 text-ink-4" aria-hidden="true" />
            )}
            <span className="shrink-0 font-mono text-[11.5px] text-ink-4">
              {e.project_slug && e.project_slug !== home ? e.project_slug : ""}#{e.session.number}
            </span>
            <span className="min-w-0 truncate text-ink-2">{e.session.title}</span>
            {live && <span className="shrink-0 text-[11.5px] text-ink-4">{statusLabel(live.status)}</span>}
          </Link>
        )}
        {!note && !e.session && e.project_slug && e.project_slug !== home && (
          <ProjectCard slug={e.project_slug} />
        )}
      </div>
    </li>
  );
}

/** Another project an entry concerns (one it created, or changed), as the sidebar shows it. */
function ProjectCard({ slug }: { slug: string }) {
  const p = useProjects().data?.projects.find((x) => x.slug === slug);
  return (
    <Link
      to="/p/$slug"
      params={{ slug }}
      className="mt-1.5 inline-flex max-w-full items-center gap-2 rounded-lg border border-line bg-surface px-2.5 py-1.5 text-[12.5px] transition-colors hover:border-line-strong hover:bg-hover/40"
    >
      {p ? (
        <ProjectMark project={p} size={14} />
      ) : (
        <FolderPlus className="size-3 text-ink-4" aria-hidden="true" />
      )}
      <span className="min-w-0 truncate text-ink-2">{p?.name ?? slug}</span>
      {p && <span className="shrink-0 font-mono text-[11.5px] text-ink-4">{slug}</span>}
    </Link>
  );
}

export { wakeWords };
