import { QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type * as G from "@/gen";
import { keys, queryClient } from "@/lib/queries";
import { AutopilotTab } from "./autopilot";

const {
  answer,
  autopilot,
  autopilotFile,
  autopilotFiles,
  autopilotLog,
  decline,
  put,
  resume,
  toast,
  upload,
  wake,
} = vi.hoisted(() => ({
  answer: vi.fn(),
  decline: vi.fn(),
  autopilot: vi.fn(),
  autopilotFile: vi.fn(),
  autopilotFiles: vi.fn(),
  autopilotLog: vi.fn(),
  put: vi.fn(),
  resume: vi.fn(),
  toast: vi.fn(),
  upload: vi.fn(),
  wake: vi.fn(),
}));
// The autopilot, its log and files, answering, uploading, changing, resuming and waking it are
// answered; other requests wait.
const answered: Record<string, unknown> = {
  autopilot,
  autopilotFile,
  autopilotFiles,
  autopilotLog,
  answerAutopilot: answer,
  declineAutopilot: decline,
  uploadAttachment: upload,
  putAutopilot: put,
  resumeAutopilot: resume,
  wakeAutopilot: wake,
};
vi.mock("@/lib/api", () => ({
  api: new Proxy({} as Record<string, unknown>, {
    get: (_, k) => answered[k as string] ?? (() => new Promise(() => {})),
  }),
  ApiFailure: class extends Error {
    status: number;
    constructor(status: number) {
      super("Not found");
      this.status = status;
    }
  },
  workspaces: { get: () => new Promise(() => {}) },
}));
vi.mock("@tanstack/react-router", () => ({
  Link: ({ children }: { children: ReactNode }) => <a href="/">{children}</a>,
  useNavigate: () => vi.fn(),
}));
vi.mock("@/components/ui", async (actual) => ({
  ...(await actual<typeof import("@/components/ui")>()),
  toast,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// Its log and files wait, unless a test answers them.
beforeEach(() => {
  autopilotLog.mockImplementation(() => new Promise(() => {}));
  autopilotFiles.mockImplementation(() => new Promise(() => {}));
  autopilotFile.mockImplementation(() => new Promise(() => {}));
});
const roots: (() => void)[] = [];
afterEach(() => {
  for (const unmount of roots.splice(0)) unmount();
  queryClient.clear();
  vi.resetAllMocks();
});

function render(node: ReactNode) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  act(() => root.render(<QueryClientProvider client={queryClient}>{node}</QueryClientProvider>));
  roots.push(() => {
    act(() => root.unmount());
    container.remove();
  });
  return container;
}

const settle = () => act(() => new Promise((r) => setTimeout(r, 10)));

/** Signs in as `id`. */
const signIn = (id: string) =>
  queryClient.setQueryData(keys.me, { user: { id, name: id === "usr_ada" ? "Ada" : "Bo" } } as G.Me);

/** Clicks the button or menu item that reads `text`, wherever it shows (dialogs show in the body). */
async function click(text: string) {
  const found = [...document.body.querySelectorAll<HTMLElement>("button, [role=menuitem]")].find(
    (b) => b.textContent?.trim() === text || b.getAttribute("aria-label") === text,
  );
  expect(found, text).toBeTruthy();
  await act(async () => found?.click());
  await settle();
}

const project = (more: Partial<G.Project> = {}): G.Project => ({
  id: "prj_1",
  slug: "shop",
  name: "Shop",
  default_branch: "main",
  settings: {
    auto_pull_request: true,
    remote_control: true,
    claude_ai_connectors: true,
    credit_people: true,
    credit_claude: true,
    publish_screenshots: false,
    package_caches: false,
    project_memory: true,
    retrospectives: true,
    id_tokens: true,
    env: {},
  },
  role: "maintainer",
  created_by: { id: "usr_ada", name: "Ada" },
  created_at: 0,
  updated_at: 0,
  active_sessions: 0,
  total_sessions: 3,
  autopilot: { allowed: true, asks: 0, working: false },
  ...more,
});

const on = (more: Partial<G.Autopilot> = {}): G.Autopilot => ({
  project_id: "prj_1",
  project_slug: "shop",
  scope: "project",
  state: "on",
  owner: { id: "usr_ada", name: "Ada" },
  keep_owner: false,
  fresh_asked: false,
  direction: "Ship the **checkout**.",
  direction_at: Date.now() - 3_600_000,
  powers: ["settings"],
  check_in_minutes: 60,
  crew_max: 3,
  wake_at: Date.now() + 1_500_000,
  wake_reason: "check_in",
  check_ins: 2,
  notes: [],
  asks: [],
  crew: [],
  crew_total: 0,
  can: { steer: true, secrets: true, read: true },
  created_at: 0,
  updated_at: 0,
  ...more,
});

describe("a project's Autopilot tab", () => {
  it("says what an autopilot does, and offers directions, before the project is on autopilot", async () => {
    autopilot.mockResolvedValue(null);
    queryClient.setQueryData(keys.autopilot("prj_1"), null);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.textContent).toContain("A project that runs itself");
    expect(page.textContent).toContain("Experimental");
    expect(page.textContent).toContain("Build a product from a brief");
    expect(page.textContent).toContain("Write your own");
  });

  it("warns that autopilots are token hungry, and marks the plan your sessions run on", async () => {
    autopilot.mockResolvedValue(null);
    queryClient.setQueryData(keys.autopilot("prj_1"), null);
    queryClient.setQueryData(keys.me, {
      user: { id: "usr_ada", name: "Ada" },
      claude: [
        { id: "crd_max", subscription_type: "max", status: "active", is_default: false },
        { id: "crd_pro", subscription_type: "pro", status: "active", is_default: true },
      ],
    } as unknown as G.Me);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    const notice = page.querySelector("aside[aria-label='Autopilots are token hungry']");
    expect(notice?.textContent).toContain(
      "On a fresh build at full speed, those sessions may hit the plan's ceiling",
    );
    const plans = [...(notice?.querySelectorAll("li") ?? [])].map((li) => li.textContent);
    expect(plans).toEqual([
      "Claude ProYour planMay hit the five-hour limit",
      "Claude MaxUsually enough",
      "Claude UltraUsually enough",
    ]);
  });

  it("marks Ultra as your plan by its login's tier, and no plan without a Claude connection", async () => {
    autopilot.mockResolvedValue(null);
    queryClient.setQueryData(keys.autopilot("prj_1"), null);
    const me = (claude: unknown[]) =>
      queryClient.setQueryData(keys.me, { user: { id: "usr_ada", name: "Ada" }, claude } as unknown as G.Me);
    me([
      {
        id: "crd_1",
        subscription_type: "max",
        rate_limit_tier: "default_claude_max_20x",
        status: "active",
        is_default: true,
      },
    ]);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    const yours = () => page.querySelector("aside li span span")?.closest("li")?.textContent;
    expect(yours()).toBe("Claude UltraYour planUsually enough");
    me([]);
    await settle();
    expect(page.textContent).toContain("Autopilots are token hungry");
    expect(page.textContent).not.toContain("Your plan");
  });

  it("marks the plan of the connection your sessions in its workspace run on, once that's known", async () => {
    autopilot.mockResolvedValue(null);
    queryClient.setQueryData(keys.autopilot("prj_1"), null);
    const me = (claude: unknown[]) =>
      queryClient.setQueryData(keys.me, { user: { id: "usr_ada", name: "Ada" }, claude } as unknown as G.Me);
    const pro = { id: "crd_pro", subscription_type: "pro", status: "active", is_default: true };
    const max = { id: "crd_max", subscription_type: "max", status: "active", is_default: false };
    me([pro, max]);
    const inAcme = project({ workspace: { id: "wsp_1", slug: "acme", name: "Acme", color: "blue" } });
    const page = render(<AutopilotTab project={inAcme} />);
    await settle();
    const marked = () =>
      [...page.querySelectorAll("aside li")]
        .filter((li) => li.textContent?.includes("Your plan"))
        .map((li) => li.textContent);
    // Its workspace hasn't loaded: whichever plan it is, none is marked yet.
    expect(page.textContent).toContain("Autopilots are token hungry");
    expect(marked()).toEqual([]);
    // Ada's sessions in Acme run on her Max connection, not her default Pro one.
    queryClient.setQueryData(keys.workspace("wsp_1"), { id: "wsp_1", claude: "crd_max" } as G.Workspace);
    await settle();
    expect(marked()).toEqual(["Claude MaxYour planUsually enough"]);
    // One that stopped working runs nothing: the default one, which works, is marked.
    me([pro, { ...max, status: "invalid" }]);
    await settle();
    expect(marked()).toEqual(["Claude ProYour planMay hit the five-hour limit"]);
  });

  it("tells people who can't put it on who can", async () => {
    queryClient.setQueryData(keys.autopilot("prj_1"), null);
    autopilot.mockResolvedValue(null);
    const page = render(<AutopilotTab project={project({ role: "editor" })} />);
    await settle();
    expect(page.textContent).toContain("The project's maintainers and owners put the project on autopilot");
    expect(page.textContent).not.toContain("Write your own");
  });

  it("says where a workspace's admins let projects have one, before they do", async () => {
    queryClient.setQueryData(keys.autopilot("prj_1"), null);
    autopilot.mockResolvedValue(null);
    const page = render(
      <AutopilotTab
        project={project({
          autopilot: { allowed: false, state: "off", asks: 0, working: false },
          workspace: { id: "wsp_1", slug: "acme", name: "Acme", color: "blue" },
        })}
      />,
    );
    await settle();
    expect(page.textContent).toContain(
      "Acme's admins let projects have autopilots in the workspace's settings",
    );
  });

  it("shows what it asks, and sends the answer clicked", async () => {
    const asked = on({
      asks: [
        {
          id: "apa_1",
          kind: "question",
          text: "Which payment provider?",
          detail: "Stripe has **Apple Pay** built in.",
          options: ["Stripe", "Adyen"],
          status: "open",
          created_at: Date.now(),
        },
        {
          id: "apa_2",
          kind: "secret",
          text: "To charge cards in tests",
          secret: { name: "STRIPE_KEY", project_id: "prj_1", project_slug: "shop", exists: false },
          status: "open",
          created_at: Date.now(),
        },
      ],
    });
    autopilot.mockResolvedValue(asked);
    answer.mockResolvedValue(on());
    queryClient.setQueryData(keys.autopilot("prj_1"), asked);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.textContent).toContain("Waiting for you");
    expect(page.textContent).toContain("The autopilot asks you 2 things");
    expect(page.querySelector("strong")?.textContent).toBe("Apple Pay");
    expect(page.textContent).toContain("STRIPE_KEY");
    expect(page.textContent).toContain("The autopilot hears only that the secret is set");
    const stripe = [...page.querySelectorAll("button")].find((b) => b.textContent === "Stripe");
    await act(async () => stripe?.click());
    await settle();
    expect(answer).toHaveBeenCalledWith("prj_1", "apa_1", { answer: "Stripe" });
    expect(toast).toHaveBeenCalledWith("Answered: the autopilot hears now");
  });

  it("links the session it asks about, and sends that session the files attached to the answer", async () => {
    const asked = on({
      asks: [
        {
          id: "apa_3",
          kind: "question",
          text: "Could you send shop#41 the two product models?",
          options: ["Sent"],
          about: {
            id: "ses_41",
            project_id: "prj_1",
            project_slug: "shop",
            number: 41,
            title: "Colour matching",
          },
          status: "open",
          created_at: Date.now(),
        },
      ],
    });
    autopilot.mockResolvedValue(asked);
    answer.mockResolvedValue(on());
    const file: G.Attachment = { id: "att_1", name: "hotdog.3mf", media_type: "model/3mf", size: 1200 };
    upload.mockReturnValue({ promise: Promise.resolve(file), abort: vi.fn() });
    queryClient.setQueryData(keys.autopilot("prj_1"), asked);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    const link = [...page.querySelectorAll("a")].find((x) => x.textContent?.startsWith("shop#41"));
    expect(link?.textContent).toBe("shop#41Colour matching");
    expect(page.textContent).toContain(
      "The autopilot goes on with what it can meanwhile. Files you attach go to shop#41 with your answer, in a message from you.",
    );
    const input = page.querySelector<HTMLInputElement>("input[type=file]");
    expect(input).toBeTruthy();
    await act(async () => {
      if (!input) return;
      Object.defineProperty(input, "files", {
        value: [new File(["solid"], "hotdog.3mf", { type: "model/3mf" })],
        configurable: true,
      });
      input.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await settle();
    expect(upload).toHaveBeenCalledWith(
      { session: "ses_41" },
      expect.any(File),
      "hotdog.3mf",
      expect.any(Function),
    );
    expect(page.querySelector("[aria-label='Attached files']")?.textContent).toContain("hotdog.3mf");
    await click("Sent");
    expect(answer).toHaveBeenCalledWith("prj_1", "apa_3", { answer: "Sent", attachments: ["att_1"] });
    expect(toast).toHaveBeenCalledWith("Sent shop#41 the file: the autopilot hears now");
  });

  it("takes files for an ask about no session, for its session that asked", async () => {
    const asked = on({
      asks: [
        {
          id: "apa_4",
          kind: "question",
          text: "Which logo goes on the receipts?",
          options: ["The dark one"],
          session: { id: "ses_40", number: 40, title: "Shop autopilot" },
          status: "open",
          created_at: Date.now(),
        },
      ],
    });
    autopilot.mockResolvedValue(asked);
    answer.mockResolvedValue(on());
    const file: G.Attachment = { id: "att_2", name: "logo.svg", media_type: "image/svg+xml", size: 900 };
    upload.mockReturnValue({ promise: Promise.resolve(file), abort: vi.fn() });
    queryClient.setQueryData(keys.autopilot("prj_1"), asked);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.textContent).toContain(
      "The autopilot goes on with what it can meanwhile, and hears your answer at once, with any files you attach.",
    );
    const input = page.querySelector<HTMLInputElement>("input[type=file]");
    expect(input).toBeTruthy();
    await act(async () => {
      if (!input) return;
      Object.defineProperty(input, "files", {
        value: [new File(["<svg/>"], "logo.svg", { type: "image/svg+xml" })],
        configurable: true,
      });
      input.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await settle();
    expect(upload).toHaveBeenCalledWith(
      { session: "ses_40" },
      expect.any(File),
      "logo.svg",
      expect.any(Function),
    );
    await click("The dark one");
    expect(answer).toHaveBeenCalledWith("prj_1", "apa_4", { answer: "The dark one", attachments: ["att_2"] });
    expect(toast).toHaveBeenCalledWith("Answered, with the file: the autopilot hears now");
  });

  it.each([
    ["its session that asked", {}],
    [
      "the session it asks about",
      { about_gone: true, session: { id: "ses_40", number: 40, title: "Shop autopilot" } },
    ],
  ])("offers no files for an ask once %s is gone", async (_, more) => {
    const asked = on({
      asks: [
        {
          id: "apa_1",
          kind: "question",
          text: "Which payment provider?",
          status: "open",
          created_at: Date.now(),
          ...more,
        },
      ],
    });
    autopilot.mockResolvedValue(asked);
    queryClient.setQueryData(keys.autopilot("prj_1"), asked);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.querySelector("input[type=file]")).toBeNull();
    expect(page.textContent).toContain(
      "The autopilot goes on with what it can meanwhile, and hears your answer at once.",
    );
  });

  it("shows those who can't steer a workspace's autopilot that it runs, and not what it does", async () => {
    const runs = on({ scope: "workspace", can: { steer: false, secrets: false, read: false } });
    autopilot.mockResolvedValue(runs);
    queryClient.setQueryData(keys.autopilot("prj_1"), runs);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.textContent).toContain(
      "its plan, files, sessions, asks and log are for the workspace's admins",
    );
    expect(page.textContent).not.toContain("Ship the");
    expect(page.textContent).toContain("Checks in every hour");
  });

  it("tells people who can't answer a workspace's autopilot that its admins do", async () => {
    const asked = on({
      scope: "workspace",
      can: { steer: false, secrets: true, read: true },
      asks: [
        { id: "apa_1", kind: "question", text: "Which domain?", status: "open", created_at: Date.now() },
      ],
    });
    autopilot.mockResolvedValue(asked);
    queryClient.setQueryData(keys.autopilot("prj_1"), asked);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.textContent).toContain("Which domain?");
    expect(page.textContent).toContain("The workspace's admins answer this.");
    expect([...page.querySelectorAll("button")].some((b) => b.textContent === "Wake now")).toBe(false);
  });

  it("lets its owner keep it on their subscription when others change it, warning them first", async () => {
    signIn("usr_ada");
    const mine = on();
    autopilot.mockResolvedValue(mine);
    put.mockResolvedValue(on({ keep_owner: true }));
    queryClient.setQueryData(keys.autopilot("prj_1"), mine);
    render(<AutopilotTab project={project()} />);
    await settle();
    await click("More");
    await click("Change how the autopilot works…");
    expect(document.body.textContent).toContain("Only for a project whose people you all trust.");
    expect(document.body.textContent).not.toContain("Run autopilot on your subscription…");
    const keep = document.getElementById("autopilot-keep") as HTMLInputElement;
    expect(keep.checked).toBe(false);
    await act(async () => keep.click());
    expect(document.body.textContent).toContain(
      "Any of them can then run the autopilot as hard as they choose on your plan",
    );
    await click("Save");
    expect(put).toHaveBeenCalledWith("prj_1", expect.objectContaining({ keep_owner: true }));
    expect(toast).toHaveBeenCalledWith("Changed");
    expect(document.body.textContent).toContain(
      "Stays on your subscription when others change or resume the autopilot",
    );
  });

  it("manages people's sessions once people choose it, which runs it on the chooser's plan", async () => {
    signIn("usr_bo");
    const a = on();
    autopilot.mockResolvedValue(a);
    put.mockResolvedValue(on({ powers: ["settings", "others"], owner: { id: "usr_bo", name: "Bo" } }));
    queryClient.setQueryData(keys.autopilot("prj_1"), a);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.textContent).not.toContain("Manages the sessions people start");
    await click("More");
    await click("Change how the autopilot works…");
    const others = document.getElementById("power-others") as HTMLInputElement;
    expect(others.checked).toBe(false);
    expect(document.body.textContent).toContain("Manage people's sessions");
    expect(document.body.textContent).not.toContain("Changing how much it works moves it to yours");
    await act(async () => others.click());
    // It wakes for each of theirs then, which spends a plan: Bo's, from now on.
    expect(document.body.textContent).toContain(
      "The autopilot runs on Ada's Claude subscription. Changing how much it works moves it to yours from now on.",
    );
    await click("Save");
    expect(put).toHaveBeenCalledWith(
      "prj_1",
      expect.objectContaining({ powers: expect.arrayContaining(["settings", "others"]) }),
    );
    expect(toast).toHaveBeenCalledWith("Changed: the autopilot runs on your subscription from now on");
    expect(page.textContent).toContain("Manages the sessions people start in the project too");
    // Its own line, not among the powers listed after its sessions.
    expect(page.textContent).not.toContain("manage people's sessions");
  });

  it("chooses when a fresh session takes over, and says how full its session is", async () => {
    signIn("usr_ada");
    const session = {
      id: "ses_4",
      number: 4,
      status: "idle" as const,
      started_at: 0,
      context_tokens: 180_000,
    };
    const a = on({ session });
    autopilot.mockResolvedValue(a);
    put.mockResolvedValue(on({ session, handoff_at: 200_000 }));
    queryClient.setQueryData(keys.autopilot("prj_1"), a);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.textContent).toContain(
      "A fresh session takes over after 12 hours · the current session holds 180K",
    );
    await click("More");
    await click("Change how the autopilot works…");
    expect(document.body.textContent).toContain("The current session holds 180K tokens now.");
    const choose = async (text: string) => {
      const list = document.body.querySelector<HTMLElement>('[aria-label="When a fresh session takes over"]');
      await act(async () => list?.click());
      const option = [...document.body.querySelectorAll<HTMLElement>('[role="option"]')].find((o) =>
        o.textContent?.startsWith(text),
      );
      expect(option, text).toBeTruthy();
      await act(async () => option?.click());
      await settle();
    };
    await choose("At another size");
    const tokens = document.body.querySelector<HTMLInputElement>('[aria-label="Tokens of context"]');
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(tokens, "200k");
      tokens?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    // Its session takes a step meanwhile, and the tab hears of it: what's typed stays.
    await act(async () =>
      queryClient.setQueryData(
        keys.autopilot("prj_1"),
        on({ session: { ...session, context_tokens: 190_000 } }),
      ),
    );
    await settle();
    expect(document.body.querySelector<HTMLInputElement>('[aria-label="Tokens of context"]')?.value).toBe(
      "200k",
    );
    await click("Save");
    expect(put).toHaveBeenCalledWith("prj_1", expect.objectContaining({ handoff_at: 200_000 }));
    expect(page.textContent).toContain(
      "A fresh session takes over at 200K tokens of context, or after 12 hours · the current session holds 180K",
    );
    // Only after 12 hours again: sent as 0, which the API reads as none.
    await click("More");
    await click("Change how the autopilot works…");
    await choose("After 12 hours");
    await click("Save");
    expect(put).toHaveBeenLastCalledWith("prj_1", expect.objectContaining({ handoff_at: 0 }));
  });

  it("hands off to a fresh session, at once or once its turn ends", async () => {
    signIn("usr_bo");
    const session = { id: "ses_4", number: 4, status: "idle" as const, started_at: 0 };
    const resting = on({ session });
    autopilot.mockResolvedValue(resting);
    wake.mockResolvedValue(on({ session, fresh_asked: true, wake_at: Date.now(), wake_reason: "fresh" }));
    queryClient.setQueryData(keys.autopilot("prj_1"), resting);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    await click("More");
    await click("Hand off to a fresh session");
    expect(wake).toHaveBeenCalledWith("prj_1", { fresh: true });
    expect(toast).toHaveBeenCalledWith("A fresh session takes over now");
    expect(page.textContent).toContain("A fresh session takes over now.");
    // At work, it finishes its turn first, and the tab says so meanwhile.
    const working = on({ session: { ...session, status: "running" }, fresh_asked: true });
    wake.mockResolvedValue(working);
    await click("More");
    await click("Hand off to a fresh session");
    expect(toast).toHaveBeenLastCalledWith("A fresh session takes over once this turn ends");
    expect(page.textContent).toContain(
      "The autopilot works in session #4 now. A fresh session takes over once this turn ends.",
    );
  });

  it("offers a fresh session only while it's on and has a session", async () => {
    signIn("usr_ada");
    const paused = on({
      state: "paused",
      session: { id: "ses_4", number: 4, status: "stopped", started_at: 0 },
    });
    autopilot.mockResolvedValue(paused);
    queryClient.setQueryData(keys.autopilot("prj_1"), paused);
    render(<AutopilotTab project={project()} />);
    await settle();
    await click("More");
    expect(document.body.textContent).toContain("Watch the autopilot's session");
    expect(document.body.textContent).not.toContain("Hand off to a fresh session");
  });

  it("tells others whose subscription a kept one stays on, and lets them take it over", async () => {
    signIn("usr_bo");
    const kept = on({ keep_owner: true, crew_max: 3 });
    autopilot.mockResolvedValue(kept);
    put.mockResolvedValue(kept);
    queryClient.setQueryData(keys.autopilot("prj_1"), kept);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.textContent).toContain(
      "Stays on Ada's subscription when others change or resume the autopilot",
    );
    await click("More");
    await click("Change how the autopilot works…");
    // Not theirs to choose.
    expect(document.getElementById("autopilot-keep")).toBeNull();
    await click("Cancel");
    await click("More");
    await click("Run autopilot on your subscription…");
    expect(document.body.textContent).toContain("It no longer runs on Ada's Claude subscription");
    put.mockResolvedValue(on({ owner: { id: "usr_bo", name: "Bo" } }));
    await click("Run on my subscription");
    expect(put).toHaveBeenCalledWith("prj_1", { take_over: true });
    expect(toast).toHaveBeenCalledWith("The autopilot runs on your subscription now");
  });

  it("says a resume by someone else keeps a kept one on its owner's subscription", async () => {
    signIn("usr_bo");
    const paused = on({ state: "paused", keep_owner: true, paused_at: Date.now() - 60_000 });
    autopilot.mockResolvedValue(paused);
    resume.mockResolvedValue(on({ keep_owner: true }));
    queryClient.setQueryData(keys.autopilot("prj_1"), paused);
    render(<AutopilotTab project={project()} />);
    await settle();
    await click("Resume");
    expect(toast).toHaveBeenCalledWith("Resumed: the autopilot wakes now");
    // Its owner couldn't run it any more, so it became theirs.
    resume.mockResolvedValue(on({ owner: { id: "usr_bo", name: "Bo" } }));
    queryClient.setQueryData(keys.autopilot("prj_1"), paused);
    await settle();
    await click("Resume");
    expect(toast).toHaveBeenCalledWith("Resumed, on your subscription: the autopilot wakes now");
  });

  it("asks whether an answer wakes it while it's paused, and wakes it with the answer first", async () => {
    signIn("usr_ada");
    const paused = on({
      state: "paused",
      pauser: "itself",
      paused_at: Date.now() - 60_000,
      paused_reason: "Waiting for the payment provider",
      asks: [
        {
          id: "apa_1",
          kind: "question",
          text: "Which payment provider?",
          options: ["Stripe", "Adyen"],
          status: "open",
          created_at: Date.now(),
        },
      ],
    });
    autopilot.mockResolvedValue(paused);
    answer.mockResolvedValue(on());
    queryClient.setQueryData(keys.autopilot("prj_1"), paused);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.textContent).toContain(
      "The autopilot is paused, so it hears your answer once resumed: sending asks whether to wake it now.",
    );
    await click("Stripe");
    // Nothing went: it asks first, with waking it focused, so Enter again wakes it.
    expect(answer).not.toHaveBeenCalled();
    const card = page.querySelector("[role=alertdialog]");
    expect(card?.textContent).toContain("The autopilot is paused");
    expect(card?.textContent).toContain("The autopilot paused itself");
    expect(card?.textContent).toContain("Waiting for the payment provider");
    expect(card?.textContent).toContain(
      "The autopilot resumes and takes your answer up at once, as what it waited for.",
    );
    expect(card?.textContent).toContain("esc back to your answer");
    expect(document.activeElement?.textContent).toContain("Wake the autopilot and answer");
    expect(page.querySelector("[aria-pressed=true]")?.textContent).toBe("Stripe");
    await click(
      "Wake the autopilot and answerThe autopilot resumes and takes your answer up at once, as what it waited for.",
    );
    expect(answer).toHaveBeenCalledWith("prj_1", "apa_1", { answer: "Stripe", wake_autopilot: true });
    expect(toast).toHaveBeenCalledWith("Answered, and woke the autopilot: it takes this up now");
  });

  it("answers a paused autopilot without waking it, or goes back to the answer", async () => {
    signIn("usr_bo");
    const paused = on({
      state: "paused",
      paused_by: { id: "usr_ada", name: "Ada" },
      pauser: "person",
      paused_at: Date.now() - 60_000,
      asks: [
        {
          id: "apa_1",
          kind: "question",
          text: "Which payment provider?",
          status: "open",
          created_at: Date.now(),
        },
      ],
    });
    autopilot.mockResolvedValue(paused);
    answer.mockResolvedValue(paused);
    queryClient.setQueryData(keys.autopilot("prj_1"), paused);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    const box = page.querySelector<HTMLTextAreaElement>("textarea[aria-label='Your answer']");
    expect(box).toBeTruthy();
    if (!box) return;
    const type = (text: string) =>
      act(() => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(box, text);
        box.dispatchEvent(new Event("input", { bubbles: true }));
      });
    const key = (init: KeyboardEventInit, on: Element) =>
      act(() => {
        on.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, ...init }));
      });
    type("Stripe");
    await key({ key: "Enter", metaKey: true }, box);
    const card = () => page.querySelector("[role=alertdialog]");
    // Waking it would run it on the reader's subscription: the card says so.
    expect(card()?.textContent).toContain("Ada paused the autopilot");
    expect(card()?.textContent).toContain("From now on the autopilot runs on your Claude subscription.");
    // Escape goes back to the answer, as it was.
    const focused = document.activeElement;
    expect(focused?.textContent).toContain("Wake the autopilot and answer");
    if (focused) await key({ key: "Escape" }, focused);
    expect(card()).toBeNull();
    expect(box.value).toBe("Stripe");
    // An answer changed while the card shows asks afresh, rather than send the one it opened for.
    await key({ key: "Enter", metaKey: true }, box);
    expect(card()).not.toBeNull();
    type("Adyen");
    expect(card()).toBeNull();
    type("Stripe");
    await key({ key: "Enter", metaKey: true }, box);
    await click(
      "Answer without waking the autopilotThe autopilot stays paused, and hears your answer once someone resumes it.",
    );
    expect(answer).toHaveBeenCalledWith("prj_1", "apa_1", { answer: "Stripe" });
    expect(answer.mock.calls[0]?.[2]?.wake_autopilot).toBeUndefined();
    expect(toast).toHaveBeenCalledWith("Answered: the autopilot hears once it's resumed");
  });

  it("keeps the card while an answer goes, and after it failed unless the answer changed meanwhile", async () => {
    const paused = on({
      state: "paused",
      pauser: "itself",
      asks: [{ id: "apa_1", kind: "question", text: "Which?", status: "open", created_at: Date.now() }],
    });
    autopilot.mockResolvedValue(paused);
    let refuse: (e: Error) => void = () => {};
    answer.mockImplementation(() => new Promise((_, no) => (refuse = no)));
    queryClient.setQueryData(keys.autopilot("prj_1"), paused);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    const box = page.querySelector<HTMLTextAreaElement>("textarea[aria-label='Your answer']");
    if (!box) throw new Error("no box");
    const type = (text: string) =>
      act(() => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(box, text);
        box.dispatchEvent(new Event("input", { bubbles: true }));
      });
    type("Stripe");
    act(() => {
      box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", metaKey: true, bubbles: true }));
    });
    await click(
      "Wake the autopilot and answerThe autopilot resumes and takes your answer up at once, as what it waited for.",
    );
    expect(answer).toHaveBeenCalledTimes(1);
    // Typing while it goes leaves the card, which shows how it goes.
    type("Stripe, please");
    const card = () => page.querySelector("[role=alertdialog]");
    expect(card()).not.toBeNull();
    await act(async () => refuse(new Error("You appear to be offline.")));
    await settle();
    // Failed, the card goes, as the answer changed meanwhile: it would send the old one.
    expect(card()).toBeNull();
    expect(box.value).toBe("Stripe, please");
    // Unchanged, a failed answer keeps its card, to try again.
    act(() => {
      box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", metaKey: true, bubbles: true }));
    });
    await click(
      "Wake the autopilot and answerThe autopilot resumes and takes your answer up at once, as what it waited for.",
    );
    await act(async () => refuse(new Error("You appear to be offline.")));
    await settle();
    expect(card()).not.toBeNull();
  });

  it("says when a wake asked with an answer left it paused", async () => {
    const paused = on({
      state: "paused",
      pauser: "itself",
      asks: [
        {
          id: "apa_1",
          kind: "question",
          text: "Which?",
          options: ["Stripe"],
          status: "open",
          created_at: Date.now(),
        },
      ],
    });
    autopilot.mockResolvedValue(paused);
    answer.mockResolvedValue(on({ state: "paused" }));
    queryClient.setQueryData(keys.autopilot("prj_1"), paused);
    render(<AutopilotTab project={project()} />);
    await settle();
    await click("Stripe");
    await click(
      "Wake the autopilot and answerThe autopilot resumes and takes your answer up at once, as what it waited for.",
    );
    expect(toast).toHaveBeenCalledWith(
      "Answered, but the autopilot is still paused: resume it to wake it",
      "error",
    );
  });

  it("declines what a paused autopilot asks with or without waking it", async () => {
    const paused = on({
      state: "paused",
      pauser: "itself",
      asks: [{ id: "apa_1", kind: "question", text: "Which?", status: "open", created_at: Date.now() }],
    });
    autopilot.mockResolvedValue(paused);
    decline.mockResolvedValue(on());
    queryClient.setQueryData(keys.autopilot("prj_1"), paused);
    render(<AutopilotTab project={project()} />);
    await settle();
    await click("Decline…");
    expect(document.body.textContent).toContain("The autopilot is paused, so it hears your no");
    expect([...document.body.querySelectorAll("button")].some((b) => b.textContent === "Cancel")).toBe(false);
    await click("Wake the autopilot and decline");
    expect(decline).toHaveBeenCalledWith("prj_1", "apa_1", { wake_autopilot: true });
    expect(toast).toHaveBeenCalledWith("Declined, and woke the autopilot: it takes this up now");
  });

  it("asks whether a secret saved while it's paused wakes it", async () => {
    const paused = on({
      state: "paused",
      pauser: "itself",
      asks: [
        {
          id: "apa_2",
          kind: "secret",
          text: "To charge cards in tests",
          secret: { name: "STRIPE_KEY", project_id: "prj_1", project_slug: "shop", exists: false },
          status: "open",
          created_at: Date.now(),
        },
      ],
    });
    autopilot.mockResolvedValue(paused);
    answer.mockResolvedValue(paused);
    queryClient.setQueryData(keys.autopilot("prj_1"), paused);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    const field = page.querySelector<HTMLInputElement>("input[aria-label='The value of STRIPE_KEY']");
    if (!field) throw new Error("no field");
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(field, "sk_test_1");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click("Save secret");
    expect(answer).not.toHaveBeenCalled();
    expect(page.querySelector("[role=alertdialog]")?.textContent).toContain(
      "The secret is saved either way.",
    );
    // Cleared while the card shows, the card goes, and nothing empty is sent.
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(field, "");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(page.querySelector("[role=alertdialog]")).toBeNull();
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(field, "sk_test_1");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click("Save secret");
    await click(
      "Save without waking the autopilotThe secret is saved, and the autopilot stays paused: it hears that the secret is set once someone resumes it.",
    );
    expect(answer).toHaveBeenCalledWith("prj_1", "apa_2", { secret: "sk_test_1" });
    expect(toast).toHaveBeenCalledWith("STRIPE_KEY is set: the autopilot hears once it's resumed");
  });

  it("shows its plan's progress, and that it's paused, and by whom", async () => {
    const paused = on({
      state: "paused",
      paused_by: { id: "usr_ada", name: "Ada" },
      paused_at: Date.now() - 60_000,
      plan: "- [x] Cart\n- [ ] Checkout\n- [ ] Receipts",
      plan_at: Date.now() - 60_000,
    });
    autopilot.mockResolvedValue(paused);
    queryClient.setQueryData(keys.autopilot("prj_1"), paused);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    expect(page.textContent).toContain("Paused");
    expect(page.textContent).toContain("Ada paused the autopilot");
    expect(page.textContent).toContain("1 of 3");
    expect([...page.querySelectorAll("button")].some((b) => b.textContent === "Resume")).toBe(true);
  });

  it("shows the files it keeps once it keeps any, and opens one to read", async () => {
    autopilot.mockResolvedValue(on());
    queryClient.setQueryData(keys.autopilot("prj_1"), on());
    const files = (list: G.AutopilotFile[]): G.AutopilotFiles => ({
      files: list,
      bytes: list.reduce((n, f) => n + f.size, 0),
      max_bytes: 4_000_000,
      max_file_bytes: 256_000,
      max_files: 100,
    });
    autopilotFiles.mockResolvedValue(files([]));
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    // None yet: no card.
    expect(page.textContent).not.toContain("Files");
    const watch = { name: "watch-deploy.sh", size: 2_140, created_at: 0, updated_at: Date.now() - 120_000 };
    const draft = { name: "summary.md", size: 48_600, created_at: 0, updated_at: Date.now() - 60_000 };
    autopilotFiles.mockResolvedValue(files([draft, watch]));
    await act(() => queryClient.invalidateQueries({ queryKey: keys.autopilotFiles("prj_1") }));
    await settle();
    const card = [...page.querySelectorAll("section")].find((s) => s.textContent?.startsWith("Files"));
    expect(card?.textContent).toContain("51 KB");
    expect(card?.textContent).toContain(
      "Kept for the autopilot's next sessions, which start in a new sandbox",
    );
    expect([...(card?.querySelectorAll("li") ?? [])].map((li) => li.textContent)).toEqual([
      "summary.md1m",
      "watch-deploy.sh2m",
    ]);
    autopilotFile.mockResolvedValue({ ...watch, content: "#!/bin/sh\ngh run watch\n" });
    const open = card?.querySelector<HTMLButtonElement>("button[title='Open watch-deploy.sh']");
    await act(async () => open?.click());
    await settle();
    expect(autopilotFile).toHaveBeenCalledWith("prj_1", "watch-deploy.sh");
    const dialog = [...document.body.querySelectorAll("dialog")].find((d) => d.querySelector("pre"));
    expect(dialog?.querySelector("pre")?.textContent).toBe("#!/bin/sh\ngh run watch\n");
    expect(dialog?.textContent).toContain("2 KB, written 2m ago");
    expect(dialog?.textContent).toContain("Copy");
  });

  it("logs a schedule it ran with the session it started, and the schedule's name a link", async () => {
    autopilot.mockResolvedValue(on());
    queryClient.setQueryData(keys.autopilot("prj_1"), on());
    autopilotLog.mockResolvedValue({
      entries: [
        {
          id: "apl_1",
          at: Date.now() - 60_000,
          kind: "schedule",
          text: "Ran the schedule “Nightly *deps*” now",
          session: { id: "ses_42", number: 42, title: "Update the dependencies" },
          project_slug: "shop",
          schedule: { id: "sch_1", name: "Nightly *deps*" },
        },
      ],
      has_more: false,
    } satisfies G.AutopilotLog);
    const page = render(<AutopilotTab project={project()} />);
    await settle();
    // fctl's line, as it is: a schedule's name isn't Markdown.
    expect(page.textContent).toContain("Ran the schedule “Nightly *deps*” now");
    const texts = [...page.querySelectorAll("a")].map((a) => a.textContent);
    expect(texts).toContain("“Nightly *deps*”");
    expect(texts.some((t) => t?.includes("#42") && t.includes("Update the dependencies"))).toBe(true);
  });
});
