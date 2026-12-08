import { describe, expect, it } from "vitest";
import type * as G from "@/gen";
import {
  atWork,
  checkInWords,
  DIRECTIONS,
  defaultPowers,
  glance,
  handoffChoice,
  handoffHere,
  handoffWords,
  hasPlaceholders,
  movedOn,
  paused,
  pausedHere,
  phase,
  planDone,
  runnerAway,
  sentence,
  sessionWord,
  splitBriefing,
  splitCrewNote,
  splitTask,
  wakeLead,
  wakeText,
  wokeLine,
} from "./autopilot";
import { clock } from "./format";

const NOW = Date.UTC(2026, 10, 9, 14, 0);

function autopilot(more: Partial<G.Autopilot> = {}): G.Autopilot {
  return {
    project_id: "prj_shop",
    project_slug: "shop",
    scope: "project",
    state: "on",
    owner: { id: "usr_noor", name: "Noor Haddad" },
    keep_owner: false,
    fresh_asked: false,
    direction: "Ship the checkout.",
    direction_at: NOW - 86_400_000,
    powers: ["settings", "schedules"],
    check_in_minutes: 60,
    crew_max: 3,
    wake_at: NOW + 25 * 60_000,
    wake_reason: "check_in",
    check_ins: 4,
    notes: [],
    asks: [],
    crew: [],
    crew_total: 0,
    can: { steer: true, secrets: true, read: true },
    created_at: NOW - 86_400_000,
    updated_at: NOW,
    ...more,
  };
}

const ask = (status: G.AutopilotAskStatus): G.AutopilotAsk => ({
  id: `apa_${status}`,
  kind: "question",
  text: "Which provider?",
  status,
  created_at: NOW,
});

describe("where an autopilot stands", () => {
  it("is at work while its own session works", () => {
    const a = autopilot({ session: { id: "ses_1", number: 7, status: "running", started_at: NOW } });
    expect(atWork(a)).toBe(true);
    expect(phase(a, NOW)).toMatchObject({ tone: "accent", word: "At work" });
    expect(phase(a, NOW).line).toBe("The autopilot works in session #7 now.");
  });

  it("says a fresh session people asked for takes over once its turn ends", () => {
    const session = { id: "ses_1", number: 7, status: "running" as const, started_at: NOW };
    expect(phase(autopilot({ session, fresh_asked: true }), NOW).line).toBe(
      "The autopilot works in session #7 now. A fresh session takes over once this turn ends.",
    );
    // Between turns, it takes over as fctl wakes it.
    const resting = autopilot({
      session: { ...session, status: "idle" },
      fresh_asked: true,
      wake_at: NOW,
      wake_reason: "fresh",
    });
    expect(phase(resting, NOW).line).toBe("A fresh session takes over now.");
    // With something else that wakes it, which the control plane may name first.
    expect(phase({ ...resting, wake_reason: "crew" }, NOW).line).toBe("A fresh session takes over now.");
  });

  it("says when its session's runner went away, and that it doesn't wait for it", () => {
    const away = NOW - 12 * 60_000;
    const session = {
      id: "ses_1",
      number: 7,
      status: "running" as const,
      started_at: NOW - 3_600_000,
      runner: { id: "rnr_1", name: "laptop" },
      runner_away_since: away,
    };
    const a = autopilot({ session });
    expect(runnerAway(a)).toBe(away);
    expect(phase(a, NOW)).toEqual({
      tone: "blue",
      word: "Runner away",
      line: `The autopilot's session #7 is on runner laptop, which hasn't been heard from since ${clock(away)}. The autopilot doesn't wait for that runner. As something next wakes it, a fresh session takes over on another runner, where one online would run it.`,
    });
    // A fresh session people asked for doesn't wait for its turn to end.
    expect(phase(autopilot({ session, fresh_asked: true }), NOW, "ses_1").line).toBe(
      `This session is on runner laptop, which hasn't been heard from since ${clock(away)}. A fresh session takes over on another runner as soon as one online would run it.`,
    );
    // Paused, it wakes for nothing: that comes first.
    expect(runnerAway(autopilot({ session, state: "paused" }))).toBeUndefined();
    expect(phase(autopilot({ session, state: "paused", paused_at: NOW }), NOW).word).toBe("Paused");
  });

  it("wakes, and starts, in its session", () => {
    const a = autopilot({ session: { id: "ses_1", number: 7, status: "provisioning", started_at: NOW } });
    expect(phase(a, NOW)).toMatchObject({ word: "Waking", line: "The autopilot's session #7 is starting." });
  });

  it("says this session in the session it works in, and only there", () => {
    const working = autopilot({ session: { id: "ses_1", number: 7, status: "running", started_at: NOW } });
    expect(phase(working, NOW, "ses_1").line).toBe("The autopilot works in this session now.");
    expect(phase(working, NOW, "ses_0").line).toBe("The autopilot works in session #7 now.");
    const waking = autopilot({ session: { id: "ses_1", number: 7, status: "queued", started_at: NOW } });
    expect(phase(waking, NOW, "ses_1").line).toBe("This session is starting.");
  });

  it("counts its plan's checklist", () => {
    expect(planDone("- [x] Board\n- [ ] Deals\n  * [X] Stages\nNotes")).toEqual({ checked: 2, of: 3 });
    expect(planDone("Just prose")).toBeUndefined();
    expect(planDone(undefined)).toBeUndefined();
  });

  it("waits for people while it asks, and goes on meanwhile", () => {
    const a = autopilot({ asks: [ask("open"), ask("answered")] });
    const p = phase(a, NOW);
    expect(p).toMatchObject({ tone: "blue", word: "Waiting for you" });
    expect(p.line).toMatch(
      /^The autopilot asks you one thing, and goes on with what it can meanwhile\. It checks in at /,
    );
  });

  it("says when it checks in, or wakes as it asked", () => {
    expect(phase(autopilot(), NOW).line).toMatch(
      /^The autopilot checks in at .*, unless something needs it sooner\.$/,
    );
    expect(phase(autopilot({ wake_reason: "asked" }), NOW).line).toMatch(
      /^The autopilot wakes at .*, as it asked/,
    );
    expect(phase(autopilot({ wake_at: NOW + 10_000, wake_reason: "crew" }), NOW).line).toBe(
      "The autopilot wakes now for what's new.",
    );
  });

  it("says who paused it, and why", () => {
    const a = autopilot({
      state: "paused",
      paused_by: { id: "usr_noor", name: "Noor Haddad" },
      paused_at: NOW - 120_000,
      paused_reason: "Launch week",
    });
    expect(phase(a, NOW)).toMatchObject({ tone: "pink", word: "Paused" });
    expect(phase(a, NOW).line).toBe(
      "Noor Haddad paused the autopilot 2 minutes ago: Launch week. The autopilot wakes again once someone resumes it.",
    );
  });

  it("tells a pause of its own from fctl's and a person's", () => {
    const at = { state: "paused" as const, paused_at: NOW - 2 * 3_600_000 };
    const itself = autopilot({ ...at, pauser: "itself", paused_reason: "Waiting for the Stripe keys." });
    expect(paused(itself, NOW)).toEqual({
      who: "The autopilot paused itself",
      when: "2 hours ago",
      reason: "Waiting for the Stripe keys.",
      itself: true,
    });
    expect(phase(itself, NOW).line).toBe(
      "The autopilot paused itself 2 hours ago: Waiting for the Stripe keys. The autopilot wakes again once someone resumes it.",
    );
    const fctl = autopilot({ ...at, pauser: "fctl", paused_reason: "Its project is archived." });
    expect(paused(fctl, NOW)).toMatchObject({ who: "fctl paused the autopilot", itself: false });
    // A person whose account is gone.
    expect(paused(autopilot({ ...at, pauser: "person", paused_reason: "Launch week" }), NOW).who).toBe(
      "Someone paused the autopilot",
    );
    // A pause from before fctl said who, with or without a reason.
    expect(paused(autopilot({ ...at, paused_reason: "Its project is archived." }), NOW).who).toBe(
      "The autopilot paused",
    );
    expect(paused(autopilot(at), NOW).who).toBe("The autopilot paused");
  });

  it("is paused here only in the session it works in", () => {
    const session = { id: "ses_2", number: 20, status: "idle" as const, started_at: NOW };
    expect(pausedHere(autopilot({ session, state: "paused" }), "ses_2")).toBe(true);
    expect(pausedHere(autopilot({ session, state: "paused" }), "ses_1")).toBe(false);
    expect(pausedHere(autopilot({ session }), "ses_2")).toBe(false);
    expect(pausedHere(autopilot({ session, state: "off" }), "ses_2")).toBe(false);
    expect(pausedHere(undefined, "ses_2")).toBe(false);
  });

  it("ends a reason as a sentence", () => {
    expect(sentence("Launch week")).toBe("Launch week.");
    expect(sentence("Done!")).toBe("Done!");
    expect(sentence(" Waiting for the keys. ")).toBe("Waiting for the keys.");
  });
});

describe("an earlier session of its own", () => {
  const session = { id: "ses_2", number: 20, status: "running" as const, started_at: NOW };

  it("names the session it works in now, from an earlier one", () => {
    expect(movedOn(autopilot({ session }), "ses_1")).toEqual(session);
    // Paused, it still wakes there once resumed.
    expect(movedOn(autopilot({ session, state: "paused" }), "ses_1")).toEqual(session);
  });

  it("names none in the session it works in, while off, or before it has one", () => {
    expect(movedOn(autopilot({ session }), "ses_2")).toBeUndefined();
    expect(movedOn(autopilot({ session, state: "off" }), "ses_1")).toBeUndefined();
    expect(movedOn(autopilot(), "ses_1")).toBeUndefined();
    expect(movedOn(undefined, "ses_1")).toBeUndefined();
  });

  it("knows where a fresh session takes over from the session it works in now", () => {
    const sized = autopilot({ session, handoff_at: 400_000 });
    expect(handoffHere(sized, "ses_2")).toBe(400_000);
    // Paused, it still hands off at its next wake once resumed.
    expect(handoffHere({ ...sized, state: "paused" }, "ses_2")).toBe(400_000);
  });

  it("knows none for an earlier session, while off, or after 12 hours alone", () => {
    const sized = autopilot({ session, handoff_at: 400_000 });
    expect(handoffHere(sized, "ses_1")).toBeUndefined();
    expect(handoffHere({ ...sized, state: "off" }, "ses_2")).toBeUndefined();
    expect(handoffHere(autopilot({ session }), "ses_2")).toBeUndefined();
    expect(handoffHere(undefined, "ses_2")).toBeUndefined();
  });

  it("says how that session stands, in a word", () => {
    expect(sessionWord(autopilot({ session }))).toEqual({ tone: "accent", word: "At work" });
    expect(sessionWord(autopilot({ session: { ...session, status: "provisioning" } }))).toEqual({
      tone: "accent",
      word: "Waking",
    });
    expect(sessionWord(autopilot({ session: { ...session, status: "idle" } }))).toEqual({
      tone: "ink",
      word: "Resting",
    });
    expect(sessionWord(autopilot({ session, state: "paused" }))).toEqual({ tone: "pink", word: "Paused" });
    // It takes no message: fctl starts a fresh one at its next wake.
    expect(sessionWord(autopilot({ session: { ...session, status: "failed" } }))).toEqual({
      tone: "danger",
      word: "Failed",
    });
  });
});

describe("what woke it", () => {
  const wake = (more: Partial<G.AutopilotWake>): G.AutopilotWake => ({
    reasons: [],
    notes: 0,
    answers: 0,
    direction: false,
    ...more,
  });

  it("names notes, answers and sessions", () => {
    expect(wakeText(wake({ reasons: ["check_in"] }))).toBe("the check-in");
    expect(wakeText(wake({ reasons: ["resumed", "steered"], notes: 1 }))).toBe(
      "being resumed and a new note",
    );
    expect(wakeText(wake({ reasons: ["steered"], notes: 2 }))).toBe("2 new notes");
    expect(wakeText(wake({ reasons: ["steered"], direction: true }))).toBe("a new direction");
    expect(
      wakeText(
        wake({
          reasons: ["answered", "crew"],
          answers: 1,
          crew: [{ id: "ses_9", number: 41, title: "Board" }],
        }),
      ),
    ).toBe("an answer and session #41");
    expect(wakeText(wake({}))).toBe("the check-in");
    // The checks on the base branch after its sessions' merges.
    expect(wakeText(wake({ reasons: ["merge_checks"], merge_checks: 1 }))).toBe("a merge's checks");
    expect(wokeLine(wake({ reasons: ["crew", "merge_checks"], merge_checks: 2 }))).toBe(
      "Woke for the autopilot's sessions and 2 merges' checks",
    );
    expect(wakeText(wake({ reasons: ["merge_checks"] }))).toBe("merges' checks");
    // The sessions people started that it manages.
    expect(
      wokeLine(
        wake({ reasons: ["crew", "others"], others: [{ id: "ses_8", number: 38, title: "Wishlists" }] }),
      ),
    ).toBe("Woke for the autopilot's sessions and people's session #38");
    expect(wakeText(wake({ reasons: ["others"] }))).toBe("people's sessions");
    // Its own session's runner went away before its turn ended.
    expect(wokeLine(wake({ reasons: ["away"] }))).toBe(
      "Woke as the runner of the autopilot's session went away",
    );
    expect(wokeLine(wake({ reasons: ["crew", "away"] }))).toBe(
      "Woke for the autopilot's sessions and the runner of the autopilot's session going away",
    );
  });

  it("says a start or a resume alone as its log does", () => {
    expect(wokeLine(wake({ reasons: ["resumed"] }))).toBe("Woke as the autopilot was resumed");
    expect(wokeLine(wake({ reasons: ["started"] }))).toBe("Woke as the autopilot was put on");
    expect(wokeLine(wake({ reasons: ["resumed", "steered"], notes: 2 }))).toBe(
      "Woke for being resumed and 2 new notes",
    );
    expect(wokeLine(wake({ reasons: ["check_in"] }))).toBe("Woke for the check-in");
    expect(wokeLine(wake({ reasons: ["woken"] }))).toBe("Woke as someone woke the autopilot");
    expect(wokeLine(wake({ reasons: ["moved"] }))).toBe(
      "Woke as the autopilot was moved to another Claude subscription",
    );
    expect(wokeLine(wake({ reasons: ["moved", "crew"] }))).toBe(
      "Woke for being moved to another Claude subscription and the autopilot's sessions",
    );
    expect(wokeLine(wake({ reasons: ["fresh"] }))).toBe("Woke as someone asked for a fresh session");
    expect(wokeLine(wake({ reasons: ["crew", "fresh"] }))).toBe(
      "Woke for the autopilot's sessions and someone asking for a fresh session",
    );
  });

  it("says a fresh session took over, apart from a start", () => {
    const briefing =
      "You are the autopilot of the project Shop (shop): an agent…\n\n## Where to take it\n\nShip it.\n\n## How you work\n\n- …\n---\n\n";
    expect(
      wakeLead(`${briefing}fctl woke you, the autopilot: you were put on.`, wake({ reasons: ["started"] })),
    ).toBe("The autopilot was put on: it reads the brief, then plans the work.");
    expect(
      wakeLead(
        `${briefing}You take over from your last session, shop#12: people asked for a fresh session…\n\nfctl woke you…`,
        wake({ reasons: ["fresh"] }),
      ),
    ).toBe("A fresh session takes over: it reads the brief, then goes on from the autopilot's plan and log.");
    expect(wakeLead("fctl woke you, the autopilot: someone woke you.", wake({ reasons: ["woken"] }))).toBe(
      "Someone woke the autopilot: it reads what's new, then goes on.",
    );
    expect(wakeLead("fctl woke you…", wake({ reasons: ["check_in"] }))).toBe("For the check-in.");
  });
});

describe("an autopilot's messages", () => {
  it("sets its briefing's direction apart from what woke it", () => {
    const text =
      "You are the autopilot of the project Shop (shop): an agent…\n\n## Where to take it\n\nShip the checkout.\n\n## How you work\n\n- …\n---\n\nfctl woke you, the autopilot: you were put on.";
    const b = splitBriefing(text);
    expect(b.direction).toBe("Ship the checkout.");
    expect(b.news).toBe("fctl woke you, the autopilot: you were put on.");
    expect(
      splitBriefing("fctl woke you, the autopilot: it's time for your check-in.").briefing,
    ).toBeUndefined();
  });

  it("keeps fctl's note apart from a task it gave a session", () => {
    const task = "Build the board.\n\n---\nThe autopilot of Shop started this session: an agent that…";
    expect(splitCrewNote(task)).toEqual({
      task: "Build the board.",
      note: "The autopilot of Shop started this session: an agent that…",
    });
    expect(splitCrewNote("Build it.\n\n---\nSomething else")).toEqual({
      task: "Build it.\n\n---\nSomething else",
    });
  });

  it("keeps the note of a schedule's run it started apart too", () => {
    const run =
      'Ship main.\n\n---\nThe autopilot of Shop started this session on Monday 16 November 2026 at 22:00 (UTC) from the project\'s schedule "Ship main", which runs when someone runs it: an agent that…';
    expect(splitTask(run, true)).toEqual({
      task: "Ship main.",
      note: 'The autopilot of Shop started this session on Monday 16 November 2026 at 22:00 (UTC) from the project\'s schedule "Ship main", which runs when someone runs it: an agent that…',
    });
    const crew = "Build the board.\n\n---\nThe autopilot of Shop started this session: an agent that…";
    expect(splitTask(crew, true).task).toBe("Build the board.");
    // A person's message that only looks like fctl's note stays whole.
    expect(splitTask(crew, false)).toEqual({ task: crew });
  });
});

describe("how people set it up", () => {
  it("offers a workspace's autopilot projects too", () => {
    expect(defaultPowers("project")).toEqual(["merge", "settings", "secrets", "repos", "schedules"]);
    expect(defaultPowers("workspace")).toContain("projects");
    // Managing people's sessions is people's to choose.
    expect(defaultPowers("workspace")).not.toContain("others");
  });

  it("offers a few sizes for a fresh session to take over at, and takes others", () => {
    expect(handoffChoice(undefined)).toBe("");
    expect(handoffChoice(250_000)).toBe("250000");
    expect(handoffChoice(200_000)).toBe("other");
    expect(handoffWords(undefined)).toBe("after 12 hours");
    expect(handoffWords(250_000)).toBe("at 250K tokens of context, or after 12 hours");
  });

  it("says check-ins in words", () => {
    expect(checkInWords(60)).toBe("every hour");
    expect(checkInWords(1440)).toBe("once a day");
    expect(checkInWords(90)).toBe("every 90 minutes");
  });

  it("knows a direction still to fill in", () => {
    const build = DIRECTIONS.find((d) => d.key === "build");
    expect(build && hasPlaceholders(build.direction)).toBe(true);
    expect(hasPlaceholders("Ship [x]")).toBe(false);
    expect(hasPlaceholders("Ship the checkout.")).toBe(false);
  });
});

describe("an autopilot at a glance, in the sidebar", () => {
  const session = { id: "ses_1", number: 7, status: "running" as const, started_at: NOW };
  const on = (more: Partial<G.ProjectAutopilot> = {}): G.ProjectAutopilot => ({
    allowed: true,
    state: "on",
    asks: 0,
    working: false,
    session,
    ...more,
  });

  it("shows none while it is off or there is none", () => {
    expect(glance(undefined, NOW)).toBeUndefined();
    expect(glance({ allowed: true, asks: 0, working: false } as G.ProjectAutopilot, NOW)).toBeUndefined();
    expect(glance(on({ state: "off" }), NOW)).toBeUndefined();
  });

  it("runs the comet while its session works or starts", () => {
    expect(glance(on({ working: true }), NOW)).toMatchObject({
      live: true,
      words: "At work in session #7.",
    });
    expect(glance(on({ working: true, session: { ...session, status: "provisioning" } }), NOW)?.words).toBe(
      "Waking: session #7 is starting.",
    );
  });

  it("says when it wakes while it rests", () => {
    const g = glance(on({ wake_at: NOW + 25 * 60_000 }), NOW);
    expect(g?.live).toBe(false);
    expect(g?.wake).toMatch(/\d/);
    expect(g?.words).toMatch(/^Resting: the autopilot wakes at .*, unless something needs it sooner\.$/);
    // A day off, the day; a minute off, none: it wakes now.
    expect(glance(on({ wake_at: NOW + 3 * 86_400_000 }), NOW)?.words).toMatch(
      /^Resting: the autopilot wakes on /,
    );
    const soon = glance(on({ wake_at: NOW + 10_000 }), NOW);
    expect(soon?.wake).toBeUndefined();
    expect(soon?.words).toBe("Resting: the autopilot wakes now.");
    expect(glance(on(), NOW)?.words).toBe("Resting: the autopilot wakes when something needs it.");
  });

  it("says it is paused, and what it asks", () => {
    expect(glance(on({ state: "paused", asks: 2, wake_at: undefined }), NOW)).toEqual({
      live: false,
      paused: true,
      asks: 2,
      words: "Paused: the autopilot wakes again once someone resumes it. It asks you 2 things.",
    });
  });

  it("reads what the sidebar kept of it", () => {
    expect(glance({ state: "on", session: { id: "ses_1", number: 7 } }, NOW)).toMatchObject({
      live: false,
      asks: 0,
    });
  });
});
