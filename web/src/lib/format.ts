// Formatting helpers: relative times, durations, numbers, sizes.

import type * as G from "@/gen";
import { dateTimeFormat, timeOptions } from "./hour-cycle";

const rtf = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });

export function ago(ms: number | undefined | null, now = Date.now()): string {
  if (!ms) return "";
  const s = Math.round((ms - now) / 1000);
  const a = Math.abs(s);
  if (a < 45) return "just now";
  if (a < 3600) return rtf.format(Math.round(s / 60), "minute");
  if (a < 86_400) return rtf.format(Math.round(s / 3600), "hour");
  if (a < 7 * 86_400) return rtf.format(Math.round(s / 86_400), "day");
  return new Date(ms).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

/** Compact relative time for dense lists: "now", "4m", "3h", "2d", "Oct 3". */
export function agoShort(ms: number | undefined | null, now = Date.now()): string {
  if (!ms) return "";
  const a = Math.max(0, Math.round((now - ms) / 1000));
  if (a < 45) return "now";
  if (a < 3600) return `${Math.max(1, Math.round(a / 60))}m`;
  if (a < 86_400) return `${Math.round(a / 3600)}h`;
  if (a < 7 * 86_400) return `${Math.round(a / 86_400)}d`;
  return new Date(ms).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

/** [`agoShort`] to follow a word in a sentence: "Updated just now", "2m ago", "3h ago", "Oct 3". */
export function agoShortWords(ms: number | undefined | null, now = Date.now()): string {
  const short = agoShort(ms, now);
  if (short === "now") return "just now";
  return /^\d+[mhd]$/.test(short) ? `${short} ago` : short;
}

/** A full timestamp for tooltips: "Oct 27, 2026, 7:40 PM", "27 Oct 2026, 19:40". */
export function stamp(ms: number): string {
  return dateTimeFormat({ year: "numeric", month: "short", day: "numeric", ...timeOptions() }).format(ms);
}

export function duration(ms: number): string {
  if (ms < 1000) return `${Math.max(0, Math.round(ms))} ms`;
  const s = ms / 1000;
  if (s < 60) return `${s < 10 ? s.toFixed(1) : Math.round(s)} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${Math.round(s % 60)}s`;
  return `${Math.floor(m / 60)}h ${m % 60}m`;
}

const compact = new Intl.NumberFormat(undefined, { notation: "compact", maximumFractionDigits: 1 });
export const num = (n: number) => compact.format(n);

/** `912 B`, `245 KB`, `1.2 MB`: decimal units, as file managers (and fctl's Rust side) show them. */
export function bytes(n: number): string {
  if (n < 1000) return `${n} B`;
  if (n < 1e6) return `${Math.round(n / 1000)} KB`;
  if (n < 1e7) return `${(n / 1e6).toFixed(1)} MB`;
  if (n < 1e9) return `${Math.round(n / 1e6)} MB`;
  return `${(n / 1e9).toFixed(1)} GB`;
}

/** An amount of memory in MiB: "512 MiB", "8 GiB", "15.6 GiB" (GiB to a tenth from 1 GiB up). */
export function memory(mb: number): string {
  if (mb < 1024) return `${Math.round(mb)} MiB`;
  const tenths = Math.round((mb * 10) / 1024);
  return `${tenths % 10 === 0 ? tenths / 10 : (tenths / 10).toFixed(1)} GiB`;
}

/** "1 CPU", "4 CPUs". */
export const cpus = (n: number) => (n === 1 ? "1 CPU" : `${n} CPUs`);

/** What a runner gives sandboxes: "4 CPUs and 8 GiB by default, at most 10 CPUs and 15.6 GiB". */
export function sandboxLimits(l: G.SandboxLimits): string {
  // Hosts that cannot measure their memory and set no maximum send u32::MAX.
  const mem = (mb: number) => (mb >= 4_294_967_295 ? "unlimited memory" : memory(mb));
  return `${cpus(l.default.cpus)} and ${mem(l.default.memory_mb)} by default, at most ${cpus(l.max.cpus)} and ${mem(l.max.memory_mb)}`;
}

/** Whether a runner's free disk is below what its host keeps: no new session starts on it then. */
export function lowOnDisk(r: Pick<G.Runner, "disk_available_mb" | "min_free_disk_mb">): boolean {
  return (
    r.disk_available_mb != null && r.min_free_disk_mb != null && r.disk_available_mb < r.min_free_disk_mb
  );
}

/** Whether a runner is nearly out of disk: what its sessions write is about to fail. */
export function outOfDisk(r: Pick<G.Runner, "disk_room">): boolean {
  return r.disk_room === "out";
}

/**
 * Why the driver a connected runner's host uses can't start sandboxes, as its host last said ("fctl can't use
 * Docker: …"). Null while it can, while the runner is offline (what it said is old), and from hosts that don't say.
 */
export function driverProblem(r: Pick<G.Runner, "status" | "driver" | "drivers">): string | null {
  if (r.status !== "online" || !r.driver) return null;
  const d = r.drivers.find((x) => x.name === r.driver);
  if (!d || d.available) return null;
  return d.detail || "not available";
}

/** "12.3 GiB of disk free, below the 20 GiB it keeps free", as the CLI says it. */
export function diskBelow(freeMb: number, minFreeMb: number): string {
  return `${memory(freeMb)} of disk free, below the ${memory(minFreeMb)} it keeps free`;
}

/** A day as the locale writes it, without the year: "17 Nov", "Nov 17". */
export function day(ms: number): string {
  return new Date(ms).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

/** A time of day in the browser's language, on the clock picked in Settings: "7:40 PM", "19:40". */
export function clock(ms: number): string {
  return dateTimeFormat(timeOptions()).format(ms);
}

/**
 * [`clock`] around its time of day ("PM", "午後"), which a narrow column sets smaller, in the
 * locale's order: "7:40 " and "PM", "午後" and "7:40", or "19:40" alone.
 */
export function clockParts(ms: number): { before: string; period?: string; after: string } {
  const parts = dateTimeFormat(timeOptions()).formatToParts(ms);
  const at = parts.findIndex((p) => p.type === "dayPeriod");
  const text = (ps: Intl.DateTimeFormatPart[]) => ps.map((p) => p.value).join("");
  if (at < 0) return { before: text(parts), after: "" };
  return { before: text(parts.slice(0, at)), period: parts[at]?.value, after: text(parts.slice(at + 1)) };
}

/** A moment in full, to the second, for a time's tooltip: "Wed, Dec 2, 2026, 2:32:07 PM", "Wed 2 Dec 2026, 14:32:07". */
export function exact(ms: number): string {
  return dateTimeFormat({
    weekday: "short",
    year: "numeric",
    month: "short",
    day: "numeric",
    ...timeOptions(),
    second: "2-digit",
  }).format(ms);
}

/**
 * When something happened, as the new session page says it of a message: the time today
 * ("08:52"), "Yesterday at 22:40", the day this year ("27 Oct at 09:12"), else in full.
 */
export function when(ms: number, now = Date.now()): string {
  const midnight = (t: number) => new Date(t).setHours(0, 0, 0, 0);
  const days = Math.round((midnight(now) - midnight(ms)) / 86_400_000);
  if (days === 0) return clock(ms);
  if (days === 1) return `Yesterday at ${clock(ms)}`;
  if (new Date(ms).getFullYear() === new Date(now).getFullYear() && days > 0)
    return `${day(ms)} at ${clock(ms)}`;
  return stamp(ms);
}

export function until(ms: number, now = Date.now()): string {
  const s = Math.max(0, Math.round((ms - now) / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.ceil(s / 60)} min`;
  return `${Math.floor(s / 3600)}h ${Math.round((s % 3600) / 60)}m`;
}

export function initials(name: string): string {
  const parts = name.trim().split(/\s+/);
  return (
    ((parts[0]?.[0] ?? "") + (parts.length > 1 ? (parts[parts.length - 1]?.[0] ?? "") : "")).toUpperCase() ||
    "?"
  );
}

/** A stable hue for a person, from their id. */
export function hue(id: string): number {
  let h = 0;
  for (let i = 0; i < id.length; i++) h = (h * 31 + id.charCodeAt(i)) >>> 0;
  return h % 360;
}

/** "Chrome on macOS", from a user agent. */
export function browserName(ua?: string): string {
  if (!ua) return "Browser";
  const name = /Edg\//.test(ua)
    ? "Edge"
    : /Chrome\//.test(ua)
      ? "Chrome"
      : /Firefox\//.test(ua)
        ? "Firefox"
        : /Safari\//.test(ua)
          ? "Safari"
          : "Browser";
  const os = /iPhone|iPad/.test(ua)
    ? "iOS"
    : /Mac OS X/.test(ua)
      ? "macOS"
      : /Windows/.test(ua)
        ? "Windows"
        : /Android/.test(ua)
          ? "Android"
          : /Linux/.test(ua)
            ? "Linux"
            : "";
  return os ? `${name} on ${os}` : name;
}
