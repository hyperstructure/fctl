// A runner's AWS Lambda microVMs (docs/architecture.md#aws-lambda-microvms), as the web app says
// them: sizes, the while before a session's microVM suspends and before it goes, what each
// microVM does, the settings as a sentence, and the policy a host's role needs. The server checks
// the settings too (fctl_domain::microvm::check); these say what's wrong before a round trip.

import type * as G from "@/gen";
import { MICROVM_DEFAULTS, MICROVM_LIMITS, MICROVM_SIZES } from "@/gen/defaults";
import { agoShort, until } from "./format";

export const DRIVER = "lambda";

/** Whether a runner's host runs sessions in AWS Lambda microVMs. */
export const isMicrovmRunner = (r: Pick<G.Runner, "driver">) => r.driver === DRIVER;

/** The size with this baseline memory, if microVMs come in it. */
export const sizeOf = (memoryMb: number): G.MicrovmSize | undefined =>
  MICROVM_SIZES.find((s) => s.memory_mb === memoryMb);

/** `512 MiB`, `2 GiB`. */
export function mib(mb: number): string {
  return mb % 1024 === 0 ? `${mb / 1024} GiB` : `${mb} MiB`;
}

/** `1 vCPU`, `0.25 vCPU`, `2 vCPUs`. */
export function vcpus(milli: number): string {
  const n = milli / 1000;
  return `${n} vCPU${n > 1 ? "s" : ""}`;
}

/** `2 GiB, 1 vCPU`: a size's baseline. */
export const sizeWords = (s: G.MicrovmSize) => `${mib(s.memory_mb)}, ${vcpus(s.vcpu_milli)}`;

/** `8 GiB, 4 vCPUs`: what a size bursts to, four times its baseline. */
export function peakWords(s: G.MicrovmSize): string {
  const cpus = Math.ceil((s.vcpu_milli * 4) / 1000);
  return `${mib(s.memory_mb * 4)}, ${cpus} vCPU${cpus > 1 ? "s" : ""}`;
}

/** "90 seconds", "1 minute", "2 hours", "1h 30m", as fctl_domain::microvm::span says them. */
export function span(secs: number): string {
  const plural = (n: number, unit: string) => `${n} ${unit}${n === 1 ? "" : "s"}`;
  if (secs < 120 && secs % 60 !== 0) return plural(secs, "second");
  if (secs < 3600) return plural(Math.ceil(secs / 60), "minute");
  if (secs % 3600 === 0) return plural(secs / 3600, "hour");
  return `${Math.floor(secs / 3600)}h ${Math.floor((secs % 3600) / 60)}m`;
}

/** The whiles a session's microVM may wait before it suspends, in seconds. */
export const SUSPEND_PRESETS = [60, 90, 120, 300, 600, 1800, 3600];
/** And how long it may stay suspended, in minutes. */
export const TERMINATE_PRESETS = [5, 15, 30, 60, 120, 240, 420];

/** The presets, with `value` among them should it be another. */
export function withValue(presets: number[], value: number): number[] {
  return presets.includes(value) ? presets : [...presets, value].sort((a, b) => a - b);
}

/** Settings for a runner that has none, with an image fctl builds until someone chooses. */
export function defaultSettings(image: G.MicrovmImage): G.MicrovmSettings {
  return {
    image,
    memory_mb: MICROVM_DEFAULTS.memory_mb,
    suspend_after_secs: MICROVM_DEFAULTS.suspend_after_secs,
    terminate_after_minutes: MICROVM_DEFAULTS.terminate_after_minutes,
    warm: MICROVM_DEFAULTS.warm,
    max_microvms: MICROVM_DEFAULTS.max_microvms,
  };
}

/**
 * Settings as JSON that says what they say: keys sorted, and what is unset (absent, empty, off)
 * left out, as the server leaves it out. Two that say the same compare equal.
 */
export function settingsKey(s: G.MicrovmSettings): string {
  const canon = (v: unknown): unknown => {
    if (Array.isArray(v)) return v.map(canon);
    if (v && typeof v === "object")
      return Object.fromEntries(
        Object.entries(v)
          .filter(([, x]) => x !== undefined && x !== null && x !== false && !(Array.isArray(x) && !x.length))
          .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
          .map(([k, x]) => [k, canon(x)]),
      );
    return v;
  };
  return JSON.stringify(canon(s));
}

const ARN = {
  image: /^arn:aws[a-z-]*:lambda:[a-z0-9-]+:\d{12}:microvm-image:[A-Za-z0-9_-]{1,64}$/,
  role: /^arn:aws[a-z-]*:iam::\d{12}:role\/[A-Za-z0-9+=,.@_/-]+$/,
  connector: /^arn:aws[a-z-]*:lambda:[a-z0-9-]+:(aws|\d{12}):network-connector:[A-Za-z0-9:_-]+$/,
  kms: /^arn:aws[a-z-]*:kms:[a-z0-9-]+:\d{12}:(key|alias)\/[A-Za-z0-9/_:-]+$/,
};

/** The region an ARN names. */
export const regionOf = (arn: string) => arn.split(":")[3] || undefined;

/** What's wrong with settings, the field first, as the server would say it; `undefined` when nothing is. */
export function settingsProblem(s: G.MicrovmSettings): { field: string; message: string } | undefined {
  const within = (v: number, [lo, hi]: readonly number[]) => v >= (lo ?? 0) && v <= (hi ?? Infinity);
  if (s.image.kind === "own" && !ARN.image.test(s.image.arn.trim()))
    return {
      field: "image.arn",
      message: "Enter a microVM image's ARN: arn:aws:lambda:<region>:<account>:microvm-image:<name>",
    };
  // As the server takes it: up to 64 bytes, with no spaces.
  const version = s.image.kind === "own" ? s.image.version : undefined;
  if (
    version !== undefined &&
    (!version || new TextEncoder().encode(version).length > 64 || /\s/.test(version))
  )
    return {
      field: "image.version",
      message: "No spaces, and 64 characters at most",
    };
  if (s.image.kind === "managed") {
    if (!/^s3:\/\/[a-z0-9][a-z0-9.-]{1,61}[a-z0-9](\/.*)?$/.test(s.image.artifacts.trim()))
      return { field: "image.artifacts", message: "Enter an S3 location: s3://bucket/prefix" };
    if (!ARN.role.test(s.image.build_role_arn.trim()))
      return {
        field: "image.build_role_arn",
        message: "Enter an IAM role's ARN: arn:aws:iam::<account>:role/<name>",
      };
  }
  if (!sizeOf(s.memory_mb))
    return { field: "memory_mb", message: "Choose one of the sizes microVMs come in" };
  if (s.execution_role_arn && !ARN.role.test(s.execution_role_arn))
    return {
      field: "execution_role_arn",
      message: "Enter an IAM role's ARN: arn:aws:iam::<account>:role/<name>",
    };
  for (const c of s.egress_connectors ?? [])
    if (!ARN.connector.test(c))
      return {
        field: "egress_connectors",
        message: `${c} isn't a network connector's ARN: arn:aws:lambda:<region>:<account>:network-connector:<id>`,
      };
  if (s.kms_key_arn && !ARN.kms.test(s.kms_key_arn))
    return { field: "kms_key_arn", message: "Enter a KMS key's or alias's ARN" };
  if (s.image.kind === "own") {
    const region = regionOf(s.image.arn);
    const other = [...(s.egress_connectors ?? []), ...(s.kms_key_arn ? [s.kms_key_arn] : [])].find(
      (a) => regionOf(a) !== region,
    );
    if (other)
      return {
        field: other === s.kms_key_arn ? "kms_key_arn" : "egress_connectors",
        message: `This is in ${regionOf(other)}, and the image in ${region}: they must be in one region`,
      };
  }
  if (!within(s.suspend_after_secs, MICROVM_LIMITS.suspend_after_secs))
    return { field: "suspend_after_secs", message: "Suspend after 60 seconds to an hour" };
  if (!within(s.terminate_after_minutes, MICROVM_LIMITS.terminate_after_minutes))
    return { field: "terminate_after_minutes", message: "Let them go after 5 minutes to 7 hours" };
  if (!within(s.warm, MICROVM_LIMITS.warm)) return { field: "warm", message: "Keep 0 to 20 warm" };
  if (!within(s.max_microvms, MICROVM_LIMITS.max_microvms))
    return { field: "max_microvms", message: "Allow 1 to 1,000 at once" };
  if (s.warm > s.max_microvms)
    return { field: "warm", message: "Keep no more warm than the runner may have at once" };
  return undefined;
}

/** What the settings do, in a sentence or three, as people read them before they save. */
export function settingsWords(s: G.MicrovmSettings): string {
  const size = sizeOf(s.memory_mb);
  const parts = [
    size
      ? `Each session runs in a microVM of ${sizeWords(size)}, which bursts to ${peakWords(size)} as it needs.`
      : "",
    `It suspends once the session has waited ${span(s.suspend_after_secs)} with nothing running, and goes ${span(
      s.terminate_after_minutes * 60,
    )} later: a message before then resumes it as it was, one after carries the session on in a new one.`,
    s.warm > 0
      ? `${s.warm} ${s.warm === 1 ? "microVM waits" : "microVMs wait"} warm for new sessions, of ${s.max_microvms} at most.`
      : `None wait warm: new sessions start in a microVM of their own, of ${s.max_microvms} at most.`,
  ];
  if (s.first) parts.push("Sessions run here before the workspace's other runners.");
  return parts.filter(Boolean).join(" ");
}

/** A runner's microVMs by what they do, and the room left. */
export function counts(r?: G.MicrovmReport) {
  const running = r?.running ?? 0;
  const suspended = r?.suspended ?? 0;
  const warm = r?.warm ?? 0;
  const changing = r?.changing ?? 0;
  const max = r?.max ?? 0;
  const used = running + suspended + warm + changing;
  return { running, suspended, warm, changing, max, used, free: Math.max(0, max - used) };
}

/** `3 running`, `4 suspended`, `2 warm`: what its microVMs do, leaving out what is none. */
export function countParts(r?: G.MicrovmReport): string[] {
  const c = counts(r);
  return [
    c.running ? `${c.running} running` : "",
    c.suspended ? `${c.suspended} suspended` : "",
    c.warm ? `${c.warm} warm` : "",
    c.changing ? `${c.changing} changing` : "",
  ].filter(Boolean);
}

/** `3 running · 4 suspended · 2 warm`, leaving out what is none. */
export function countWords(r?: G.MicrovmReport): string {
  const parts = countParts(r);
  return parts.length ? parts.join(" · ") : "No microVMs";
}

/**
 * What a microVM does, as a phrase: `Running for 5m`, `Warm, just started`,
 * `Suspended for 3m · goes in 55 min`; `state` alone for its icon's title.
 */
export function vmWords(vm: G.MicrovmVm, now = Date.now()): { state: string; text: string } {
  const short = agoShort(vm.since, now);
  // `for 5m`, or `, just started` within its first minute.
  const lasted = (fresh: string) => (short === "now" ? fresh : ` for ${short}`);
  const warm = !vm.session;
  switch (vm.state) {
    case "starting":
      return { state: "Starting", text: "Starting" };
    case "running":
      return { state: "Running", text: `Running${lasted(", just started")}` };
    case "suspending":
      return { state: "Suspending", text: "Suspending" };
    case "suspended": {
      if (warm) return { state: "Warm", text: `Warm${lasted(", just started")}` };
      const goes = vm.terminates_at ? ` · goes in ${until(vm.terminates_at, now)}` : "";
      return { state: "Suspended", text: `Suspended${lasted(" just now")}${goes}` };
    }
    case "resuming":
      return { state: "Resuming", text: "Resuming" };
    case "terminating":
      return { state: "Going", text: "Going" };
  }
  return { state: vm.state, text: vm.state };
}

/** How much of its 8 hours a microVM has had, 0 to 1. */
export function lifeUsed(vm: G.MicrovmVm, now = Date.now()): number {
  const life = vm.ends_at - vm.started_at;
  return life > 0 ? Math.min(1, Math.max(0, (now - vm.started_at) / life)) : 0;
}

/** The image's name from its ARN. */
export const imageName = (arn: string) => arn.split(":").pop() ?? arn;

/** The image as a line: `fctl-sandbox 3.0 · fctl 0.40.0`, and its state in words. */
export function imageWords(i: G.MicrovmImageReport): {
  name: string;
  state: string;
  tone: "ok" | "busy" | "warn";
} {
  const name = [imageName(i.arn), i.version, i.fctl_version && `fctl ${i.fctl_version}`]
    .filter(Boolean)
    .join(" · ");
  switch (i.status) {
    case "ready":
      return { name, state: "Ready", tone: "ok" };
    case "building":
      return {
        name,
        state: `Lambda builds it for fctl ${i.building ?? "its new version"}${i.version ? ": sessions run on the version before meanwhile" : ""}`,
        tone: "busy",
      };
    case "failed":
      return { name, state: i.error ?? "Its last build failed", tone: "warn" };
    case "missing":
      return { name, state: i.error ?? "It has no version to run", tone: "warn" };
  }
  return { name, state: i.status, tone: "warn" };
}

/**
 * The policy a host's role needs to run sessions in microVMs, in `region` and `account` (a
 * placeholder where unknown): run, follow, suspend, resume and let go of them, make tokens to
 * their endpoints, pass the network connectors and roles it runs them with, read their image, and,
 * for one fctl builds, build it and put what it builds it from in the bucket.
 */
export function hostPolicy({
  region = "REGION",
  account = "ACCOUNT_ID",
  artifacts,
  roles = [],
}: {
  region?: string;
  account?: string;
  /** `s3://bucket/prefix`, for an image fctl builds. */
  artifacts?: string;
  /** The build and execution roles it passes. */
  roles?: string[];
}): string {
  const statements: object[] = [
    {
      Sid: "MicroVMs",
      Effect: "Allow",
      Action: [
        "lambda:RunMicrovm",
        "lambda:GetMicrovm",
        "lambda:ListMicrovms",
        "lambda:SuspendMicrovm",
        "lambda:ResumeMicrovm",
        "lambda:TerminateMicrovm",
        "lambda:CreateMicrovmAuthToken",
      ],
      Resource: "*",
    },
    {
      Sid: "Images",
      Effect: "Allow",
      Action: [
        "lambda:GetMicrovmImage",
        "lambda:GetMicrovmImageVersion",
        ...(artifacts ? ["lambda:UpdateMicrovmImage"] : []),
      ],
      Resource: `arn:aws:lambda:${region}:${account}:microvm-image:*`,
    },
    // Lambda authorizes passing a network connector, and creating an image,
    // on no resource: a statement that names one never allows them.
    {
      Sid: "Connectors",
      Effect: "Allow",
      Action: "lambda:PassNetworkConnector",
      Resource: "*",
    },
  ];
  if (artifacts)
    statements.push({
      Sid: "CreateImage",
      Effect: "Allow",
      Action: "lambda:CreateMicrovmImage",
      Resource: "*",
    });
  if (roles.length || artifacts)
    statements.push({
      Sid: "Roles",
      Effect: "Allow",
      Action: "iam:PassRole",
      Resource: roles.length ? roles : [`arn:aws:iam::${account}:role/fctl-microvm-*`],
    });
  if (artifacts) {
    const path = artifacts.replace(/^s3:\/\//, "").replace(/\/+$/, "");
    statements.push({
      Sid: "Artifacts",
      Effect: "Allow",
      Action: "s3:PutObject",
      Resource: `arn:aws:s3:::${path}/*`,
    });
  }
  return JSON.stringify({ Version: "2012-10-17", Statement: statements }, null, 2);
}
