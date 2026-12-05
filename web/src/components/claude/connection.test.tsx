import { QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type * as G from "@/gen";
import { keys, queryClient } from "@/lib/queries";
import { ConnectionName, ConnectionWorkspaces } from "./connection";

const claudeRename = vi.fn((id: string, label: string | null) =>
  Promise.resolve({ claude: [{ ...seat, id, label: label ?? undefined }] } as G.Me),
);

vi.mock("@/lib/api", () => ({
  api: new Proxy({}, { get: (_, k) => (k === "claudeRename" ? claudeRename : () => new Promise(() => {})) }),
  ApiFailure: class extends Error {},
}));
vi.mock("@tanstack/react-router", () => ({
  Link: ({ children, className }: { children: ReactNode; className?: string }) => (
    <a href="/settings?tab=workspaces" className={className}>
      {children}
    </a>
  ),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: (() => void)[] = [];
afterEach(() => {
  for (const unmount of roots.splice(0)) unmount();
  queryClient.clear();
  claudeRename.mockClear();
});

const seat: G.ClaudeCredentialInfo = {
  id: "crd_seat",
  kind: "oauth",
  account_email: "ada@romanesco.example",
  remote_control: true,
  status: "active",
  is_default: false,
  created_at: 0,
};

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

function type(input: HTMLInputElement | null, value: string) {
  if (!input) throw new Error("no input");
  const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  act(() => {
    set?.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

const flush = () => act(() => new Promise((r) => setTimeout(r, 0)));

describe("naming a Claude connection", () => {
  it("goes by its account until it's named, and invites a name where several need telling apart", () => {
    const view = render(<ConnectionName credential={seat} invite />);
    const button = view.querySelector("button");
    expect(button?.textContent).toBe("ada@romanesco.example: name it");
    expect(view.querySelector("svg")?.getAttribute("class")).toContain("opacity-100");
  });

  it("renames in place on Enter, and the page takes the new name", async () => {
    queryClient.setQueryData(keys.me, { claude: [seat] });
    const view = render(<ConnectionName credential={seat} />);
    act(() => view.querySelector("button")?.click());
    const input = view.querySelector<HTMLInputElement>("input");
    expect(input?.placeholder).toBe("ada@romanesco.example");
    expect(view.textContent).toContain("Only you see it.");
    type(input, "  Romanesco   seat ");
    act(() => input?.form?.requestSubmit());
    await flush();
    expect(claudeRename).toHaveBeenCalledWith("crd_seat", "Romanesco seat");
    expect(queryClient.getQueryData<G.Me>(keys.me)?.claude[0]?.label).toBe("Romanesco seat");
    expect(view.querySelector("input")).toBeNull();
  });

  it("takes the name away when emptied, and changes nothing on Escape", async () => {
    const named = { ...seat, label: "Romanesco seat" };
    const view = render(<ConnectionName credential={named} />);
    act(() => view.querySelector("button")?.click());
    const input = view.querySelector<HTMLInputElement>("input");
    type(input, "Something else");
    act(() => {
      input?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(claudeRename).not.toHaveBeenCalled();
    expect(view.querySelector("button")?.textContent).toBe("Romanesco seat: rename it");
    act(() => view.querySelector("button")?.click());
    type(view.querySelector("input"), "");
    act(() => view.querySelector("form")?.requestSubmit());
    await flush();
    expect(claudeRename).toHaveBeenCalledWith("crd_seat", null);
  });
  it("leaves the name of a token its admins set to them", () => {
    const view = render(
      <ConnectionName credential={{ ...seat, provisioned: true, label: "Acme seat" }} invite />,
    );
    expect(view.querySelector("button")).toBeNull();
    expect(view.textContent).toBe("Acme seat");
  });
});

describe("the workspaces a Claude connection runs", () => {
  const ws = (id: string, name: string, claude?: string) =>
    ({ id, name, slug: id, color: "blue", claude }) as G.Workspace;
  const own = { ...seat, id: "crd_own", kind: "setup_token", is_default: true } as G.ClaudeCredentialInfo;
  const old = { ...seat, id: "crd_old", status: "invalid" } as G.ClaudeCredentialInfo;
  const me = { claude: [seat, own, old] } as G.Me;
  const all = [ws("wsp_r", "Romanesco", "crd_seat"), ws("wsp_p", "Personal"), ws("wsp_s", "Shop", "crd_old")];

  it("names the workspaces whose sessions run on it", () => {
    expect(render(<ConnectionWorkspaces credential={seat} me={me} workspaces={all} />).textContent).toBe(
      // Each after its avatar's initial.
      "Runs your sessions inRRomanescoChoose per workspace",
    );
    expect(render(<ConnectionWorkspaces credential={own} me={me} workspaces={all} />).textContent).toBe(
      "Runs your sessions inPPersonalSShopChoose per workspace",
    );
  });

  it("says where one that ended was chosen, and shows nothing where none runs on it", () => {
    expect(render(<ConnectionWorkspaces credential={old} me={me} workspaces={all} />).textContent).toBe(
      "Chosen inSShop· their sessions run on your default until you reconnect itChoose per workspace",
    );
    const spare = { ...seat, id: "crd_spare" };
    expect(render(<ConnectionWorkspaces credential={spare} me={me} workspaces={all} />).textContent).toBe("");
  });
});
