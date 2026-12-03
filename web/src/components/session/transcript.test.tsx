import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ComponentProps, type ReactNode, useContext } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type * as G from "@/gen";
import { setHourCycle } from "@/lib/hour-cycle";
import type { Stall } from "@/lib/stall";
import { emptyLive, type Item, type Step, type Subagent } from "@/lib/transcript";
import { TurnTranscript } from "./turns";

vi.mock("@/components/ui", async () => {
  const { plainClick } =
    await vi.importActual<typeof import("@/components/ui/lightbox")>("@/components/ui/lightbox");
  const { Gallery, useLightbox } =
    await vi.importActual<typeof import("@/components/ui/gallery")>("@/components/ui/gallery");
  const { GithubIcon, LinearIcon, ReviewIcon, SlackIcon, ThoughtIcon } =
    await vi.importActual<typeof import("@/components/ui/icons")>("@/components/ui/icons");
  const { DotWave } =
    await vi.importActual<typeof import("@/components/ui/dot-wave")>("@/components/ui/dot-wave");
  const { Thumbnail } =
    await vi.importActual<typeof import("@/components/ui/thumbnail")>("@/components/ui/thumbnail");
  return {
    Avatar: () => null,
    Button: () => null,
    CopyButton: () => null,
    Dialog: () => null,
    DotWave,
    Gallery,
    GithubIcon,
    LinearIcon,
    Logo: () => null,
    Menu: () => null,
    MenuItem: () => null,
    plainClick,
    ReviewIcon,
    SlackIcon,
    Spinner: () => <svg className="animate-spin" />,
    ThoughtIcon,
    Thumbnail,
    toast: vi.fn(),
    useLightbox,
  };
});
vi.mock("@/components/markdown", async () => {
  const { ImageSizes, Pictures } =
    await vi.importActual<typeof import("@/components/markdown")>("@/components/markdown");
  return {
    CodeBlock: () => null,
    ImageSizes,
    Pictures,
    // With the images whose size it knows, which take their room before they load.
    Markdown: function Markdown({ text }: { text: string }) {
      const sizes = useContext(ImageSizes);
      return (
        <p data-sizes={[...sizes].map(([url, s]) => `${url} ${s.width}×${s.height}`).join(",")}>{text}</p>
      );
    },
  };
});
vi.mock("./attachments", () => ({ MessageFiles: () => null }));
vi.mock("@tanstack/react-router", () => ({
  Link: ({ children, hash }: { children: ReactNode; hash?: string }) => (
    <a href={`/p/app?tab=memory${hash ? `#${hash}` : ""}`}>{children}</a>
  ),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: (() => void)[] = [];
afterEach(() => {
  for (const unmount of roots.splice(0)) unmount();
});

function render(node: ReactNode) {
  const container = document.createElement("div");
  const root = createRoot(container);
  const client = new QueryClient();
  act(() => root.render(<QueryClientProvider client={client}>{node}</QueryClientProvider>));
  roots.push(() => act(() => root.unmount()));
  return container;
}

let seq = 0;
const tool = (result?: string): Item => ({
  kind: "tool",
  key: `tool-${++seq}`,
  seq,
  ts: 0,
  id: `toolu_${seq}`,
  name: "Bash",
  input: { command: "ls", description: "List files" },
  result: result === undefined ? undefined : { text: result, isError: false },
  children: 0,
});
const turn = (): Item => ({ kind: "turn", key: `turn-${++seq}`, seq, ts: 0, durationMs: 1000, ok: true });
const prose = (text: string): Item => ({ kind: "prose", key: `prose-${++seq}`, seq, ts: 0, text });
const published = (name = "after.png"): Item => ({
  kind: "notice",
  key: `notice-${++seq}`,
  seq,
  ts: 0,
  notice: {
    level: "info",
    code: "screenshot_published",
    message: `Published ${name}`,
    published: {
      url: `https://app.fctl.test/api/v1/published/${"a".repeat(43)}/${name}`,
      name,
      media_type: "image/png",
      size: 245_300,
      width: 1440,
      height: 900,
      expires_at: Date.now() + 86_400_000,
    },
  },
});

const ada: G.UserRef = { id: "usr_ada", name: "Ada" };
const bo: G.UserRef = { id: "usr_bo", name: "Bo" };
const remote = (user?: G.UserRef): Item => ({
  kind: "remote",
  key: `r-${++seq}`,
  seq,
  ts: 0,
  rc: { enabled: true, session_url: "https://claude.ai/code/session_01AbC", user },
});

const stall: Stall = {
  kind: "away",
  runner: "now",
  status: "running",
  since: new Date(2026, 9, 18, 2, 26).getTime(),
  showFrom: 0,
};

/** The session's transcript, in turns, as Ada sees the session she started unless `props` say otherwise. */
function turns(props: Partial<ComponentProps<typeof TurnTranscript>> & { items: Item[] }) {
  return (
    <TurnTranscript
      sessionId="ses_1"
      startedBy={ada}
      live={emptyLive()}
      onLoadOlder={() => {}}
      hasMoreBefore={false}
      loadingOlder={false}
      diffGroups={[]}
      onDiff={() => {}}
      {...props}
    />
  );
}

function transcript(
  items: Item[],
  status: "running" | "idle",
  withStall?: Stall,
  { onLoadOlder = () => {}, hasMoreBefore = false, loadingOlder = false, olderFailed = false } = {},
) {
  return render(
    turns({ items, status, stall: withStall, onLoadOlder, hasMoreBefore, loadingOlder, olderFailed }),
  );
}

/** The signs that a step of the agent's work is under way. */
const busy = (c: HTMLElement) => c.querySelectorAll(".dot-wave").length;
const spinners = (c: HTMLElement) => c.querySelectorAll(".animate-spin").length;

describe("the transcript", () => {
  it("shows a tool call of the turn in progress as running", () => {
    const c = transcript([tool("done"), tool()], "running");
    expect(busy(c)).toBe(1);
  });

  it("never shows a tool call of a turn that ended as running, even without its result", () => {
    // A crash, or a result that never reached the control plane.
    const c = transcript([tool(), turn(), tool("done")], "running");
    expect(busy(c)).toBe(0);
    expect(busy(transcript([tool()], "idle"))).toBe(0);
  });

  it("says why the agent's work isn't coming through instead of showing it in progress", () => {
    const c = transcript([tool()], "running", stall);
    expect(busy(c)).toBe(0);
    const [title, detail] = [...c.querySelectorAll("[role=status] p")].map((p) => p.textContent);
    expect(title).toMatch(/^Runner now hasn't been heard from since .+\.$/);
    expect(detail).toMatch(/^The agent's work shows up here when it's back/);
  });

  it("offers to move the session off a runner whose work doesn't come through only to those who may", () => {
    // What MoveOff says under its button, which is mocked here.
    const offered = "It starts again on another runner from its branch";
    const owner = render(
      turns({ items: [tool()], status: "running", stall, canManage: true, canMove: true }),
    );
    expect(owner.textContent).toContain(offered);
    // A review agent's session, which its owner manages but can't move.
    const review = render(turns({ items: [tool()], status: "running", stall, canManage: true }));
    expect(review.textContent).not.toContain(offered);
  });
});

describe("a subagent", () => {
  const step = (name: string, input: Record<string, string>, result?: string): Step => ({
    kind: "tool",
    key: `step-${++seq}`,
    seq,
    ts: 0,
    id: `toolu_${seq}`,
    name,
    input,
    result: result === undefined ? undefined : { text: result, isError: false },
    children: 0,
  });
  const delegated = (agent: Partial<Subagent>, result?: string, background = false): Item => ({
    kind: "tool",
    key: `agent-${++seq}`,
    seq,
    ts: 0,
    id: `toolu_${seq}`,
    name: "Agent",
    input: {
      description: "Audit the webhooks",
      prompt: "Read the webhook handler and report what it checks.",
      subagent_type: "Explore",
      ...(background ? { run_in_background: true } : {}),
    },
    result: result === undefined ? undefined : { text: result, isError: false },
    children: 2,
    childLast: "Bash",
    agent: {
      steps: [
        step("Read", { file_path: "crates/fctl-control/src/github.rs" }, "fn verify() {}"),
        { kind: "prose", key: `prose-${++seq}`, seq, ts: 0, text: "It verifies signatures first." },
        step("Bash", { command: "grep -rn verify", description: "Find the callers" }, "src/routes.rs:12"),
      ],
      background,
      ...agent,
    },
  });
  const open = (c: HTMLElement, text: string) => {
    const button = [...c.querySelectorAll("button")].find((b) => b.textContent?.startsWith(text));
    act(() => button?.click());
    return button;
  };

  it("opens into what it was asked, what it did and what it reported", () => {
    const c = transcript(
      [delegated({ ended: "completed", durationMs: 12_107 }, "The handler checks signatures first.")],
      "idle",
    );
    expect(c.textContent).toContain("Delegated");
    expect(c.textContent).toContain("2 steps · Bash");
    const row = open(c, "Delegated");
    expect(row?.getAttribute("aria-expanded")).toBe("true");
    const text = c.textContent ?? "";
    expect(text).toContain("PromptExplore");
    expect(text).not.toContain("Read the webhook handler and report what it checks.");
    expect(text).toContain("Readcrates/fctl-control/src/github.rs");
    expect(text).toContain("It verifies signatures first.");
    // A command says what it is for.
    expect(text).toContain("Find the callers");
    expect(text).not.toContain("Ran");
    expect(text).toContain("The handler checks signatures first.");
    expect(text).toContain("Finished in 12 s");
    open(c, "Prompt");
    expect(c.textContent).toContain("Read the webhook handler and report what it checks.");
    // Its steps open too.
    open(c, "Find the callers");
    expect(c.textContent).toContain("src/routes.rs:12");
  });

  it("works in the background while the session waits for it, and its call's answer stays out", () => {
    const launched = "Async agent launched successfully. agentId: a1 (internal ID - do not mention to user.)";
    const item = delegated({}, launched, true);
    const c = transcript([item, turn()], "idle");
    expect(busy(c)).toBe(1);
    open(c, "Delegated");
    expect(c.textContent).not.toContain("Async agent launched");
    expect(c.querySelector("[data-item]")?.textContent).toContain("Working");
    const stopped = render(turns({ items: [item], status: "stopped" }));
    expect(busy(stopped)).toBe(0);
    const done = transcript(
      [delegated({ ended: "completed", report: "Two callers." }, launched, true)],
      "idle",
    );
    expect(busy(done)).toBe(0);
    open(done, "Delegated");
    expect(done.textContent).toContain("Two callers.");
    expect(done.textContent).not.toContain("Working");
  });

  it("shows the step it works on", () => {
    const item = delegated({
      steps: [step("Bash", { command: "cargo test", description: "Run the tests" })],
    });
    const c = transcript([item], "running");
    open(c, "Delegated");
    // The call and its step in progress.
    expect(busy(c)).toBe(2);
    expect(c.querySelector("[data-item]")?.textContent).not.toContain("Working");
  });

  it("says it failed", () => {
    const c = transcript(
      [delegated({ ended: "failed", durationMs: 3_000 }, "Async agent launched", true)],
      "idle",
    );
    expect(c.querySelector("button")?.className).toContain("text-danger");
    open(c, "Delegated");
    expect(c.textContent).toContain("Failed after 3.0 s");
  });
});

describe("a run of work", () => {
  const call = (name: string, input: Record<string, string>, result?: string, isError = false): Item => ({
    kind: "tool",
    key: `call-${++seq}`,
    seq,
    ts: seq * 1000,
    id: `toolu_${seq}`,
    name,
    input,
    result: result === undefined ? undefined : { text: result, isError, ts: seq * 1000 + 500 },
    children: 0,
  });
  const bash = (description: string, result?: string, isError = false) =>
    call("Bash", { command: "true", description }, result, isError);
  const thought = (text: string): Item => ({
    kind: "thinking",
    key: `th-${++seq}`,
    seq,
    ts: seq * 1000,
    text,
  });
  const line = (c: HTMLElement, text: string) =>
    [...c.querySelectorAll("button")].find((b) => b.textContent?.startsWith(text));
  /** A transcript that takes new items, as the session's events come. */
  function mount(items: Item[], status: "running" | "idle", live = emptyLive()) {
    const container = document.createElement("div");
    const root = createRoot(container);
    const client = new QueryClient();
    const draw = (next: Item[]) =>
      act(() =>
        root.render(
          <QueryClientProvider client={client}>{turns({ items: next, live, status })}</QueryClientProvider>,
        ),
      );
    draw(items);
    roots.push(() => act(() => root.unmount()));
    return { container, draw };
  }

  it("folds the calls and thoughts between what the agent says into a line that opens into them", () => {
    const init: Item = {
      kind: "init",
      key: "init",
      seq: 0,
      ts: 0,
      model: "claude-opus-5-5",
      cwd: "/srv/app",
    };
    const c = transcript(
      [
        init,
        prose("Looking."),
        bash("List the files", "a"),
        thought("The README says how."),
        call("Read", { file_path: "/srv/app/README.md" }, "# App"),
        bash("Check the branch", "main"),
        prose("Done."),
      ],
      "idle",
    );
    const run = line(c, "Ran 2 commands, read 1 file");
    expect(run?.getAttribute("aria-expanded")).toBe("false");
    // How long it took.
    expect(run?.textContent).toMatch(/\d(\.\d)? s$/);
    expect(c.textContent).not.toContain("List the files");
    act(() => run?.click());
    expect(run?.getAttribute("aria-expanded")).toBe("true");
    const text = c.textContent ?? "";
    expect(text).toContain("List the files");
    expect(text).toContain("Thought it through");
    // From where Claude Code works.
    expect(text).toContain("ReadREADME.md");
    expect(text).toContain("Check the branch");
    act(() => run?.click());
    expect(c.textContent).not.toContain("List the files");
  });

  it("leaves a call on its own on a line of its own", () => {
    const c = transcript([prose("Looking."), bash("List the files", "a"), prose("Done.")], "idle");
    expect(line(c, "List the files")).toBeDefined();
  });

  it("says what it did while it goes on, with its call in progress under it", () => {
    const c = transcript([bash("List the files", "a"), bash("Run the tests")], "running");
    expect(line(c, "Ran 1 command")).toBeDefined();
    expect(line(c, "Run the tests")).toBeDefined();
    expect(c.textContent).not.toContain("List the files");
    expect(busy(c)).toBe(1);
    // Calls at once, none done yet.
    const both = transcript([bash("List the files"), bash("Run the tests")], "running");
    expect(line(both, "Running 2 commands")).toBeDefined();
    expect(busy(both)).toBe(2);
    // Once the turn is over, it says what it did.
    const done = transcript([bash("List the files", "a"), bash("Run the tests", "ok"), turn()], "idle");
    expect(line(done, "Ran 2 commands")).toBeDefined();
    expect(done.textContent).not.toContain("Run the tests");
  });

  it("says how many of its calls failed", () => {
    const c = transcript([bash("Find the tests", "", true), bash("Run them", "ok")], "idle");
    expect(line(c, "Ran 2 commands")?.textContent).toContain("1 failed");
  });

  it("keeps a call the reader opened in view as the run it is in grows", () => {
    const first = bash("List the files", "notes.md");
    const { container, draw } = mount([prose("Looking."), first], "running");
    act(() => line(container, "List the files")?.click());
    expect(container.textContent).toContain("notes.md");
    draw([prose("Looking."), first, bash("Check the branch")]);
    expect(line(container, "Ran 1 command")?.getAttribute("aria-expanded")).toBe("false");
    expect(line(container, "List the files")?.getAttribute("aria-expanded")).toBe("true");
    expect(container.textContent).toContain("notes.md");
    expect(line(container, "Check the branch")).toBeDefined();
  });
});

describe("when each line came", () => {
  beforeEach(() => setHourCycle(24));
  /** A moment in March 2026, which is never today. */
  const at = (h: number, m: number, s = 0, d = 10) => new Date(2026, 2, d, h, m, s).getTime();
  const today = new Date().setHours(9, 0, 0, 0);
  const ask = (ts: number): Item => ({
    kind: "user",
    key: `u-${++seq}`,
    seq,
    ts,
    author: ada,
    text: "Fix the flaky test",
    source: "web",
  });
  const said = (text: string, ts: number): Item => ({ ...prose(text), ts });
  const ran = (description: string, ts: number): Item => ({
    ...(tool("ok") as Extract<Item, { kind: "tool" }>),
    ts,
    input: { command: "true", description },
  });
  /** The times in the margin, in order: what each says, and whether it shows without a pointer. */
  const times = (c: HTMLElement) =>
    [...c.querySelectorAll<HTMLElement>("time.row-time")].map(
      (t) => `${t.textContent}${t.classList.contains("lead") ? "" : " (under the pointer)"}`,
    );

  it("shows a line's time where its minute differs from the line's before it", () => {
    const c = transcript(
      [
        ask(at(14, 30, 2)),
        said("Looking.", at(14, 30, 9)),
        ran("List the files", at(14, 31, 4)),
        said("Found it.", at(14, 31, 40)),
        said("Fixed.", at(14, 35, 0)),
      ],
      "idle",
    );
    // The message's card says when it came, its day too: the times go on from there.
    expect(times(c)).toEqual(["14:30 (under the pointer)", "14:31", "14:31 (under the pointer)", "14:35"]);
    expect(c.querySelector(".row-day")).toBeNull();
  });

  it("says the moment in full where the pointer rests, and leaves repeats out of what screen readers hear", () => {
    const c = transcript(
      [ask(today), said("Looking.", today + 20_000), said("Found it.", today + 65_000)],
      "idle",
    );
    const [repeat, lead] = c.querySelectorAll<HTMLElement>("time.row-time");
    expect(repeat?.getAttribute("title")).toMatch(/09:00:20/);
    expect(repeat?.getAttribute("dateTime")).toBe(new Date(today + 20_000).toISOString());
    expect(repeat?.getAttribute("aria-hidden")).toBe("true");
    expect(lead?.getAttribute("title")).toMatch(/09:01:05/);
    expect(lead?.getAttribute("aria-hidden")).toBeNull();
  });

  it("puts the day above the first time of each day, the transcript's first too when that isn't today", () => {
    const c = transcript(
      [
        said("Late.", at(23, 58, 0, 1)),
        said("Past midnight.", at(0, 3, 0, 2)),
        said("Later.", at(0, 9, 0, 2)),
      ],
      "idle",
    );
    expect([...c.querySelectorAll(".row-day")].map((d) => d.textContent)).toEqual(["Mar 1", "Mar 2"]);
    const now = transcript([said("Looking.", today), said("Found it.", today + 65_000)], "idle");
    expect(now.querySelector(".row-day")).toBeNull();
  });

  it("sets the time of day apart on a 12-hour clock", () => {
    setHourCycle(12);
    const c = transcript([ask(today), said("Looking.", today + 5 * 3_600_000)], "idle");
    expect(c.querySelector(".row-period")?.textContent).toBe("PM");
    expect(c.querySelector("time.row-time")?.textContent?.replace(/\s/g, " ")).toBe("2:00 PM");
  });

  it("gives the steps of a run that opens their own times", () => {
    const c = transcript(
      [
        ask(today),
        said("Looking.", today + 500),
        ran("List the files", today + 1_000),
        ran("Read the test", today + 2_000),
        ran("Run the tests", today + 70_000),
        said("Done.", today + 90_000),
      ],
      "idle",
    );
    expect(times(c)).toEqual(["09:00 (under the pointer)", "09:00 (under the pointer)", "09:01"]);
    const run = [...c.querySelectorAll("button")].find((b) => b.textContent?.startsWith("Ran 3 commands"));
    act(() => run?.click());
    // Its first step's time is the run's own, and the line after it goes on from its last.
    expect(times(c)).toEqual([
      "09:00 (under the pointer)",
      "09:00 (under the pointer)",
      "09:00 (under the pointer)",
      "09:01",
      "09:01 (under the pointer)",
    ]);
    expect(c.querySelectorAll("time.row-time.nested")).toHaveLength(2);
    // Folded again, from the run's own line.
    act(() => run?.click());
    expect(times(c)).toEqual(["09:00 (under the pointer)", "09:00 (under the pointer)", "09:01"]);
  });

  it("puts the day beside a step of a run that opens where a new one starts, and not again after it", () => {
    const c = transcript(
      [
        said("Late.", at(23, 58, 0, 1)),
        ran("List the files", at(23, 59, 0, 1)),
        ran("Run the tests", at(0, 2, 0, 2)),
        said("Done.", at(0, 2, 30, 2)),
      ],
      "idle",
    );
    const days = () => [...c.querySelectorAll(".row-day")].map((d) => d.textContent);
    expect(days()).toEqual(["Mar 1", "Mar 2"]);
    const run = [...c.querySelectorAll("button")].find((b) => b.textContent?.startsWith("Ran 2 commands"));
    act(() => run?.click());
    expect(days()).toEqual(["Mar 1", "Mar 2"]);
    expect(c.querySelector("time.row-time.nested .row-day")?.textContent).toBe("Mar 2");
    expect(times(c).at(-1)).toBe("00:02 (under the pointer)");
  });

  it("gives a message from fctl that opens a turn its time, which a person's card says itself", () => {
    const review: G.PassedOnReview = {
      repo: { owner: "acme", name: "web" },
      number: 12,
      url: "https://github.com/acme/web/pull/12",
      sha: "3f2a1c9d",
      session: "ses_review",
      findings: [{ severity: "medium", title: "A finding", path: "src/a.rs", line: 1 }],
    };
    const text = "fctl's review agent reviewed commit 3f2a1c9 …:\n\n1. A finding\n   Why.";
    const told: Item = {
      kind: "user",
      key: "u-review",
      seq: ++seq,
      ts: today,
      text,
      source: "system",
      review,
    };
    const c = transcript([told, said("Fixing.", today + 20_000), said("Done.", today + 120_000)], "idle");
    expect(times(c)).toEqual(["09:00", "09:00 (under the pointer)", "09:02"]);
    // Beside the card alone, which keeps its place there as what is above it comes and goes.
    const time = c.querySelector("time.row-time");
    expect(time?.parentElement?.hasAttribute("data-part")).toBe(false);
    expect(time?.closest("[data-part]")?.textContent).toContain("found 1 issue");
  });
});

describe("earlier activity", () => {
  // Where the reader's place stays meanwhile: lib/keep-place.test.tsx. When
  // it loads by itself: lib/load-in-view.test.tsx.
  const button = (c: HTMLElement) => c.querySelector("button");

  it("loads when the reader asks for it", () => {
    const onLoadOlder = vi.fn();
    const c = transcript([tool("done")], "idle", undefined, { onLoadOlder, hasMoreBefore: true });
    expect(button(c)?.textContent).toBe("Show earlier activity");
    act(() => button(c)?.click());
    expect(onLoadOlder).toHaveBeenCalledTimes(1);
  });

  it("loads as the reader scrolls up to it", () => {
    let report: IntersectionObserverCallback = () => {};
    vi.stubGlobal(
      "IntersectionObserver",
      class {
        constructor(callback: IntersectionObserverCallback) {
          report = callback;
        }
        observe() {}
        disconnect() {}
      },
    );
    try {
      const onLoadOlder = vi.fn();
      transcript([tool("done")], "idle", undefined, { onLoadOlder, hasMoreBefore: true });
      act(() => report([{ isIntersecting: true } as IntersectionObserverEntry], {} as IntersectionObserver));
      expect(onLoadOlder).toHaveBeenCalledTimes(1);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("says it is loading, and when a load failed", () => {
    const opts = { hasMoreBefore: true, loadingOlder: true };
    const loading = transcript([tool("done")], "idle", undefined, opts);
    expect(button(loading)?.textContent).toBe("Loading earlier activity");
    expect(spinners(button(loading) as HTMLElement)).toBe(1);
    const failed = transcript([tool("done")], "idle", undefined, { hasMoreBefore: true, olderFailed: true });
    expect(button(failed)?.textContent).toBe("Earlier activity didn't load. Try again");
    expect(spinners(button(failed) as HTMLElement)).toBe(0);
  });
});

describe("Remote Control", () => {
  /** A transcript of a session Ada started, as `me` sees it. */
  const seenBy = (me: G.UserId, items: Item[]) => render(turns({ me, items, status: "idle" }));
  const followable = (c: HTMLElement) => c.textContent?.includes("Followable in the Claude apps");

  it("is offered only to the person on whose Claude subscription the session ran", () => {
    expect(followable(seenBy(ada.id, [remote(ada)]))).toBe(true);
    expect(followable(seenBy(bo.id, [remote(ada)]))).toBe(false);
    // Bo resumed Ada's session, on Bo's subscription.
    expect(followable(seenBy(bo.id, [remote(bo)]))).toBe(true);
    expect(followable(seenBy(ada.id, [remote(bo)]))).toBe(false);
  });

  it("is the starter's where the control plane doesn't say whose it is", () => {
    const c = seenBy(ada.id, [remote()]);
    expect(c.querySelector("a")?.getAttribute("href")).toBe("claude://code/session_01AbC");
    expect(followable(seenBy(bo.id, [remote()]))).toBe(false);
  });
});

describe("a published screenshot", () => {
  const click = (el: Element, init: MouseEventInit = {}) => {
    const e = new MouseEvent("click", { bubbles: true, cancelable: true, ...init });
    act(() => {
      el.dispatchEvent(e);
    });
    return e;
  };
  const viewer = () => document.querySelector("dialog");

  it("opens over the page, not in a new tab, from its picture and its name", () => {
    const c = transcript([published()], "idle");
    const picture = c.querySelector('a[aria-label="View after.png"]') as HTMLAnchorElement;
    expect(picture.target).toBe("_blank");
    expect(viewer()).toBeNull();
    expect(click(picture).defaultPrevented).toBe(true);
    expect(viewer()?.getAttribute("aria-label")).toBe("after.png");
    for (const unmount of roots.splice(0)) unmount();
    const c2 = transcript([published()], "idle");
    const name = [...c2.querySelectorAll("a")].find(
      (a) => a.textContent === "after.png",
    ) as HTMLAnchorElement;
    expect(click(name).defaultPrevented).toBe(true);
    expect(viewer()?.getAttribute("aria-label")).toBe("after.png");
  });

  it("steps on to the session's next picture", () => {
    const c = transcript([published("before.png"), prose("Pushed."), published("after.png")], "idle");
    click(c.querySelector('a[aria-label="View before.png"]') as HTMLAnchorElement);
    const dialog = viewer() as HTMLDialogElement;
    expect(dialog.querySelector("p[aria-live]")?.textContent).toBe("before.png: 1 of 2");
    act(() => {
      dialog.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(dialog.getAttribute("aria-label")).toBe("after.png");
  });

  it("takes its room in the agent's answers before it loads", () => {
    const c = transcript([published(), prose("The new header: ![after.png](…)")], "idle");
    expect(c.querySelector("p[data-sizes]")?.getAttribute("data-sizes")).toBe(
      `https://app.fctl.test/api/v1/published/${"a".repeat(43)}/after.png 1440×900`,
    );
  });

  it("leaves a click with a modifier key to the browser, which opens a new tab", () => {
    const c = transcript([published()], "idle");
    const picture = c.querySelector('a[aria-label="View after.png"]') as HTMLAnchorElement;
    expect(click(picture, { metaKey: true }).defaultPrevented).toBe(false);
    expect(click(picture, { ctrlKey: true }).defaultPrevented).toBe(false);
    expect(viewer()).toBeNull();
  });
});

describe("images the agent read", () => {
  /** A `Read` of an image, which the session keeps until `expires`. */
  const read = (file: string, expires = Date.now() + 86_400_000): Item => {
    const kept: G.KeptImage = {
      id: `img_${++seq}`,
      media_type: "image/png",
      size: 125_879,
      width: 1526,
      height: 702,
      expires_at: expires,
    };
    return {
      kind: "tool",
      key: `read-${seq}`,
      seq,
      ts: seq * 1000,
      id: `toolu_${seq}`,
      name: "Read",
      input: { file_path: `/home/agent/screenshots/${file}` },
      result: { text: "", isError: false, images: [{ mediaType: "image/png", size: 125_879, kept }] },
      children: 0,
    };
  };
  const bash = (): Item => {
    const t = tool("ok");
    return t.kind === "tool"
      ? { ...t, input: { command: "true", description: "Retake the screenshots" } }
      : t;
  };
  const views = (c: HTMLElement) =>
    [...c.querySelectorAll<HTMLAnchorElement>('a[aria-label^="View "]')].map((a) =>
      a.getAttribute("aria-label"),
    );
  const lineOf = (c: HTMLElement, text: string) =>
    [...c.querySelectorAll("button")].find((b) => b.textContent?.startsWith(text));

  it("shows each under the call that read it, from the session, and opens it over the page", () => {
    const c = transcript([prose("Looking."), read("after.png"), prose("It looks right.")], "idle");
    const view = c.querySelector<HTMLAnchorElement>('a[aria-label="View after.png"]');
    expect(view?.getAttribute("href")).toMatch(/^\/api\/v1\/sessions\/ses_1\/images\/img_\d+$/);
    expect(view?.querySelector("img")?.getAttribute("src")).toBe(view?.getAttribute("href"));
    expect(view?.querySelector("img")?.getAttribute("width")).toBe("1526");
    act(() => view?.click());
    expect(document.querySelector("dialog")?.getAttribute("aria-label")).toBe("after.png");
  });

  it("shows those of a folded run under its line, and under their calls once it opens", () => {
    const c = transcript(
      [
        prose("Retaking them."),
        bash(),
        read("after-800.png"),
        read("after-light.png"),
        prose("Both look right."),
      ],
      "idle",
    );
    const run = lineOf(c, "Ran 1 command, read 2 files");
    expect(run?.getAttribute("aria-expanded")).toBe("false");
    expect(views(c)).toEqual(["View after-800.png", "View after-light.png"]);
    act(() => run?.click());
    // Once each, under its call.
    expect(views(c)).toEqual(["View after-800.png", "View after-light.png"]);
    expect(
      lineOf(c, "Read~/screenshots/after-800.png")
        ?.parentElement?.nextElementSibling?.querySelector("a")
        ?.getAttribute("aria-label"),
    ).toBe("View after-800.png");
  });

  it("says what a call read, and leaves out an image the session no longer keeps", () => {
    const c = transcript(
      [prose("Looking."), read("before.png", Date.now() - 1), read("after.png"), prose("Done.")],
      "idle",
    );
    expect(views(c)).toEqual(["View after.png"]);
    const run = lineOf(c, "Read 2 files");
    act(() => run?.click());
    act(() => lineOf(c, "Read~/screenshots/before.png")?.click());
    act(() => lineOf(c, "Read~/screenshots/after.png")?.click());
    const text = c.textContent ?? "";
    expect(text).toContain("PNG image, 1526×702, 126 KB · deleted after 7 days");
    expect(text).toContain("PNG image, 1526×702, 126 KB");
    expect(text).not.toContain("lines read");
  });
});

const memory = (over: Partial<G.Memory> = {}): G.Memory => ({
  id: "mem_1",
  project_id: "prj_1",
  text: "The e2e tests need Chromium: run npx playwright install chromium first.",
  session: { id: "ses_1", number: 3, title: "Fix the login redirect" },
  created_at: 0,
  ...over,
});
const kept = (code: string, m: G.Memory): Item => ({
  kind: "notice",
  key: `notice-${++seq}`,
  seq,
  ts: 0,
  notice: { level: "info", code, message: `Remembered: ${m.text}`, memory: m },
});

describe("what the agent keeps", () => {
  it("shows a note it remembered, with a link to it in the project's memory", () => {
    const c = render(turns({ items: [kept("memory_added", memory())], status: "idle", projectSlug: "app" }));
    expect(c.textContent).toContain("Remembered for later agents");
    expect(c.textContent).toContain("The e2e tests need Chromium");
    expect(c.querySelector("a")?.getAttribute("href")).toBe("/p/app?tab=memory#note-mem_1");
  });

  it("says a note it marked stale gave way to a newer one, without its id", () => {
    const old = memory({ stale: { at: 1, reason: "Replaced by mem_2", replaced_by: "mem_2" } });
    const c = transcript([kept("memory_stale", old)], "idle");
    expect(c.textContent).toContain("Marked a note stale");
    expect(c.textContent).toContain("A newer note takes its place.");
    expect(c.textContent).not.toContain("mem_2");
  });

  it("says which note a duplicate repeats, with a link to it", () => {
    const copy = memory({ stale: { at: 1, reason: "Duplicate of mem_0", duplicate_of: "mem_0" } });
    const c = render(turns({ items: [kept("memory_stale", copy)], status: "idle", projectSlug: "app" }));
    expect(c.textContent).toContain("Marked a note a duplicate");
    expect(c.textContent).toContain("It repeats another note.");
    expect(c.textContent).not.toContain("Duplicate of mem_0");
    const links = [...c.querySelectorAll("a")].map((a) => a.getAttribute("href"));
    expect(links).toContain("/p/app?tab=memory#note-mem_0");
  });

  it("shows a retrospective with its outcome and the parts that say something", () => {
    const r: G.Retrospective = {
      id: "rtr_1",
      project_id: "prj_1",
      session: { id: "ses_1", number: 3, title: "Fix the login redirect" },
      created_at: 0,
      outcome: "blocked",
      worked_on: "Moving the uploads to the new bucket.",
      challenges: "The sandbox has no credentials for it.",
      approach: " ",
    };
    const c = transcript(
      [
        {
          kind: "notice",
          key: "n-retro",
          seq: 99,
          ts: 0,
          notice: { level: "info", code: "retrospective", message: "Recorded", retrospective: r },
        },
      ],
      "idle",
    );
    expect(c.textContent).toContain("Retrospective");
    expect(c.textContent).not.toContain("Retrospective updated");
    expect(c.textContent).toContain("Blocked");
    expect(c.textContent).toContain("Worked onMoving the uploads to the new bucket.");
    expect(c.textContent).toContain("ChallengesThe sandbox has no credentials for it.");
    expect(c.textContent).not.toContain("Approach");
  });

  it("says when the agent updated a retrospective, as it now is", () => {
    const r: G.Retrospective = {
      id: "rtr_1",
      project_id: "prj_1",
      session: { id: "ses_1", number: 3, title: "Fix the login redirect" },
      created_at: 0,
      updated_at: 5,
      outcome: "completed",
      worked_on: "Moved the uploads to the new bucket.",
    };
    const c = transcript(
      [
        {
          kind: "notice",
          key: "n-retro",
          seq: 99,
          ts: 5,
          notice: { level: "info", code: "retrospective_updated", message: "Updated", retrospective: r },
        },
      ],
      "idle",
    );
    expect(c.textContent).toContain("Retrospective updated");
    expect(c.textContent).toContain("Completed");
    expect(c.textContent).toContain("Worked onMoved the uploads to the new bucket.");
  });
});

describe("messages from fctl", () => {
  const fromFctl = (text: string, review?: G.PassedOnReview): Item => ({
    kind: "user",
    key: `u-${++seq}`,
    seq,
    ts: 0,
    text,
    source: "system",
    review,
  });
  const told = (c: HTMLElement, name: string) =>
    [...c.querySelectorAll("button")].find((b) => b.textContent?.includes(name));

  it("show a review's findings in a few lines, with the message a click away", () => {
    const findings = Array.from(
      { length: 3 },
      (_, i) => `${i + 1}. Finding ${i + 1}\n   ${"Why. ".repeat(80)}`,
    );
    const text = `fctl's review agent reviewed commit 3f2a1c9 …:\n\n${findings.join("\n\n")}`;
    const review: G.PassedOnReview = {
      repo: { owner: "acme", name: "web" },
      number: 12,
      url: "https://github.com/acme/web/pull/12",
      sha: "3f2a1c9d",
      session: "ses_review",
      findings: [1, 2, 3].map((n) => ({
        severity: "medium",
        title: `Finding ${n}`,
        path: "src/a.rs",
        line: n,
      })),
    };
    const c = transcript([fromFctl(text, review)], "idle");
    expect(c.textContent).toContain("found 3 issues");
    expect(c.querySelectorAll("li")).toHaveLength(3);
    expect(c.textContent).not.toContain("Why.");
    act(() => told(c, "What fctl told the agent")?.click());
    expect(c.textContent).toContain("Why.");
  });

  it("show findings passed on before they carried the review in their first lines, the rest a click away", () => {
    const text = `fctl's review agent reviewed commit 3f2a1c9 …:\n\n${"1. A finding\n   Why.\n\n".repeat(10)}`;
    const c = transcript([fromFctl(text)], "idle");
    const all = told(c, "Show all");
    const shown = c.querySelector(`#${CSS.escape(all?.getAttribute("aria-controls") ?? "")}`);
    expect(shown?.className).toContain("line-clamp-5");
    act(() => all?.click());
    expect(all?.textContent).toBe("Show less");
    expect(all?.getAttribute("aria-expanded")).toBe("true");
    expect(shown?.className).not.toContain("line-clamp");
  });

  it("show the others whole: a review agent's task, a schedule's long task, people's messages", () => {
    const long = "Please look at this. ".repeat(60);
    const run = `${long}\n\n---\nfctl started this session on Monday on the project's schedule "Nightly", which runs daily, for Ada.`;
    const c = transcript(
      [
        fromFctl("Review acme/web#12, “Fix the login redirect”, at commit 3f2a1c9."),
        fromFctl(run),
        { kind: "user", key: "u-ada", seq: 1000, ts: 0, author: ada, text: long, source: "web" },
      ],
      "idle",
    );
    expect(told(c, "Show all")).toBeUndefined();
    expect(c.querySelector(".line-clamp-5")).toBeNull();
    expect(c.textContent).toContain("Review acme/web#12");
    expect(c.textContent?.split(long.trim())).toHaveLength(3);
    expect(c.textContent).toContain("fctl started this session on Monday");
  });
});

describe("tickets", () => {
  const ticket: G.SessionTicket = {
    tracker: "linear",
    id: "iss_1",
    key: "ENG-12",
    title: "Fix the login redirect loop",
    url: "https://linear.app/acme/issue/ENG-12",
  };
  const message = (t: G.TicketMessage, text = "Ada delegated ENG-12 to fctl in Linear"): Item => ({
    kind: "user",
    key: `u-${++seq}`,
    seq,
    ts: 0,
    author: ada,
    text,
    source: "api",
    ticket: t,
  });

  it("shows a delegated ticket as a card, with what fctl told the agent a click away", () => {
    const c = transcript(
      [
        message({
          ticket,
          event: "delegated",
          description: "Safari sends people back to /login.",
          state: { name: "Todo", kind: "unstarted" },
          labels: ["Bug"],
          explore: true,
        }),
      ],
      "idle",
    );
    expect(c.textContent).toContain("Ada");
    expect(c.textContent).toContain("delegated");
    expect(c.textContent).toContain("to fctl in Linear");
    expect(c.textContent).toContain("Fix the login redirect loop");
    expect(c.textContent).toContain("Safari sends people back to /login.");
    expect(c.textContent).toContain("Todo");
    expect(c.textContent).toContain("Exploration");
    expect(c.querySelector('a[href="https://linear.app/acme/issue/ENG-12"]')).not.toBeNull();
    expect(c.textContent).not.toContain("Ada delegated ENG-12 to fctl in Linear");
    const told = [...c.querySelectorAll("button")].find((b) => b.textContent === "What fctl told the agent");
    act(() => told?.click());
    expect(c.textContent).toContain("Ada delegated ENG-12 to fctl in Linear");
  });

  it("shows a reply from Linear as what its person wrote there", () => {
    const c = transcript(
      [message({ ticket, event: "replied", body: "Use the other API." }, "Ada replied")],
      "idle",
    );
    expect(c.textContent).toContain("replied on");
    expect(c.textContent).toContain("Use the other API.");
  });

  it("says what fctl posted in the tracker, which opens", () => {
    const notice: Item = {
      kind: "notice",
      key: `n-${++seq}`,
      seq,
      ts: 0,
      notice: {
        level: "info",
        code: "ticket_replied",
        message: "Replied on ENG-12 in Linear",
        ticket: {
          tracker: "linear",
          ticket: { key: "ENG-12", title: "Fix it", url: ticket.url },
          body: "Fixed: the cookie lost its SameSite setting.",
        },
      },
    };
    const c = transcript([notice], "idle");
    expect(c.textContent).toContain("Replied on ENG-12 in Linear");
    expect(c.textContent).not.toContain("Fixed: the cookie");
    const line = [...c.querySelectorAll("button")].find((b) => b.textContent?.startsWith("Replied on"));
    act(() => line?.click());
    expect(c.textContent).toContain("Fixed: the cookie lost its SameSite setting.");
  });

  it("says which labels an agent put on a ticket and took off", () => {
    const updated = (state?: G.TicketState): Item => ({
      kind: "notice",
      key: `n-${++seq}`,
      seq,
      ts: 0,
      notice: {
        level: "info",
        code: "ticket_updated",
        message: "Labeled acme/web#12 on GitHub: +bug, +needs info, −question",
        ticket: {
          tracker: "github",
          ticket: { key: "acme/web#12", title: "", url: "https://github.com/acme/web/issues/12" },
          state,
          labeled: ["bug", "needs info"],
          unlabeled: ["question"],
        },
      },
    });
    const c = transcript([updated()], "idle");
    expect(c.textContent).toContain("Labeled acme/web#12 on GitHub");
    expect(c.textContent).toContain("added bug");
    expect(c.textContent).toContain("added needs info");
    expect(c.textContent).toContain("removed question");
    expect(c.querySelector(".line-through")?.textContent).toBe("removed question");
    // A change of more than labels comes with the ticket's state.
    const more = transcript([updated({ name: "Closed", kind: "completed" })], "idle");
    expect(more.textContent).toContain("Changed acme/web#12 on GitHub");
    expect(more.textContent).toContain("Closed");
    expect(more.textContent).toContain("added bug");
  });
});

describe("Slack", () => {
  const url = "https://acme.slack.com/archives/C1/p1700000000000100";
  const message = (m: G.SlackMessage, text = "Ada Lovelace asked fctl in #web-team in Slack"): Item => ({
    kind: "user",
    key: `u-${++seq}`,
    seq,
    ts: 0,
    author: ada,
    text,
    source: "api",
    slack: m,
  });
  const told = (c: HTMLElement) =>
    [...c.querySelectorAll("button")].find((b) => b.textContent === "What fctl told the agent");

  it("shows a mention as Slack does: who, where, what they wrote, with what fctl told the agent a click away", () => {
    const c = transcript(
      [
        message({
          event: "mentioned",
          place: "channel",
          channel_name: "web-team",
          team_name: "Acme",
          by: { name: "Ada Lovelace", user: "U1" },
          body: "@fctl Safari sends people back to /login. Can you fix it?",
          url,
          context: 4,
        }),
      ],
      "idle",
    );
    expect(c.textContent).toContain("mentioned fctl in #web-team");
    expect(c.textContent).toContain("@fctl Safari sends people back to /login. Can you fix it?");
    expect(c.textContent).toContain("#web-team · Acme");
    expect(c.textContent).toContain("With 4 earlier messages of the thread, as information");
    expect(c.querySelector(`a[href="${url}"]`)).not.toBeNull();
    expect(c.textContent).not.toContain("Ada Lovelace asked fctl in #web-team in Slack");
    act(() => told(c)?.click());
    expect(c.textContent).toContain("Ada Lovelace asked fctl in #web-team in Slack");
  });

  it("says when what a message said was dropped once its session ended", () => {
    const c = transcript(
      [
        message(
          { event: "replied", place: "channel", channel_name: "web-team", dropped: true },
          "Ada replied",
        ),
      ],
      "idle",
    );
    expect(c.textContent).toContain("replied in the thread in #web-team");
    expect(c.textContent).toContain("What it said was dropped once the session ended");
  });

  it("links into Slack only where the link is Slack's", () => {
    const c = transcript(
      [
        message({
          event: "direct",
          place: "dm",
          body: "Look at the flaky test",
          url: "https://evil.example/archives/D1/p1",
        }),
      ],
      "idle",
    );
    expect(c.textContent).toContain("wrote to fctl");
    expect(c.textContent).toContain("Direct message");
    expect(c.querySelector('a[href^="https://evil.example"]')).toBeNull();
  });

  it("says what fctl posted in the thread, which opens, and what the agent read", () => {
    const notice = (code: string, slack: G.SlackNotice, text: string): Item => ({
      kind: "notice",
      key: `n-${++seq}`,
      seq,
      ts: 0,
      notice: { level: "info", code, message: text, slack },
    });
    const c = transcript(
      [
        notice(
          "slack_replied",
          {
            place: "channel",
            channel_name: "web-team",
            body: "Fixed: the cookie lost its SameSite setting.",
            url,
          },
          "Replied in #web-team",
        ),
        notice(
          "slack_read",
          { place: "channel", channel_name: "incidents", messages: 12 },
          "Read #incidents",
        ),
      ],
      "idle",
    );
    expect(c.textContent).toContain("Replied in #web-team");
    expect(c.textContent).toContain("Read 12 messages in #incidents");
    expect(c.textContent).not.toContain("Fixed: the cookie");
    const line = [...c.querySelectorAll("button")].find((b) => b.textContent?.startsWith("Replied in"));
    act(() => line?.click());
    expect(c.textContent).toContain("Fixed: the cookie lost its SameSite setting.");
    expect(c.querySelector(`a[href="${url}"]`)?.textContent).toContain("Open in Slack");
  });
});
