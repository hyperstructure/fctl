import { QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type * as G from "@/gen";
import type { Fix } from "@/lib/claude-refused";
import { queryClient } from "@/lib/queries";
import type { Item } from "@/lib/transcript";
import {
  ConnectClaudeDialog,
  type RefusalActions,
  RefusalContext,
  RefusedLine,
  RefusedNotice,
  refusedText,
  refusedTitle,
  SignInNotice,
} from "./claude-refused";
import { Composer } from "./composer";

vi.mock("@/lib/api", async (original) => ({
  ...(await original<typeof import("@/lib/api")>()),
  // Requests stay unanswered: what the tests show comes from their props.
  api: new Proxy({} as Record<string, unknown>, { get: () => () => new Promise(() => {}) }),
  workspaces: new Proxy({} as Record<string, unknown>, { get: () => () => new Promise(() => {}) }),
}));
vi.mock("@tanstack/react-router", () => ({
  Link: ({ to, search, children }: { to: string; search?: { tab?: string }; children: ReactNode }) => (
    <a href={search?.tab ? `${to}?tab=${search.tab}` : to}>{children}</a>
  ),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: (() => void)[] = [];
afterEach(() => {
  for (const unmount of roots.splice(0)) unmount();
  queryClient.clear();
});

function mount(node: ReactNode) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  act(() => root.render(<QueryClientProvider client={queryClient}>{node}</QueryClientProvider>));
  roots.push(() => {
    act(() => root.unmount());
    container.remove();
  });
  const button = (name: string) =>
    [...document.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim() === name);
  return { container, button, text: () => container.textContent ?? "" };
}

const TEXT = "Failed to authenticate. API Error: 401 OAuth access token is invalid.";

const refused = (
  more: Partial<Extract<Item, { kind: "refused" }>> = {},
): Extract<Item, { kind: "refused" }> => ({
  kind: "refused",
  key: "ref-4",
  seq: 4,
  ts: 0,
  why: "refused",
  text: TEXT,
  ...more,
});

const fresh: G.ClaudeCredentialInfo = {
  id: "crd_new",
  kind: "setup_token",
  label: "Laptop token",
  remote_control: false,
  status: "active",
  is_default: true,
  created_at: 10,
};

function actions(fix: Partial<Fix> = {}): RefusalActions {
  return {
    fix: { kind: "login", canAct: true, ...fix },
    connect: vi.fn(),
    carryOn: vi.fn(),
    carrying: false,
    refused: true,
  };
}

const card = (item: Extract<Item, { kind: "refused" }>, a?: RefusalActions) =>
  mount(
    <RefusalContext value={a}>
      <RefusedNotice item={item} />
    </RefusalContext>,
  );

describe("a connection Claude refused, in the transcript", () => {
  it("says what most likely happened and what Claude Code said, in place of its words", () => {
    const c = card(refused(), actions());
    expect(c.container.querySelector("h3")?.textContent).toBe("Your Claude login has most likely expired");
    expect(c.text()).toContain("Claude refused the session's Claude connection");
    expect(c.text()).toContain(
      "Claude no longer accepts the login this session runs on: Claude ends logins after a while. Messages to the agent fail the same way until the session moves to a connection that works.",
    );
    expect(c.container.querySelector('[data-find="refused:ref-4"]')?.textContent).toBe(TEXT);
  });

  it("connects Claude again first, then continues the session on the new connection", async () => {
    const a = actions();
    const c = card(refused(), a);
    expect(c.text()).toContain("Connect Claude again");
    expect(c.text()).toContain("Sign in with Claude, or connect a long-lived token, which lasts a year.");
    // The second step waits for the first.
    expect(c.button("Continue the session")).toBeUndefined();
    await act(async () => c.button("Connect Claude")?.click());
    expect(a.connect).toHaveBeenCalled();

    const done = actions({ next: fresh, carryOn: "continue" });
    const d = card(refused({ key: "ref-5" }), done);
    expect(d.text()).toContain("Claude is connected again");
    expect(d.text()).toContain("Laptop tokenLong-lived token · used for new sessions");
    expect(d.container.querySelector('[aria-label="Done"]')).not.toBeNull();
    await act(async () => d.button("Continue the session")?.click());
    expect(done.carryOn).toHaveBeenCalled();
  });

  it("resumes a failed session for its owner", () => {
    const c = card(refused(), actions({ next: fresh, carryOn: "resume" }));
    expect(c.text()).toContain("Resume the session on it");
    expect(c.button("Resume the session")).toBeDefined();
  });

  it("names the person whose connection it is, and offers to continue on yours", () => {
    const c = card(
      refused(),
      actions({ whose: "Ada", kind: "connection", next: fresh, carryOn: "continue" }),
    );
    expect(c.container.querySelector("h3")?.textContent).toBe(
      "Ada's Claude connection has most likely expired",
    );
    expect(c.text()).toContain(
      "Ada can connect Claude again in their settings, or you can continue the session on your own subscription.",
    );
    expect(c.text()).toContain("Continue the session on yours");
    expect(c.button("Continue on mine")).toBeDefined();
  });

  it("only says what happened to those who can't act on it", () => {
    const c = card(refused(), actions({ whose: "Ada", kind: "connection", canAct: false }));
    expect(c.text()).toContain("until Ada connects Claude again and the session moves to it");
    expect(c.container.querySelector("ol")).toBeNull();
    expect(c.container.querySelectorAll("button")).toHaveLength(0);
  });

  it("sends someone whose workspace keeps the refused connection to choose another there", () => {
    const c = card(refused(), actions({ kind: "token", chosenRefused: true, next: fresh }));
    expect(c.text()).toContain("which you chose for it");
    expect(c.container.querySelector('a[href="/settings?tab=workspaces"]')).not.toBeNull();
    // The connection that works is there already: nothing to connect, nothing that moves it here.
    expect(c.text()).toContain("Another of your connections works");
    expect(c.text()).toContain("Laptop token");
    expect(c.container.querySelectorAll("button")).toHaveLength(0);
  });

  it("says /login is no way out where Claude Code asks for it", () => {
    const c = card(refused({ why: "signed_out", text: "Not logged in · Please run /login" }), actions());
    expect(c.text()).toContain("Claude Code couldn't sign in to Claude");
    expect(c.text()).toContain("/login doesn't work in a session: fctl signs Claude Code in.");
  });

  it("folds a refusal something settled into a line that opens to Claude Code's words", async () => {
    const c = card(refused({ settled: "answered" }), actions());
    expect(c.container.querySelector("h3")).toBeNull();
    expect(c.text()).toBe("Claude refused the session's Claude connection");
    await act(async () => c.container.querySelector("button")?.click());
    expect(c.container.querySelector('[data-find="refused:ref-4"]')?.textContent).toBe(TEXT);
  });
});

describe("the words for a refusal", () => {
  it("say what kind of connection expired", () => {
    expect(refusedTitle({ kind: "token", canAct: true })).toBe("Your Claude token has most likely expired");
    expect(refusedTitle({ kind: "runners", canAct: true })).toBe(
      "The Claude token on your runners has most likely expired",
    );
    expect(refusedTitle({ kind: "connection", canAct: true })).toBe(
      "Your Claude connection has most likely expired",
    );
    expect(refusedText({ kind: "token", canAct: true }, "refused")).toMatch(
      /^Claude no longer accepts the long-lived token this session runs on: it ran out a year after claude setup-token made it, or it was revoked\./,
    );
    expect(refusedText({ kind: "connection", canAct: true }, "signed_out")).toMatch(
      /^Claude Code couldn't sign in with the Claude connection this session runs on\. /,
    );
  });
});

describe("/login typed into the session", () => {
  it("says where Claude Code's sign-in comes from, and connects Claude", async () => {
    const a = actions();
    const c = mount(
      <RefusalContext value={a}>
        <SignInNotice
          item={{
            kind: "sign_in",
            key: "si-9",
            seq: 9,
            ts: 0,
            command: "/login",
            text: "/login isn't available in this environment.",
          }}
        />
      </RefusalContext>,
    );
    expect(c.text()).toContain("/login doesn't work in a session");
    expect(c.text()).toContain("Claude Code signs in with the Claude connection fctl gives the session");
    await act(async () => c.button("Connect Claude")?.click());
    expect(a.connect).toHaveBeenCalled();
  });
});

describe("the line over the message box", () => {
  it("says what's next while Claude refuses the connection", async () => {
    const a = actions();
    const c = mount(<RefusedLine actions={a} />);
    expect(c.text()).toBe("Claude refused this session's connection.Connect Claude");
    await act(async () => c.button("Connect Claude")?.click());
    expect(a.connect).toHaveBeenCalled();
    expect(
      mount(<RefusedLine actions={actions({ next: fresh, carryOn: "continue" })} />).button("Continue on it"),
    ).toBeDefined();
    expect(
      mount(<RefusedLine actions={actions({ whose: "Ada", next: fresh, carryOn: "continue" })} />).button(
        "Continue on mine",
      ),
    ).toBeDefined();
    // The workspace keeps it on the refused one: the dialog says where to choose another.
    const chosen = actions({ chosenRefused: true, next: fresh });
    const line = mount(<RefusedLine actions={chosen} />);
    await act(async () => line.button("Choose another")?.click());
    expect(chosen.connect).toHaveBeenCalled();
  });

  function composer(more: Partial<Parameters<typeof Composer>[0]> = {}) {
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    act(() =>
      root.render(
        <QueryClientProvider client={queryClient}>
          <Composer
            {...{ status: "idle", role: "owner" }}
            viewers={[]}
            sessionId="ses_7"
            onSend={async () => {}}
            onInterrupt={() => {}}
            onTyping={() => {}}
            onResume={async () => {}}
            {...more}
          />
        </QueryClientProvider>,
      ),
    );
    roots.push(() => {
      act(() => root.unmount());
      container.remove();
    });
    const box = container.querySelector("textarea") as HTMLTextAreaElement;
    return {
      container,
      type(text: string) {
        act(() => {
          Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(box, text);
          box.dispatchEvent(new Event("input", { bubbles: true }));
        });
      },
    };
  }

  it("shows the refusal's line, and what /login does while someone types it", () => {
    const onConnect = vi.fn();
    const c = composer({
      refused: <span>Claude refused this session's connection.</span>,
      onConnectClaude: onConnect,
    });
    expect(c.container.textContent).toContain("Claude refused this session's connection.");
    c.type("/login");
    expect(c.container.textContent).toContain("/login doesn't work here: fctl signs Claude Code in.");
    expect(c.container.textContent).not.toContain("Claude refused this session's connection.");
    act(() =>
      [...c.container.querySelectorAll("button")].find((b) => b.textContent === "Connect Claude")?.click(),
    );
    expect(onConnect).toHaveBeenCalled();
    c.type("try to resume");
    expect(c.container.textContent).toContain("Claude refused this session's connection.");
  });
});

describe("connecting Claude from the session", () => {
  const me = { claude: [] as G.ClaudeCredentialInfo[] };

  it("offers the ways to connect, then going on with the session on the new connection", async () => {
    const c = mount(<ConnectClaudeDialog open onClose={() => {}} me={me} actions={actions()} />);
    const dialog = () => document.querySelector("dialog");
    expect(dialog()?.textContent).toContain("Connect Claude again");
    expect(dialog()?.textContent).toContain("Long-lived token");
    expect(dialog()?.textContent).toContain("Sign in with Claude");
    // Its title says what it is: the chooser's own heading stays out.
    expect(dialog()?.textContent).not.toContain("Add a connection");
    c.container.remove();

    const a = actions({ next: fresh, carryOn: "continue" });
    const d = mount(<ConnectClaudeDialog open onClose={() => {}} me={{ claude: [fresh] }} actions={a} />);
    const last = [...document.querySelectorAll("dialog")].at(-1);
    expect(last?.textContent).toContain("Claude is connected");
    expect(last?.textContent).toContain("Laptop token");
    await act(async () => d.button("Continue the session")?.click());
    expect(a.carryOn).toHaveBeenCalled();
  });

  it("shows the connection that works where the workspace keeps the refused one", () => {
    mount(
      <ConnectClaudeDialog
        open
        onClose={() => {}}
        me={{ claude: [fresh] }}
        actions={actions({ chosenRefused: true, next: fresh })}
      />,
    );
    const last = [...document.querySelectorAll("dialog")].at(-1);
    expect(last?.querySelector("h2")?.textContent).toBe("Another of your connections works");
    expect(last?.textContent).toContain("Laptop token");
    expect(last?.querySelector('a[href="/settings?tab=workspaces"]')).not.toBeNull();
    expect(last?.textContent).not.toContain("Continue the session");
  });

  it("says Claude is connected once a connection comes, where the session stays on its own", async () => {
    const at = () => [...document.querySelectorAll("dialog")].at(-1);
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    const render = (claude: G.ClaudeCredentialInfo[]) =>
      act(() =>
        root.render(
          <QueryClientProvider client={queryClient}>
            <ConnectClaudeDialog open onClose={() => {}} me={{ claude }} actions={actions()} />
          </QueryClientProvider>,
        ),
      );
    roots.push(() => {
      act(() => root.unmount());
      container.remove();
    });
    render([]);
    expect(at()?.querySelector("h2")?.textContent).toBe("Connect Claude again");
    render([fresh]);
    expect(at()?.querySelector("h2")?.textContent).toBe("Claude is connected");
    expect(at()?.textContent).toContain("New sessions run on it.");
    expect(at()?.textContent).toContain("Laptop token");
  });

  it("names a connection without a label by its kind, once", () => {
    const unnamed = { ...fresh, label: undefined, expires_at: Date.now() + 300 * 86_400_000 };
    mount(
      <ConnectClaudeDialog
        open
        onClose={() => {}}
        me={{ claude: [unnamed] }}
        actions={actions({ next: unnamed, carryOn: "continue" })}
      />,
    );
    const text = [...document.querySelectorAll("dialog")].at(-1)?.textContent ?? "";
    expect(text).toContain("Long-lived tokenUsed for new sessions · runs out on");
    expect(text).not.toContain("Long-lived tokenLong-lived token");
  });

  it("connects Claude without saying Claude refused it, when nothing stands", () => {
    mount(<ConnectClaudeDialog open onClose={() => {}} me={me} actions={{ ...actions(), refused: false }} />);
    const last = [...document.querySelectorAll("dialog")].at(-1);
    expect(last?.querySelector("h2")?.textContent).toBe("Connect Claude");
    expect(last?.textContent).toContain(
      "Claude Code signs in with the Claude connection fctl gives the session.",
    );
    expect(last?.textContent).not.toContain("refused");
  });
});
