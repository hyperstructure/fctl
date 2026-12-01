import { QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type * as G from "@/gen";
import { keys, queryClient } from "@/lib/queries";
import { DEFAULT_SLACK_INSTRUCTIONS, RULES } from "@/lib/slack-writing";
import { SlackWriting } from "./writing";

const updateSlack = vi.hoisted(() => vi.fn());
const toast = vi.hoisted(() => vi.fn());

vi.mock("@/lib/api", async () => {
  const actual = await vi.importActual<typeof import("@/lib/api")>("@/lib/api");
  return { ApiFailure: actual.ApiFailure, workspaces: { updateSlack } };
});
vi.mock("@tanstack/react-router", () => ({ useBlocker: () => ({ status: "idle" }) }));
vi.mock("@/components/ui", async (actual) => ({ ...(await actual<object>()), toast }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: (() => void)[] = [];
afterEach(() => {
  for (const unmount of roots.splice(0)) unmount();
  queryClient.clear();
  updateSlack.mockReset();
  toast.mockReset();
});

const workspace = (role: G.WorkspaceRole) => ({ id: "wsp_1", name: "Acme", role }) as unknown as G.Workspace;

const connection = (settings: Partial<G.SlackSettings> = {}) =>
  ({
    team: "T1",
    name: "Acme Corp",
    settings: { agent_replies: true, ...settings },
  }) as unknown as G.SlackConnection;

function render(c: G.SlackConnection, role: G.WorkspaceRole = "admin") {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  const draw = (c: G.SlackConnection) =>
    act(() =>
      root.render(
        <QueryClientProvider client={queryClient}>
          <SlackWriting w={workspace(role)} c={c} admin={role === "admin"} />
        </QueryClientProvider>,
      ),
    );
  draw(c);
  roots.push(() => {
    act(() => root.unmount());
    container.remove();
  });
  return { container, draw };
}

const field = (c: HTMLElement) => c.querySelector("textarea") as HTMLTextAreaElement;
const button = (c: HTMLElement, text: string) =>
  [...c.querySelectorAll("button")].find((b) => b.textContent?.trim() === text);

function type(c: HTMLElement, text: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(field(c), text);
    field(c).dispatchEvent(new Event("input", { bubbles: true }));
  });
}

const settle = () => act(() => new Promise((done) => setTimeout(done, 10)));
const click = async (el: Element | null | undefined) => {
  await act(async () => {
    el?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  });
  await settle();
};

describe("how agents write in Slack", () => {
  it("starts admins from fctl's guidance, with nothing to save", () => {
    const { container: c } = render(connection());
    expect(field(c).value).toBe(DEFAULT_SLACK_INSTRUCTIONS);
    expect(c.textContent).toContain("the last message of each of their turns, and their own replies");
    expect(c.textContent).toContain("fctl's guidance, which changes with fctl");
    expect(button(c, "Use fctl's guidance")).toBeUndefined();
    expect(button(c, "Save")).toBeUndefined();
  });

  it("saves what an admin writes, and says so", async () => {
    updateSlack.mockImplementation(async (_w: string, _t: string, b: G.UpdateSlackRequest) => ({
      connections: [connection({ instructions: b.instructions })],
    }));
    const { container: c, draw } = render(connection());
    type(c, "Answer in one line.");
    expect(c.textContent).toContain("Acme's own: agents follow it instead of fctl's guidance.");
    expect(c.textContent).toContain("Sessions take it as they next start or resume.");
    await click(button(c, "Save"));
    expect(updateSlack).toHaveBeenCalledWith("wsp_1", "T1", { instructions: "Answer in one line." });
    expect(toast).toHaveBeenCalledWith(
      "Saved: agents write in Slack this way as their sessions start or resume",
    );
    expect(queryClient.getQueryData(keys.workspaceSlack("wsp_1"))).toBeTruthy();
    // Until the page hears of it, what was saved stays; then it is what's stored.
    expect(field(c).value).toBe("Answer in one line.");
    draw(connection({ instructions: "Answer in one line." }));
    expect(field(c).value).toBe("Answer in one line.");
    expect(button(c, "Save")).toBeUndefined();
  });

  it("keeps what was typed while it saved, unsaved", async () => {
    let answer: (s: G.WorkspaceSlack) => void = () => {};
    updateSlack.mockReturnValue(new Promise((done) => (answer = done)));
    const { container: c, draw } = render(connection());
    type(c, "Answer in one line.");
    await click(button(c, "Save"));
    type(c, "Answer in one line.\n- Use no emoji.");
    await act(async () => answer({ connections: [] } as unknown as G.WorkspaceSlack));
    draw(connection({ instructions: "Answer in one line." }));
    expect(field(c).value).toBe("Answer in one line.\n- Use no emoji.");
    expect(button(c, "Save")).toBeDefined();
  });

  it("takes another admin's text where its own was typed back to what was stored", () => {
    const { container: c, draw } = render(connection());
    type(c, `${DEFAULT_SLACK_INSTRUCTIONS}x`);
    type(c, DEFAULT_SLACK_INSTRUCTIONS);
    expect(button(c, "Save")).toBeUndefined();
    draw(connection({ instructions: "Answer in one line." }));
    expect(field(c).value).toBe("Answer in one line.");
    expect(button(c, "Save")).toBeUndefined();
  });

  it("types a space or a new line at the end", () => {
    const { container: c, draw } = render(connection({ instructions: "Answer in one line." }));
    type(c, "Answer in one line. ");
    expect(field(c).value).toBe("Answer in one line. ");
    type(c, "Answer in one line.\n");
    expect(field(c).value).toBe("Answer in one line.\n");
    // That changes nothing to save, and another admin's text replaces it.
    expect(button(c, "Save")).toBeUndefined();
    draw(connection({ instructions: "Use no emoji." }));
    expect(field(c).value).toBe("Use no emoji.");
  });

  it("goes back to fctl's guidance as none, and saves an empty text as nothing", async () => {
    updateSlack.mockResolvedValue({ connections: [] });
    const { container: c, draw } = render(connection({ instructions: "Answer in one line." }));
    expect(field(c).value).toBe("Answer in one line.");
    await click(button(c, "Use fctl's guidance"));
    expect(field(c).value).toBe(DEFAULT_SLACK_INSTRUCTIONS);
    await click(button(c, "Save"));
    expect(updateSlack).toHaveBeenLastCalledWith("wsp_1", "T1", { instructions: null });
    draw(connection({ instructions: null }));
    expect(button(c, "Use fctl's guidance")).toBeUndefined();
    type(c, "");
    expect(c.textContent).toContain("Empty: agents are told nothing about writing in Slack");
    await click(button(c, "Save"));
    expect(updateSlack).toHaveBeenLastCalledWith("wsp_1", "T1", { instructions: "" });
  });

  it("adds a rule with a click, and offers it no more", async () => {
    const { container: c } = render(connection());
    const [rule] = RULES;
    if (!rule) throw new Error("no rules");
    const add = c.querySelector(`button[aria-label="Add the rule: ${rule.line.slice(2)}"]`);
    await click(add);
    expect(field(c).value).toBe(`${DEFAULT_SLACK_INSTRUCTIONS}\n${rule.line}`);
    expect(c.querySelector(`button[aria-label="Add the rule: ${rule.line.slice(2)}"]`)).toBeNull();
    expect(button(c, "Save")).toBeDefined();
    await click(button(c, "Cancel"));
    expect(field(c).value).toBe(DEFAULT_SLACK_INSTRUCTIONS);
  });

  it("counts down near the most it holds, and keeps too long a text from saving", () => {
    const { container: c } = render(connection());
    type(c, "x".repeat(3_900));
    expect(c.textContent).toContain("100 characters left");
    type(c, "x".repeat(4_002));
    expect(c.textContent).toContain("2 characters too many");
    expect(button(c, "Save")?.disabled).toBe(true);
    expect(field(c).getAttribute("aria-invalid")).toBe("true");
  });

  it("shows the server's error under the text, and keeps what was typed", async () => {
    const { ApiFailure } = await import("@/lib/api");
    updateSlack.mockRejectedValue(
      new ApiFailure(400, {
        code: "validation",
        field: "instructions",
        message: "Remove control characters",
      }),
    );
    const { container: c } = render(connection());
    type(c, "Answer in one line.");
    await click(button(c, "Save"));
    expect(c.querySelector('[role="alert"]')?.textContent).toBe("Remove control characters");
    expect(field(c).value).toBe("Answer in one line.");
  });

  it("shows members what agents are told, without a field", () => {
    const { container: c, draw } = render(connection({ agent_replies: false }), "member");
    expect(c.querySelector("textarea")).toBeNull();
    expect(c.textContent).toContain(DEFAULT_SLACK_INSTRUCTIONS.split("\n")[0]);
    expect(c.textContent).toContain("the last message of each of their turns.");
    expect(c.textContent).toContain("until Acme's admins write their own");
    draw(connection({ instructions: "" }));
    expect(c.textContent).toContain("None: agents are told nothing about writing in Slack");
  });
});
