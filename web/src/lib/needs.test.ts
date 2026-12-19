import { describe, expect, it } from "vitest";
import type * as G from "@/gen";
import { needSays, needsOf } from "./needs";

const NOW = Date.UTC(2026, 10, 7, 8, 10);
let n = 0;
function session(more: Partial<G.Session> = {}): G.Session {
  n++;
  return {
    id: `ses_${n}`,
    project_id: "prj_shop",
    project_slug: "shop",
    number: n,
    title: `Session ${n}`,
    status: "running",
    created_by: { id: "usr_noor", name: "Noor Haddad" },
    created_at: n,
    updated_at: n,
    stats: {} as G.SessionStats,
    archived: false,
    ...more,
  } as G.Session;
}
const pr = (number: number, more: Partial<G.PullRequestRef> = {}): G.PullRequestRef => ({
  number,
  url: `https://github.com/acme/shop/pull/${number}`,
  state: "open",
  ...more,
});

describe("what needs you", () => {
  it("puts questions first, then failures, failed checks, finished pull requests, replies and pauses", () => {
    const asking = session({
      status: "idle",
      status_reason: "Waiting for a message",
      question: { text: "Keep øre?", asked_at: NOW - 60_000 },
    });
    const failed = session({ status: "failed", ended_at: NOW - 3_600_000 });
    const checks = session({
      status: "idle",
      pull_requests: [pr(1, { checks: { passed: 1, failed: 1, pending: 0 } as G.PullRequestChecks })],
    });
    const ready = session({ status: "stopped", ended_at: NOW - 5 * 3_600_000, pull_requests: [pr(843)] });
    const waiting = session({ status: "idle", status_reason: "Waiting for a message" });
    const paused = session({ status: "paused" });
    const working = session({ status: "running", pull_requests: [pr(9)] });
    const needs = needsOf("usr_noor", [paused, waiting, ready, checks, failed, asking, working], NOW);
    expect(needs.map((x) => [x.s.id, x.kind])).toEqual([
      [asking.id, "asking"],
      [failed.id, "failed"],
      [checks.id, "checks"],
      [ready.id, "ready"],
      [waiting.id, "waiting"],
      [paused.id, "paused"],
    ]);
    expect(needs.map(needSays)).toEqual([
      "Keep øre?",
      "Failed",
      "Checks failed on #1",
      "#843 is ready for you",
      "Waiting for your reply",
      "Paused on a usage limit",
    ]);
  });

  it("waits for no reply once its pull requests are all merged or closed", () => {
    const idle = { status: "idle", status_reason: "Waiting for a message" } as const;
    const merged = session({ ...idle, pull_requests: [pr(452, { state: "merged" })] });
    const closed = session({
      ...idle,
      pull_requests: [pr(3, { state: "merged" }), pr(4, { state: "closed" })],
    });
    const draft = session({
      ...idle,
      pull_requests: [pr(5, { state: "merged" }), pr(6, { state: "draft" })],
    });
    const unknown = session({
      ...idle,
      pull_requests: [pr(7, { state: "merged" }), pr(8, { state: undefined })],
    });
    const open = session({ ...idle, pull_requests: [pr(9, { state: "merged" }), pr(10)] });
    const none = session(idle);
    const needs = needsOf("usr_noor", [merged, closed, draft, unknown, open, none], NOW);
    expect(needs.map((x) => [x.s.id, x.kind])).toEqual([
      [open.id, "ready"],
      [draft.id, "waiting"],
      [unknown.id, "waiting"],
      [none.id, "waiting"],
    ]);
  });

  it("waits for a reply to a message sent after its pull requests merged", () => {
    const idle = { status: "idle", status_reason: "Waiting for a message" } as const;
    const at = NOW - 3_600_000;
    const landed = [
      pr(1, { state: "merged", state_changed_at: at - 60_000 }),
      pr(2, { state: "closed", state_changed_at: at }),
    ];
    const before = session({ ...idle, pull_requests: landed, messaged_at: at - 1, requested_at: at - 1 });
    const after = session({ ...idle, pull_requests: landed, messaged_at: at + 1, requested_at: at + 1 });
    // A pull request merged at a time nobody knows: a message may have come after it.
    const untimed = session({
      ...idle,
      pull_requests: [pr(3, { state: "merged" })],
      messaged_at: at,
      requested_at: at,
    });
    expect(needsOf("usr_noor", [before, after, untimed], NOW).map((x) => [x.s.id, x.kind])).toEqual([
      [after.id, "waiting"],
      [untimed.id, "waiting"],
    ]);
  });

  it("waits for no reply when a message after the merge only answered its agent's question", () => {
    const idle = { status: "idle", status_reason: "Waiting for a message" } as const;
    const at = NOW - 3_600_000;
    const landed = [pr(493, { state: "merged", state_changed_at: at })];
    // It asked whether to re-run the deploy, and heard back: its agent finished what it asked for.
    const answered = session({
      ...idle,
      pull_requests: landed,
      messaged_at: at + 60_000,
      requested_at: at - 60_000,
    });
    const neverAsked = session({ ...idle, pull_requests: landed, messaged_at: at + 60_000 });
    // Someone asked it for more after the merge, then answered what its agent asked about that: the reply is theirs.
    const more = session({
      ...idle,
      pull_requests: landed,
      messaged_at: at + 120_000,
      requested_at: at + 60_000,
    });
    expect(needsOf("usr_noor", [answered, neverAsked, more], NOW).map((x) => [x.s.id, x.kind])).toEqual([
      [more.id, "waiting"],
    ]);
  });

  it("is about their sessions and those they follow, once each, as they are now", () => {
    const grace = { id: "usr_grace", name: "Grace" };
    const theirs = session({ status: "idle", status_reason: "Waiting for a message", created_by: grace });
    const followed = { ...theirs, id: "ses_followed", following: true };
    const before = session({ status: "idle", status_reason: "Waiting for a message" });
    const after = { ...before, status: "running" as const, updated_at: before.updated_at + 1 };
    expect(needsOf("usr_noor", [theirs, followed, before, after], NOW).map((x) => x.s.id)).toEqual([
      "ses_followed",
    ]);
  });

  it("leaves out the sessions an autopilot started, which it looks after, unless you follow them", () => {
    const autopilot = { role: "crew", project_id: "prj_shop", project_slug: "shop" } as const;
    const crew = session({ status: "idle", autopilot, created_by: { id: "usr_noor", name: "Noor Haddad" } });
    const followed = session({ status: "idle", autopilot, following: true });
    expect(needsOf("usr_noor", [crew, followed], NOW).map((x) => x.s.id)).toEqual([followed.id]);
    expect(needsOf("usr_noor", [crew, followed], NOW, new Set(["prj_shop"])).map((x) => x.s.id)).toEqual([
      followed.id,
    ]);
  });

  it("counts the sessions of an autopilot that is paused or off, which nobody looks after", () => {
    const autopilot = { role: "crew", project_id: "prj_shop", project_slug: "shop" } as const;
    const asking = session({
      status: "idle",
      autopilot,
      created_by: { id: "usr_noor", name: "Noor Haddad" },
      question: { text: "Which domain?", asked_at: NOW },
    });
    expect(needsOf("usr_noor", [asking], NOW, new Set()).map((x) => x.kind)).toEqual(["asking"]);
  });

  it("leaves out an autopilot's own session, which rests between wakes, unless its agent asks something", () => {
    const autopilot = { role: "pilot", project_id: "prj_shop", project_slug: "shop" } as const;
    const resting = session({
      status: "idle",
      status_reason: "Waiting for a message",
      autopilot,
      following: true,
    });
    const failed = session({ status: "failed", ended_at: NOW - 60_000, autopilot, following: true });
    const paused = session({ status: "paused", autopilot, following: true });
    const asking = session({
      status: "idle",
      autopilot,
      following: true,
      question: { text: "Which domain?", asked_at: NOW },
    });
    const all = [resting, failed, paused, asking];
    for (const piloted of [undefined, new Set(["prj_shop"]), new Set<string>()])
      expect(needsOf("usr_noor", all, NOW, piloted).map((x) => x.s.id)).toEqual([asking.id]);
  });

  it("is nothing until it is known who you are, since the lists hold other people's sessions", () => {
    const asking = session({ status: "idle", question: { text: "Keep øre?", asked_at: NOW } });
    expect(needsOf(undefined, [asking], NOW)).toEqual([]);
    expect(needsOf("usr_noor", [asking], NOW)).toHaveLength(1);
  });

  it("leaves out drafts, archived sessions, review agents' and failures from before yesterday", () => {
    const draft = session({ status: "stopped", pull_requests: [pr(2, { state: "draft" })] });
    const archived = session({ status: "idle", status_reason: "Waiting for a message", archived: true });
    const old = session({ status: "failed", ended_at: NOW - 2 * 86_400_000 });
    const review = session({
      status: "idle",
      status_reason: "Waiting for a message",
      review: {} as G.SessionReview,
    });
    expect(needsOf("usr_noor", [draft, archived, old, review], NOW)).toEqual([]);
  });
});
