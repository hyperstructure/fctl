import { QueryClientProvider } from "@tanstack/react-query";
import { act, type ComponentProps, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { toast } from "@/components/ui";
import type * as G from "@/gen";
import { paused as pausedOf } from "@/lib/autopilot";
import { queryClient } from "@/lib/queries";
import type { SentFiles } from "./attachments";
import { Composer } from "./composer";
import { type PausedPilot, pausedSaid, runsOnWhenWoken, sayWoke, wakeBlocked } from "./paused-pilot";

vi.mock("@/lib/api", async (original) => ({
  ...(await original<typeof import("@/lib/api")>()),
  api: new Proxy({} as Record<string, unknown>, { get: () => () => new Promise(() => {}) }),
}));
vi.mock("@/components/ui", async (original) => ({
  ...(await original<typeof import("@/components/ui")>()),
  toast: vi.fn(),
}));
vi.mock("@tanstack/react-router", () => ({
  Link: ({ to, children }: { to: string; children: ReactNode }) => <a href={to}>{children}</a>,
  useNavigate: () => () => {},
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: (() => void)[] = [];
afterEach(() => {
  for (const unmount of roots.splice(0)) unmount();
  queryClient.clear();
  vi.mocked(toast).mockClear();
});

const NOW = Date.now();
const HOUR = 3_600_000;
const OWNER: G.SessionRole = "owner";

/** A project's autopilot that paused itself two hours ago, waiting for keys, in session #7. */
function autopilot(more: Partial<G.Autopilot> = {}): G.Autopilot {
  return {
    project_id: "prj_shop",
    project_slug: "shop",
    scope: "project",
    state: "paused",
    pauser: "itself",
    paused_reason: "Waiting for the Stripe keys before checkout.",
    paused_at: NOW - 2 * HOUR,
    owner: { id: "usr_noor", name: "Noor Haddad" },
    keep_owner: false,
    fresh_asked: false,
    direction: "Run the shop.",
    direction_at: 0,
    powers: [],
    check_in_minutes: 60,
    crew_max: 3,
    session: { id: "ses_7", number: 7, status: "idle", started_at: NOW - 3 * HOUR },
    check_ins: 4,
    notes: [],
    asks: [],
    crew: [],
    crew_total: 0,
    can: { steer: true, secrets: true, read: true },
    created_at: 0,
    updated_at: 0,
    ...more,
  };
}

function pausedPilot(a = autopilot(), more: Partial<PausedPilot> = {}): PausedPilot {
  return { autopilot: a, paused: pausedOf(a, NOW), ...more };
}

/** The composer of session #7, which the paused autopilot `to` works in. */
function composer(
  to?: PausedPilot,
  status: G.SessionStatus = "idle",
  sending?: () => Promise<void>,
  more: Partial<ComponentProps<typeof Composer>> = {},
) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  const sent: { text: string; wake: boolean }[] = [];
  const resumed: string[] = [];
  const onSend = vi.fn(async (text: string, _files: SentFiles, opts?: { wakeAutopilot?: boolean }) => {
    await sending?.();
    sent.push({ text, wake: !!opts?.wakeAutopilot });
  });
  act(() =>
    root.render(
      <QueryClientProvider client={queryClient}>
        <Composer
          status={status}
          role={OWNER}
          viewers={[]}
          sessionId="ses_7"
          onSend={onSend}
          onInterrupt={() => {}}
          onTyping={() => {}}
          onResume={async (text) => {
            resumed.push(text);
          }}
          paused={to}
          {...more}
        />
      </QueryClientProvider>,
    ),
  );
  roots.push(() => {
    act(() => root.unmount());
    container.remove();
  });
  const box = () => container.querySelector<HTMLTextAreaElement>("textarea") as HTMLTextAreaElement;
  const way = (name: string) =>
    [...container.querySelectorAll<HTMLButtonElement>("[role=alertdialog] button")].find((b) =>
      b.textContent?.startsWith(name),
    );
  return {
    container,
    sent,
    resumed,
    box,
    way,
    card: () => container.querySelector("[role=alertdialog]"),
    type(text: string) {
      act(() => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(box(), text);
        box().dispatchEvent(new Event("input", { bubbles: true }));
      });
    },
    async enter() {
      await act(async () => {
        box().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      });
    },
    async click(b?: HTMLElement) {
      await act(async () => b?.click());
    },
  };
}

describe("a message to the session of a paused autopilot", () => {
  it("says it is paused, and that a message can wake it, above the box", () => {
    const c = composer(pausedPilot());
    expect(c.container.textContent).toContain("The autopilot is paused· your message can wake it");
  });

  it("asks first: who paused it and why, with waking it focused", async () => {
    const c = composer(pausedPilot());
    c.type("The keys are in the project's secrets now");
    await c.enter();
    expect(c.sent).toEqual([]);
    const card = c.card()?.textContent ?? "";
    expect(card).toContain("The autopilot is paused");
    expect(card).toContain("The autopilot paused itself 2 hours ago");
    expect(card).toContain("Waiting for the Stripe keys before checkout.");
    expect(card).toContain("can't start or steer sessions, or keep the plan and log");
    expect(card).toContain("as what it waited for");
    expect(document.activeElement).toBe(c.way("Wake the autopilot and send"));
    // The card says it, so the line above the box steps aside.
    expect(c.container.textContent).not.toContain("your message can wake it");
    expect(c.box().value).toBe("The keys are in the project's secrets now");
  });

  it("wakes it with the message", async () => {
    const c = composer(pausedPilot());
    c.type("The keys are in the project's secrets now");
    await c.enter();
    await c.click(c.way("Wake the autopilot and send"));
    expect(c.sent).toEqual([{ text: "The keys are in the project's secrets now", wake: true }]);
    expect(c.box().value).toBe("");
    expect(c.card()).toBeNull();
  });

  it("keeps the message, and the card, should waking fail", async () => {
    const c = composer(pausedPilot(), "idle", async () => {
      throw new Error("Connect your Claude subscription first");
    });
    c.type("Go on");
    await c.enter();
    await c.click(c.way("Wake the autopilot and send"));
    expect(c.box().value).toBe("Go on");
    expect(c.card()).not.toBeNull();
  });

  it("sends it without waking it, and then asks no more", async () => {
    const c = composer(pausedPilot());
    c.type("Why did you pause?");
    await c.enter();
    await c.click(c.way("Send without waking the autopilot"));
    expect(c.sent).toEqual([{ text: "Why did you pause?", wake: false }]);
    expect(c.card()).toBeNull();
    c.type("Thanks");
    await c.enter();
    expect(c.sent).toEqual([
      { text: "Why did you pause?", wake: false },
      { text: "Thanks", wake: false },
    ]);
    expect(c.card()).toBeNull();
  });

  it("says who else paused it", async () => {
    const a = autopilot({
      pauser: "person",
      paused_by: { id: "usr_bo", name: "Bo Lind" },
      paused_reason: "Launch week",
    });
    const c = composer(pausedPilot(a));
    c.type("Go on");
    await c.enter();
    expect(c.card()?.textContent).toContain("Bo Lind paused the autopilot 2 hours ago");
    expect(c.card()?.textContent).not.toContain("as what it waited for");
  });

  it("says when waking it runs it on the reader's subscription", async () => {
    const c = composer(
      pausedPilot(autopilot(), { runsOn: "From now on the autopilot runs on your Claude subscription." }),
    );
    c.type("Go on");
    await c.enter();
    expect(c.card()?.textContent).toContain("From now on the autopilot runs on your Claude subscription.");
  });

  it("offers only sending without waking to those who can't wake it, and says why", async () => {
    const a = autopilot({ can: { steer: false, secrets: false, read: true } });
    const c = composer(pausedPilot(a, { blocked: wakeBlocked(a, "idle") }));
    expect(c.container.textContent).toContain("it acts again once someone resumes it");
    c.type("Go on");
    await c.enter();
    expect(c.way("Wake the autopilot and send")?.disabled).toBe(true);
    expect(c.card()?.textContent).toContain("Only the project's maintainers and owners resume the autopilot");
    expect(document.activeElement).toBe(c.way("Send without waking the autopilot"));
  });

  it("resumes a failed session without waking it", async () => {
    const a = autopilot({ session: { id: "ses_7", number: 7, status: "failed", started_at: 0 } });
    const c = composer(pausedPilot(a, { blocked: wakeBlocked(a, "failed") }), "failed");
    c.type("Try again");
    await c.enter();
    expect(c.way("Wake the autopilot and send")?.disabled).toBe(true);
    await c.click(c.way("Resume here without waking the autopilot"));
    expect(c.resumed).toEqual(["Try again"]);
  });

  it("asks nothing once it is on", async () => {
    const c = composer();
    c.type("Go on");
    await c.enter();
    expect(c.sent).toEqual([{ text: "Go on", wake: false }]);
    expect(c.card()).toBeNull();
  });
});

describe("what stands in the session's way", () => {
  it("has the line above the box, and the card still asks", async () => {
    const c = composer(pausedPilot(), "idle", undefined, {
      refused: <span>Claude refused this session's connection.</span>,
    });
    expect(c.container.textContent).toContain("Claude refused this session's connection.");
    expect(c.container.textContent).not.toContain("The autopilot is paused");
    c.type("The keys are in.");
    await c.enter();
    expect(c.card()?.textContent).toContain("Wake the autopilot and send");
  });
});

describe("what a message that asked to wake it did", () => {
  const a = autopilot();
  it("says it woke the autopilot", () => {
    sayWoke({ woke_autopilot: true }, a);
    expect(toast).toHaveBeenCalledWith("Woke the autopilot: it takes your message up");
  });
  it("says the message went while the autopilot stays paused, and why", () => {
    sayWoke(
      { woke_autopilot: false, not_woken: "Resuming it failed: resume it on its project's Autopilot tab." },
      a,
    );
    expect(toast).toHaveBeenCalledWith(
      "Sent, but the autopilot is still paused: Resuming it failed: resume it on its project's Autopilot tab.",
      "error",
    );
  });
  it("says nothing more when someone resumed it meanwhile", () => {
    sayWoke({ woke_autopilot: false }, a);
    expect(toast).not.toHaveBeenCalled();
  });
  it("names the session it went to from an earlier one", () => {
    sayWoke({ woke_autopilot: true }, a, 8);
    sayWoke({ woke_autopilot: false }, a, 8);
    expect(vi.mocked(toast).mock.calls).toEqual([
      ["Woke the autopilot in #8 with your message"],
      ["Sent to #8, where the autopilot works now"],
    ]);
  });
});

describe("waking a paused autopilot", () => {
  it("is for those who steer it, in a session that can take a message", () => {
    const a = autopilot();
    expect(wakeBlocked(a, "idle")).toBeUndefined();
    expect(wakeBlocked(a, "stopped")).toBeUndefined();
    expect(wakeBlocked(a, "failed")).toMatch(/^This session failed/);
    expect(wakeBlocked({ ...a, can: { steer: false, secrets: false, read: true } }, "idle")).toMatch(
      /^Only the project's maintainers and owners/,
    );
    expect(
      wakeBlocked({ ...a, scope: "workspace", can: { steer: false, secrets: false, read: true } }, "idle"),
    ).toMatch(/^Only the workspace's admins/);
  });

  it("says who paused it, when and why, in a sentence", () => {
    expect(pausedSaid(pausedOf(autopilot(), NOW))).toBe(
      "The autopilot paused itself 2 hours ago: Waiting for the Stripe keys before checkout.",
    );
    expect(
      pausedSaid(
        pausedOf(
          autopilot({
            paused_reason: "Launch week",
            pauser: "person",
            paused_by: { id: "usr_bo", name: "Bo Lind" },
          }),
          NOW,
        ),
      ),
    ).toBe("Bo Lind paused the autopilot 2 hours ago: Launch week.");
  });

  it("says whose subscription it runs on, as resuming it on its tab does", () => {
    const a = autopilot();
    expect(runsOnWhenWoken(a, "usr_noor")).toBeUndefined();
    expect(runsOnWhenWoken(a, "usr_bo")).toBe("From now on the autopilot runs on your Claude subscription.");
    expect(runsOnWhenWoken({ ...a, keep_owner: true }, "usr_bo")).toBe(
      "The autopilot stays on Noor Haddad's Claude subscription.",
    );
  });
});
