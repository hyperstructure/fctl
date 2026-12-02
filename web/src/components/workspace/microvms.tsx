// A workspace's runners of AWS Lambda microVMs (docs/architecture.md#aws-lambda-microvms): on its
// Runners tab, what they do and how to set one up; each one's card, with how its microVMs are; and
// the sheet with every one of its microVMs and the settings its host runs them with.

import { useMutation, useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { ArrowDown, Box, CircleDashed, CloudCog, Moon, Play, Sparkles } from "lucide-react";
import { type ReactNode, useEffect, useId, useMemo, useState } from "react";
import { Step } from "@/components/claude/guide";
import {
  Banner,
  Button,
  CodeBox,
  Field,
  Input,
  Meta,
  Select,
  Sheet,
  Spinner,
  Switch,
  Textarea,
  toast,
} from "@/components/ui";
import { ManageRunner } from "@/components/workspace/runners";
import type * as G from "@/gen";
import { MICROVM_DEFAULTS, MICROVM_LIMITS, MICROVM_SIZES } from "@/gen/defaults";
import { ApiFailure, api } from "@/lib/api";
import { cn } from "@/lib/cn";
import { ago, stamp } from "@/lib/format";
import { siteUrl } from "@/lib/install";
import {
  countParts,
  counts,
  countWords,
  defaultSettings,
  hostPolicy,
  imageName,
  imageWords,
  isMicrovmRunner,
  lifeUsed,
  peakWords,
  SUSPEND_PRESETS,
  settingsKey,
  settingsProblem,
  settingsWords,
  sizeOf,
  sizeWords,
  span,
  TERMINATE_PRESETS,
  vmWords,
  withValue,
} from "@/lib/microvms";
import { keys, queryClient } from "@/lib/queries";

const GUIDE = () => `${siteUrl()}/docs/runners-in-your-cloud/#aws-lambda-microvms`;

/**
 * The Runners tab's section on microVMs: what they do for sessions, then the workspace's runners of
 * them as cards, or, while it has none, how to set one up.
 */
export function MicrovmsSection({
  w,
  admin,
  runners,
  onTakeOut,
}: {
  w: G.Workspace;
  admin: boolean;
  runners: G.Runner[];
  /** Asks before taking a runner out of the workspace, or removing one that enrolled here. */
  onTakeOut: (r: G.Runner) => void;
}) {
  const mine = runners.filter(isMicrovmRunner);
  const [open, setOpen] = useState<string>();
  const opened = mine.find((r) => r.id === open);
  // What the cards and the drawing say, from the first runner's settings where they show.
  const first = useQuery({
    queryKey: keys.runnerMicrovms(mine[0]?.id ?? ""),
    queryFn: () => api.runnerMicrovms(mine[0]?.id ?? ""),
    enabled: !!mine[0],
  });
  const settings = first.data?.settings;
  const suspend = settings?.suspend_after_secs ?? MICROVM_DEFAULTS.suspend_after_secs;
  const terminate = (settings?.terminate_after_minutes ?? MICROVM_DEFAULTS.terminate_after_minutes) * 60;
  return (
    <section id="microvms" className="mt-12 scroll-mt-6">
      <div className="grid gap-8 md:grid-cols-[minmax(0,1fr)_300px] md:gap-10">
        <div className="min-w-0">
          <h3 className="font-display text-xl text-ink">Sessions in AWS Lambda microVMs</h3>
          <p className="mt-1 max-w-2xl text-[14px] leading-relaxed text-ink-3">
            A runner can run each of {w.name}'s sessions in a microVM of its own, in your AWS account. A
            session's microVM suspends once it has waited {span(suspend)} with nothing running, and costs no
            compute while it waits for CI or for you: a message resumes it as it was, in a second or two.
            After {span(terminate)} suspended it goes, and the next message{" "}
            {w.snapshots === false
              ? `starts the session again in a new microVM, from its task and branch: ${w.name} keeps no snapshots.`
              : "carries the session on in a new microVM, with its conversation and the work it hadn't pushed."}
          </p>
          {mine.length > 0 && (
            <ul className="mt-6 flex flex-col gap-3">
              {mine.map((r) => (
                <MicrovmCard
                  key={r.id}
                  w={w}
                  runner={r}
                  admin={admin}
                  onOpen={() => setOpen(r.id)}
                  onTakeOut={onTakeOut}
                />
              ))}
            </ul>
          )}
        </div>
        <Lifecycle suspend={suspend} terminate={terminate} snapshots={w.snapshots !== false} />
      </div>
      {mine.length === 0 && <MicrovmSetup w={w} admin={admin} />}
      {opened && <MicrovmsSheet w={w} runner={opened} onClose={() => setOpen(undefined)} />}
    </section>
  );
}

/** A drawing of a session's microVM over its life: at work, suspended, gone. `aria-hidden`. */
export function Lifecycle({
  suspend,
  terminate,
  snapshots,
}: {
  suspend: number;
  terminate: number;
  /** Whether the workspace keeps sessions' snapshots, which carry them on once it goes. */
  snapshots: boolean;
}) {
  return (
    <div
      aria-hidden
      className="flex select-none flex-col items-stretch gap-2 self-start rounded-xl border border-line bg-surface p-4 shadow-[0_18px_50px_-24px_rgb(0_0_0/0.35)]"
    >
      <Stage
        icon={<span className="size-2 rounded-full bg-accent shadow-[0_0_10px_var(--c-accent)]" />}
        title="At work"
        facts="the session's agent, in a microVM of its own"
      />
      <Gap words={`${span(suspend)} with nothing running`} />
      <Stage
        icon={<Moon className="size-3.5 text-blue" />}
        title="Suspended"
        facts="memory and disk kept · no compute"
        aside={
          <span className="mt-1.5 flex items-center gap-1 text-[11px] text-blue">
            <Play className="size-3" /> a message resumes it in a second or two
          </span>
        }
      />
      <Gap words={`${span(terminate)} suspended`} />
      <Stage
        icon={<CircleDashed className="size-3.5 text-ink-4" />}
        title="Gone"
        facts={
          snapshots
            ? "its snapshot kept: a message carries the session on in a new one"
            : "a message starts the session again in a new one"
        }
        dashed
      />
    </div>
  );
}

function Stage({
  icon,
  title,
  facts,
  aside,
  dashed,
}: {
  icon: ReactNode;
  title: string;
  facts: string;
  aside?: ReactNode;
  dashed?: boolean;
}) {
  return (
    <div
      className={cn(
        "rounded-lg px-3 py-2.5",
        dashed ? "border border-dashed border-line-strong" : "border border-line bg-canvas",
      )}
    >
      <div className="flex items-center gap-2 text-[12.5px] font-medium text-ink-2">
        <span className="flex size-3.5 items-center justify-center">{icon}</span>
        {title}
      </div>
      <div className="mt-1 text-[11.5px] leading-snug text-ink-4">{facts}</div>
      {aside}
    </div>
  );
}

function Gap({ words }: { words: string }) {
  return (
    <div className="flex items-center justify-center gap-1.5 text-[11px] text-ink-4">
      <ArrowDown className="size-3.5" />
      {words}
    </div>
  );
}

/** Colors of what microVMs do, as their bar and the legend say them. */
const TONE = {
  running: "bg-accent",
  changing: "bg-accent/45 motion-safe:animate-pulse",
  suspended: "bg-blue",
  warm: "bg-ink-3/70",
  free: "border border-line bg-sunken",
} as const;

/**
 * A runner's microVMs at a glance: a pip for each it may have, by what each does (running,
 * changing, suspended with a session, warm), and the room left; a bar for a runner of many.
 */
export function FleetBar({ report, large }: { report?: G.MicrovmReport; large?: boolean }) {
  const c = counts(report);
  const parts: [keyof typeof TONE, number][] = [
    ["running", c.running],
    ["changing", c.changing],
    ["suspended", c.suspended],
    ["warm", c.warm],
    ["free", c.free],
  ];
  const label = `${countWords(report)}${c.max ? `, ${c.free} free of ${c.max}` : ""}`;
  if (c.max > 0 && c.max <= 40)
    return (
      <div role="img" aria-label={label} className={cn("flex flex-wrap gap-[3px]", large ? "mt-1" : "mt-3")}>
        {parts.flatMap(([kind, n]) =>
          Array.from({ length: n }, (_, i) => (
            <span
              key={`${kind}${i}`}
              className={cn("rounded-[3px] transition-colors", large ? "h-4 w-2.5" : "h-3 w-2", TONE[kind])}
            />
          )),
        )}
      </div>
    );
  return (
    <div
      role="img"
      aria-label={label}
      className={cn("flex overflow-hidden rounded-full bg-sunken", large ? "mt-1 h-3" : "mt-3 h-2")}
    >
      {parts
        .filter(([kind, n]) => n > 0 && kind !== "free")
        .map(([kind, n]) => (
          <span
            key={kind}
            className={cn("h-full", TONE[kind])}
            style={{ width: `${(n / Math.max(c.max, 1)) * 100}%` }}
          />
        ))}
    </div>
  );
}

/** What the bar's colors mean, with how many of each. */
function Legend({ report }: { report?: G.MicrovmReport }) {
  const c = counts(report);
  const items: [keyof typeof TONE, string, number][] = [
    ["running", "running", c.running],
    ["suspended", "suspended", c.suspended],
    ["warm", "warm", c.warm],
    ["changing", "changing", c.changing],
    ["free", "free", c.free],
  ];
  return (
    <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-[12px] text-ink-3">
      {items
        .filter(([kind, , n]) => n > 0 || kind === "running" || kind === "free")
        .map(([kind, word, n]) => (
          <span key={kind} className="inline-flex items-center gap-1.5">
            <span className={cn("size-2 rounded-[2px]", TONE[kind])} />
            <span className="tabular-nums text-ink-2">{n}</span> {word}
          </span>
        ))}
      {c.max > 0 && <span className="text-ink-4">of {c.max} at most</span>}
    </div>
  );
}

/** A runner of microVMs on the Runners tab: its state, its microVMs, its image, what stops it. */
function MicrovmCard({
  w,
  runner: r,
  admin,
  onOpen,
  onTakeOut,
}: {
  w: G.Workspace;
  runner: G.Runner;
  admin: boolean;
  onOpen: () => void;
  onTakeOut: (r: G.Runner) => void;
}) {
  const report = r.microvms;
  // As a runner's row: one that enrolled here (the workspace's own, or a member's for their own
  // sessions) is managed whole; one added from elsewhere is taken out, and a member's that
  // enrolled here for someone else's sessions is removed.
  const enrolled = r.workspace?.id === w.id;
  const own = enrolled && !r.created_by;
  const managedWhole = own || (enrolled && r.yours);
  const manage = (own && admin) || r.yours;
  const unset = r.microvms_configured === false;
  const image = report?.image && imageWords(report.image);
  const online = r.status === "online";
  // Each fact whole on its line: on a phone, they wrap between them.
  const whole = "whitespace-nowrap";
  const doing = countParts(report);
  return (
    <li className="rounded-xl border border-line bg-surface/40 p-4">
      <div className="flex items-start gap-3">
        <span className="mt-0.5 hidden size-8 shrink-0 items-center justify-center rounded-full bg-accent-soft sm:flex">
          <Box className="size-4 text-accent" />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
            <span className="min-w-0 truncate text-[14.5px] font-medium text-ink">{r.name}</span>
            <span
              className={cn(
                "size-1.5 shrink-0 rounded-full",
                r.status === "disabled"
                  ? "bg-danger"
                  : r.drain
                    ? "bg-amber"
                    : online
                      ? "bg-accent shadow-[0_0_8px_var(--c-accent)]"
                      : "bg-ink-4",
              )}
            />
            <span className="text-[12px] text-ink-4">{online && r.drain ? "draining" : r.status}</span>
          </div>
          <FleetBar report={report} />
          <Meta
            parts={[
              ...(doing.length ? doing : ["No microVMs"]).map((d) => ({
                key: d,
                node: <span className="text-ink-3">{d}</span>,
                className: whole,
              })),
              report &&
                report.max > 0 && {
                  key: "max",
                  node: `${counts(report).free} free of ${report.max}`,
                  className: whole,
                },
            ]}
          />
          <Meta
            parts={[
              {
                key: "where",
                node: report?.region ? `AWS Lambda in ${report.region}` : "AWS Lambda",
                className: whole,
              },
              image && {
                key: "image",
                node: imageName(report?.image?.arn ?? ""),
                className: cn("min-w-0 truncate", image.tone === "warn" && "text-amber"),
              },
              report?.image?.size && { key: "size", node: sizeWords(report.image.size), className: whole },
              image?.tone === "busy" && {
                key: "building",
                node: "building its image",
                className: "text-blue",
              },
              image?.tone === "warn" && { key: "warn", node: "its image can't run", className: "text-amber" },
              !online && {
                key: "seen",
                node: r.last_seen_at ? `seen ${ago(r.last_seen_at)}` : "never connected",
                className: whole,
              },
            ]}
          />
          {report?.problem && (
            <p className="mt-1.5 max-w-2xl text-[12.5px] leading-relaxed text-amber">
              {report.problem.message}
            </p>
          )}
          {unset && (
            <p className="mt-1.5 text-[12.5px] leading-relaxed text-amber">
              Its microVMs have no settings yet: until they do, it runs no sessions.
            </p>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <Button size="sm" variant={unset && manage ? "primary" : "secondary"} onClick={onOpen}>
            {unset && manage ? "Set up" : "Open"}
          </Button>
          {managedWhole
            ? manage && <ManageRunner w={w} runner={r} />
            : (admin || r.yours) && (
                <Button size="sm" variant="ghost" onClick={() => onTakeOut(r)}>
                  {enrolled ? "Remove" : "Take out"}
                </Button>
              )}
        </div>
      </div>
    </li>
  );
}

/** How to set up a runner of microVMs, while the workspace has none. */
function MicrovmSetup({ w, admin }: { w: G.Workspace; admin: boolean }) {
  return (
    <div className="mt-8">
      <h4 className="text-[14.5px] font-medium text-ink">To run sessions in microVMs</h4>
      <p className="mt-1 max-w-2xl text-[13.5px] leading-relaxed text-ink-3">
        One host runs them all, on a machine that may manage your account's microVMs: an EC2 instance or an
        ECS task with a role, or any machine with AWS keys. Nothing reaches it from outside.
      </p>
      <ol className="mt-5">
        <Step n={1} done={false} title="Give the machine's role what it needs">
          <p>
            It runs, suspends, resumes and lets go of microVMs, makes tokens to reach them, and reads their
            image. For an image fctl builds and keeps up to date, it also puts what Lambda builds it from in a
            bucket of yours, and passes the role Lambda builds it as:
          </p>
          <CodeBox value={hostPolicy({ artifacts: "s3://YOUR-BUCKET/fctl-microvms" })} />
        </Step>
        <Step n={2} done={false} title={`Install fctl there, and its host for ${w.name}`}>
          <p>Signed in, with the lambda driver. It shows here within seconds:</p>
          <CodeBox value={`fctl login ${location.origin}`} />
          <CodeBox value={`fctl host install --driver lambda --workspace ${w.slug}`} />
          <p className="text-[12.5px] text-ink-4">
            From a boot script instead? Give it an{" "}
            <a href="#enrollment-tokens" className="text-ink-3 underline underline-offset-2 hover:text-ink">
              enrollment token
            </a>{" "}
            in <code className="font-mono text-[0.95em]">FCTL_ENROLL_TOKEN</code>. A role of another account?{" "}
            <code className="font-mono text-[0.95em]">[lambda] role_arn</code> in its host.toml.
          </p>
        </Step>
        <Step n={3} done={false} title="Choose its image, size and whiles">
          <p>
            {admin
              ? "Open it here: fctl builds the image in your account from the sandbox image, or you name one of yours. Then choose its microVMs' size, when they suspend and go, and how many wait warm."
              : `Its admins choose them${w.primary ? ` (${w.primary.name} is its primary admin)` : ""}: the image, its microVMs' size, when they suspend and go, and how many wait warm.`}{" "}
            <a href={GUIDE()} target="_blank" rel="noreferrer" className="text-accent hover:underline">
              The guide
            </a>{" "}
            has the roles, the bucket and a VPC of yours.
          </p>
        </Step>
      </ol>
    </div>
  );
}

/** Every one of a runner's microVMs, and their settings, which those who manage it change here. */
function MicrovmsSheet({ w, runner, onClose }: { w: G.Workspace; runner: G.Runner; onClose: () => void }) {
  const q = useQuery({
    queryKey: keys.runnerMicrovms(runner.id),
    queryFn: () => api.runnerMicrovms(runner.id),
    // Live while it is open: its host says what changed within seconds.
    refetchInterval: 3000,
  });
  const m = q.data;
  const report = m?.report;
  const where = [
    report?.region && `AWS Lambda in ${report.region}`,
    report?.account && `account ${report.account}`,
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <Sheet
      title={`${runner.name}'s microVMs`}
      description={where || "AWS Lambda microVMs"}
      onClose={onClose}
      wide
    >
      {/* As wide as the sheet's header: the sheet pads only that. */}
      {!m ? (
        <div className="flex items-center gap-2 px-5 py-6 text-[13px] text-ink-4">
          <Spinner className="size-3.5" /> Reading how its microVMs are
        </div>
      ) : (
        <div className="flex flex-col gap-7 px-5 pt-4 pb-6">
          <div>
            <FleetBar report={report} large />
            <Legend report={report} />
            {report?.problem && (
              <Banner tone="warn" className="mt-3">
                {report.problem.message}
              </Banner>
            )}
          </div>
          {report?.image && <ImageLine image={report.image} />}
          <VmList m={m} />
          {m.manage && <HostPolicy m={m} refused={report?.problem?.kind === "access"} />}
          {m.manage ? (
            <SettingsForm w={w} runner={runner} m={m} />
          ) : m.settings ? (
            <p className="text-[13px] leading-relaxed text-ink-3">{settingsWords(m.settings)}</p>
          ) : (
            <p className="text-[13px] leading-relaxed text-ink-4">
              Its owners choose its image and settings.
            </p>
          )}
        </div>
      )}
    </Sheet>
  );
}

/** The image its microVMs run from, and how it is. */
function ImageLine({ image: i }: { image: G.MicrovmImageReport }) {
  const words = imageWords(i);
  return (
    <div className="flex items-start gap-3 rounded-lg border border-line bg-canvas px-3.5 py-3">
      <CloudCog
        className={cn(
          "mt-0.5 size-4 shrink-0",
          words.tone === "ok" ? "text-accent" : words.tone === "busy" ? "text-blue" : "text-amber",
        )}
      />
      <div className="min-w-0 flex-1">
        <div className="text-[13.5px] text-ink">
          {words.name}
          {i.arch && <span className="text-ink-4"> · {i.arch === "x86_64" ? "x86_64" : "arm64"}</span>}
        </div>
        {i.size && (
          <div className="mt-0.5 text-[12px] text-ink-4">
            {sizeWords(i.size)}, bursting to {peakWords(i.size)} · {i.size.disk_gb} GB of disk
          </div>
        )}
        <div
          className={cn(
            "mt-1 flex items-center gap-1.5 text-[12.5px]",
            words.tone === "ok" ? "text-ink-3" : words.tone === "busy" ? "text-blue" : "text-amber",
          )}
          aria-live="polite"
        >
          {words.tone === "busy" && <Spinner className="size-3" />}
          {words.state}
        </div>
      </div>
    </div>
  );
}

/** Each microVM: what it does, its session, and how much of its 8 hours it has had. */
function VmList({ m }: { m: G.RunnerMicrovms }) {
  const vms = m.report?.vms ?? [];
  // Sessions first, those at work before those that wait; warm ones last.
  const order: Record<G.MicrovmState, number> = {
    running: 0,
    resuming: 1,
    starting: 2,
    suspending: 3,
    suspended: 4,
    terminating: 5,
  };
  const sorted = [...vms].sort(
    (a, b) => Number(!a.session) - Number(!b.session) || order[a.state] - order[b.state] || b.since - a.since,
  );
  const now = Date.now();
  return (
    <div>
      <h4 className="text-[13px] font-medium text-ink-2">Its microVMs</h4>
      {sorted.length === 0 ? (
        <p className="mt-2 text-[12.5px] leading-relaxed text-ink-4">
          None now. One runs as each session starts, and its warm ones as soon as it has settings and an
          image.
        </p>
      ) : (
        <ul className="mt-1 divide-y divide-line">
          {sorted.map((vm) => {
            const session = m.sessions?.find((s) => s.id === vm.session);
            const words = vmWords(vm, now);
            const used = lifeUsed(vm, now);
            return (
              <li key={vm.id} className="flex items-center gap-3 py-2.5">
                <VmIcon vm={vm} />
                <div className="min-w-0 flex-1">
                  <div className="truncate text-[13.5px] text-ink">
                    {session ? (
                      <Link to="/s/$id" params={{ id: session.id }} className="hover:underline">
                        <span className="text-ink-4">
                          {session.project_slug}#{session.number}
                        </span>{" "}
                        {session.title}
                      </Link>
                    ) : vm.session ? (
                      <span className="text-ink-3">A session</span>
                    ) : (
                      <span className="text-ink-3">Waiting for a session</span>
                    )}
                  </div>
                  <div className="mt-0.5 truncate text-[12px] text-ink-4">
                    {words.text} ·{" "}
                    <span className="font-mono text-[11px]" title={vm.id}>
                      {vm.id.slice(0, 12)}
                    </span>
                  </div>
                </div>
                <div
                  className="h-1 w-14 shrink-0 overflow-hidden rounded-full bg-line"
                  title={`Ran ${ago(vm.started_at, now)}; Lambda ends it ${stamp(vm.ends_at)}`}
                >
                  <div
                    className={cn("h-full rounded-full", used > 0.85 ? "bg-amber" : "bg-ink-4")}
                    style={{ width: `${Math.round(used * 100)}%` }}
                  />
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}

function VmIcon({ vm }: { vm: G.MicrovmVm }) {
  const box = "flex size-6 shrink-0 items-center justify-center rounded-full";
  if (!vm.session && vm.state === "suspended")
    return (
      <span className={cn(box, "bg-raised")} title={vmWords(vm).state}>
        <Sparkles className="size-3 text-ink-3" />
      </span>
    );
  switch (vm.state) {
    case "running":
      return (
        <span className={cn(box, "bg-accent-soft")} title="Running">
          <span className="size-1.5 rounded-full bg-accent shadow-[0_0_8px_var(--c-accent)]" />
        </span>
      );
    case "suspended":
      return (
        <span className={cn(box, "bg-blue-soft")} title="Suspended">
          <Moon className="size-3 text-blue" />
        </span>
      );
    default:
      return (
        <span className={cn(box, "bg-raised")} title={vmWords(vm).state}>
          <Spinner className="size-3" />
        </span>
      );
  }
}

/**
 * The policy the role of its host's machine needs, for its region, account, bucket and roles:
 * shown at once while AWS refuses the host something.
 */
function HostPolicy({ m, refused }: { m: G.RunnerMicrovms; refused: boolean }) {
  const [open, setOpen] = useState(refused);
  useEffect(() => {
    if (refused) setOpen(true);
  }, [refused]);
  const s = m.settings;
  const managed = s?.image.kind === "managed" ? s.image : undefined;
  const policy = hostPolicy({
    region: m.report?.region,
    account: m.report?.account,
    artifacts: managed?.artifacts || undefined,
    roles: [managed?.build_role_arn, s?.execution_role_arn].filter((r): r is string => !!r),
  });
  return (
    <div>
      <h4 className="text-[13px] font-medium text-ink-2">Its host's AWS policy</h4>
      <p className={cn("mt-1 text-[12.5px] leading-relaxed", refused ? "text-amber" : "text-ink-4")}>
        {refused
          ? "AWS refuses its host something: the role of the machine it runs on needs this policy, for these settings."
          : "What the role of the machine its host runs on needs, for these settings."}
      </p>
      {open ? (
        <CodeBox value={policy} />
      ) : (
        <button
          type="button"
          onClick={() => setOpen(true)}
          className="mt-1.5 text-[12.5px] text-ink-3 underline underline-offset-2 hover:text-ink"
        >
          Show it
        </button>
      )}
    </div>
  );
}

/** The connectors' ARNs in what someone typed, a line or a space between them. */
const connectors = (typed: string) => typed.split(/\s+/).filter(Boolean);

const sameList = (a: string[], b: string[]) => a.length === b.length && a.every((x, i) => x === b[i]);

/** Where a draft's problem goes, by its field: `image.arn` under the image's ARN. */
function errorsOf(
  problem?: { field: string; message: string },
  server?: { field?: string; message: string },
) {
  const field = (f: string) =>
    server?.field?.replace(/^settings\./, "") === f
      ? server.message
      : problem?.field === f
        ? problem.message
        : undefined;
  return field;
}

/** The settings its host runs microVMs with, for those who manage it. */
function SettingsForm({ w, runner, m }: { w: G.Workspace; runner: G.Runner; m: G.RunnerMicrovms }) {
  const saved = useMemo(
    () =>
      m.settings ??
      defaultSettings({ kind: "managed", artifacts: "", build_role_arn: "" } satisfies G.MicrovmImage),
    [m.settings],
  );
  const [draft, setDraft] = useState<G.MicrovmSettings>(saved);
  // The connectors as typed, a line or a space between them: the draft has them parsed.
  const [egress, setEgress] = useState(() => (saved.egress_connectors ?? []).join("\n"));
  const [shown, setShown] = useState(false);
  const [more, setMore] = useState(
    !!(saved.execution_role_arn || saved.egress_connectors?.length || saved.kms_key_arn || saved.log_group),
  );
  // What another person saved meanwhile shows, unless this one changed something.
  const changed = settingsKey(draft) !== settingsKey(saved);
  useEffect(() => {
    if (!changed) {
      setDraft(saved);
      const list = saved.egress_connectors ?? [];
      setEgress((typed) => (sameList(connectors(typed), list) ? typed : list.join("\n")));
    }
  }, [saved, changed]);
  const save = useMutation({
    mutationFn: (s: G.MicrovmSettings) => api.putRunnerMicrovms(runner.id, s),
    onSuccess: (x) => {
      queryClient.setQueryData(keys.runnerMicrovms(runner.id), x);
      void queryClient.invalidateQueries({ queryKey: keys.workspaceRunners(w.id) });
      setShown(false);
      toast(`Saved: ${runner.name}'s host runs new microVMs with these`);
    },
  });
  const problem = settingsProblem(draft);
  const server = save.error instanceof ApiFailure ? save.error : null;
  const error = errorsOf(shown ? problem : undefined, server ?? undefined);
  const set = (patch: Partial<G.MicrovmSettings>) => setDraft((d) => ({ ...d, ...patch }));
  const image = draft.image;
  const managed = image.kind === "managed";
  const size = sizeOf(draft.memory_mb);
  return (
    <form
      className="flex flex-col gap-6 border-t border-line pt-6"
      // Its own checks say what's wrong under each field, as the server's do.
      noValidate
      onSubmit={(e) => {
        e.preventDefault();
        setShown(true);
        if (!problem) save.mutate(draft);
      }}
    >
      <div>
        <h4 className="text-[13px] font-medium text-ink-2">Its settings</h4>
        <p className="mt-1 text-[12.5px] leading-relaxed text-ink-4">
          {m.updated_at
            ? `Saved ${ago(m.updated_at)}${m.updated_by ? ` by ${m.updated_by.name}` : ""}. Its host runs new microVMs with what you save here; those that run keep theirs until they go.`
            : "Its host runs no session until it has these."}
        </p>
      </div>
      <fieldset className="flex flex-col gap-3">
        <legend className="mb-2 text-[12.5px] font-medium text-ink-2">Image</legend>
        <div className="grid gap-2 sm:grid-cols-2">
          <Choice
            name={`${runner.id}-image`}
            on={managed}
            title="fctl builds it"
            body="From the sandbox image, in your account, again as fctl updates."
            onClick={() =>
              !managed &&
              set({
                image: {
                  kind: "managed",
                  artifacts: saved.image.kind === "managed" ? saved.image.artifacts : "",
                  build_role_arn: saved.image.kind === "managed" ? saved.image.build_role_arn : "",
                },
              })
            }
          />
          <Choice
            name={`${runner.id}-image`}
            on={!managed}
            title="One of yours"
            body={
              <>
                Built from fctl's template:{" "}
                <code className="font-mono text-[0.95em]">fctl host microvm-image</code>.
              </>
            }
            onClick={() =>
              managed &&
              set({ image: { kind: "own", arn: saved.image.kind === "own" ? saved.image.arn : "" } })
            }
          />
        </div>
        {image.kind === "managed" ? (
          <>
            <Field
              label="Where its host puts what Lambda builds it from"
              hint="A bucket of yours, in the microVMs' region, which the build role reads."
              error={error("image.artifacts")}
            >
              {(id) => (
                <Input
                  id={id}
                  className="font-mono text-[13px]"
                  placeholder="s3://acme-fctl/microvms"
                  value={image.artifacts}
                  onChange={(e) => set({ image: { ...image, artifacts: e.target.value.trim() } })}
                />
              )}
            </Field>
            <Field
              label="The role Lambda builds it as"
              hint="Trusts lambda.amazonaws.com, and reads the bucket."
              error={error("image.build_role_arn")}
            >
              {(id) => (
                <Input
                  id={id}
                  className="font-mono text-[13px]"
                  placeholder="arn:aws:iam::123456789012:role/fctl-microvm-build"
                  value={image.build_role_arn}
                  onChange={(e) => set({ image: { ...image, build_role_arn: e.target.value.trim() } })}
                />
              )}
            </Field>
          </>
        ) : (
          <div className="grid gap-3 sm:grid-cols-[1fr_9rem] sm:items-start">
            <Field label="Its ARN" error={error("image.arn")}>
              {(id) => (
                <Input
                  id={id}
                  className="font-mono text-[13px]"
                  placeholder="arn:aws:lambda:us-east-1:123456789012:microvm-image:agents"
                  value={image.arn}
                  onChange={(e) => set({ image: { ...image, arn: e.target.value.trim() } })}
                />
              )}
            </Field>
            <Field label="Version" hint="Its latest active one, unless set." error={error("image.version")}>
              {(id) => (
                <Input
                  id={id}
                  placeholder="latest"
                  value={image.version ?? ""}
                  onChange={(e) => set({ image: { ...image, version: e.target.value.trim() || undefined } })}
                />
              )}
            </Field>
          </div>
        )}
      </fieldset>
      <div className="grid gap-3 sm:grid-cols-[1fr_9rem] sm:items-start">
        <Field
          label="Size"
          hint={
            managed
              ? size &&
                `Bursts to ${peakWords(size)} as it needs · ${size.disk_gb} GB of disk. You pay the baseline while it runs.`
              : "Your image's version says its own: this is for images fctl builds."
          }
        >
          {(id) => (
            <Select
              id={id}
              value={String(draft.memory_mb)}
              disabled={!managed}
              onChange={(v) => set({ memory_mb: Number(v) })}
              options={MICROVM_SIZES.map((s) => ({
                value: String(s.memory_mb),
                label: sizeWords(s),
                description: `Bursts to ${peakWords(s)} · ${s.disk_gb} GB of disk`,
              }))}
            />
          )}
        </Field>
        <Field label="Architecture">
          {(id) => (
            <Select
              id={id}
              value={draft.arch ?? "arm64"}
              disabled={!managed}
              onChange={(v) => set({ arch: v === "arm64" ? undefined : (v as G.MicrovmArch) })}
              options={[
                { value: "arm64", label: "arm64", description: "Graviton: Lambda's default" },
                { value: "x86_64", label: "x86_64" },
              ]}
            />
          )}
        </Field>
      </div>
      <div className="grid gap-3 sm:grid-cols-2 sm:items-start">
        <Field label="Suspend after" hint="With nothing running: no turn, no background task.">
          {(id) => (
            <Select
              id={id}
              value={String(draft.suspend_after_secs)}
              onChange={(v) => set({ suspend_after_secs: Number(v) })}
              options={withValue(SUSPEND_PRESETS, draft.suspend_after_secs).map((s) => ({
                value: String(s),
                label: span(s),
                description: s === MICROVM_DEFAULTS.suspend_after_secs ? "The default" : undefined,
              }))}
            />
          )}
        </Field>
        <Field
          label="Let it go after"
          hint="Suspended this long, it goes; the session stops until a message."
        >
          {(id) => (
            <Select
              id={id}
              value={String(draft.terminate_after_minutes)}
              onChange={(v) => set({ terminate_after_minutes: Number(v) })}
              options={withValue(TERMINATE_PRESETS, draft.terminate_after_minutes).map((minutes) => ({
                value: String(minutes),
                label: span(minutes * 60),
                description:
                  minutes === MICROVM_DEFAULTS.terminate_after_minutes
                    ? "The default: time for CI to report"
                    : undefined,
              }))}
            />
          )}
        </Field>
      </div>
      <div className="grid gap-3 sm:grid-cols-2 sm:items-start">
        <Field
          label="Warm"
          hint="Started and suspended, so new sessions start in seconds."
          error={error("warm")}
        >
          {(id) => (
            <Input
              id={id}
              type="number"
              inputMode="numeric"
              min={MICROVM_LIMITS.warm[0]}
              max={MICROVM_LIMITS.warm[1]}
              value={draft.warm}
              onChange={(e) => set({ warm: Number(e.target.value) })}
            />
          )}
        </Field>
        <Field
          label="At most at once"
          hint="Running and suspended, warm ones too: what fits your account's quota."
          error={error("max_microvms")}
        >
          {(id) => (
            <Input
              id={id}
              type="number"
              inputMode="numeric"
              min={MICROVM_LIMITS.max_microvms[0]}
              max={MICROVM_LIMITS.max_microvms[1]}
              value={draft.max_microvms}
              onChange={(e) => set({ max_microvms: Number(e.target.value) })}
            />
          )}
        </Field>
      </div>
      <div className="flex items-center justify-between gap-4 text-[13.5px] text-ink-2">
        <span>
          Run sessions here first
          <span className="block text-[12.5px] leading-relaxed text-ink-4">
            Sessions any of {w.name}'s runners could run start here before the others, while it has room.
          </span>
        </span>
        <Switch
          checked={!!draft.first}
          onChange={(v) => set({ first: v || undefined })}
          label="Run sessions here first"
        />
      </div>
      {!more ? (
        <button
          type="button"
          onClick={() => setMore(true)}
          className="self-start text-[12.5px] text-ink-3 underline underline-offset-2 hover:text-ink"
        >
          Network, role, encryption and logs
        </button>
      ) : (
        <fieldset className="flex flex-col gap-3">
          <legend className="mb-2 text-[12.5px] font-medium text-ink-2">
            Network, role, encryption and logs
          </legend>
          <Field
            label="Egress connectors"
            hint="One ARN a line: a connector of your VPC's, say. None: Lambda's public internet."
            error={error("egress_connectors")}
          >
            {(id) => (
              <Textarea
                id={id}
                rows={2}
                className="font-mono text-[12.5px]"
                placeholder="arn:aws:lambda:us-east-1:123456789012:network-connector:nc-0a1b2c3d"
                value={egress}
                onChange={(e) => {
                  setEgress(e.target.value);
                  const list = connectors(e.target.value);
                  // None: unset, as the server keeps it.
                  set({ egress_connectors: list.length ? list : undefined });
                }}
              />
            )}
          </Field>
          <Field
            label="Execution role"
            hint="Agents in its microVMs can use its permissions: give it only what they should have. None: no AWS credentials in them."
            error={error("execution_role_arn")}
          >
            {(id) => (
              <Input
                id={id}
                className="font-mono text-[13px]"
                placeholder="none"
                value={draft.execution_role_arn ?? ""}
                onChange={(e) => set({ execution_role_arn: e.target.value.trim() || undefined })}
              />
            )}
          </Field>
          <div className="grid gap-3 sm:grid-cols-2 sm:items-start">
            <Field label="KMS key" hint="None: an AWS owned key." error={error("kms_key_arn")}>
              {(id) => (
                <Input
                  id={id}
                  className="font-mono text-[13px]"
                  placeholder="none"
                  value={draft.kms_key_arn ?? ""}
                  onChange={(e) => set({ kms_key_arn: e.target.value.trim() || undefined })}
                />
              )}
            </Field>
            <Field label="Log group" hint="None: Lambda's own, for the image." error={error("log_group")}>
              {(id) => (
                <Input
                  id={id}
                  className="font-mono text-[13px]"
                  placeholder="/aws/lambda-microvms/fctl"
                  value={draft.log_group ?? ""}
                  onChange={(e) => set({ log_group: e.target.value.trim() || undefined })}
                />
              )}
            </Field>
          </div>
        </fieldset>
      )}
      <p
        className="rounded-lg bg-sunken px-3.5 py-3 text-[12.5px] leading-relaxed text-ink-3"
        aria-live="polite"
      >
        {settingsWords(draft)}
      </p>
      {server && !server.field && <Banner tone="error">{server.message}</Banner>}
      <div className="flex justify-end gap-2">
        {changed && (
          <Button
            type="button"
            variant="ghost"
            onClick={() => {
              setDraft(saved);
              setEgress((saved.egress_connectors ?? []).join("\n"));
            }}
            disabled={save.isPending}
          >
            Cancel
          </Button>
        )}
        <Button type="submit" variant="primary" loading={save.isPending} disabled={!changed && !!m.settings}>
          Save
        </Button>
      </div>
    </form>
  );
}

/** One of two ways, as a card that says what it does: a radio of the group `name`. */
function Choice({
  name,
  on,
  title,
  body,
  onClick,
}: {
  name: string;
  on: boolean;
  title: string;
  body: ReactNode;
  onClick: () => void;
}) {
  const id = useId();
  return (
    <label
      className={cn(
        "flex cursor-pointer items-start gap-2.5 rounded-lg border px-3.5 py-3 transition-colors motion-reduce:transition-none has-[input:focus-visible]:shadow-[0_0_0_3px_var(--c-accent-soft)]",
        on ? "border-accent/60 bg-accent-soft/30" : "border-line hover:bg-hover",
      )}
    >
      <input
        type="radio"
        name={name}
        checked={on}
        onChange={onClick}
        aria-labelledby={`${id}-title`}
        aria-describedby={`${id}-body`}
        className="sr-only"
      />
      <span
        aria-hidden="true"
        className={cn(
          "mt-0.5 flex size-3.5 shrink-0 items-center justify-center rounded-full border",
          on ? "border-accent" : "border-line-strong",
        )}
      >
        {on && <span className="size-1.5 rounded-full bg-accent" />}
      </span>
      <span className="min-w-0">
        <span id={`${id}-title`} className="block text-[13.5px] font-medium text-ink">
          {title}
        </span>
        <span id={`${id}-body`} className="mt-1 block text-[12px] leading-relaxed text-ink-3">
          {body}
        </span>
      </span>
    </label>
  );
}
