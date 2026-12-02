import { QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type * as G from "@/gen";
import { keys, queryClient } from "@/lib/queries";
import { MicrovmsSection } from "./microvms";

// No request is answered but saving settings, which is noted: the section shows what the cache holds.
const saves = vi.hoisted(() => [] as { id: string; settings: G.MicrovmSettings }[]);
vi.mock("@/lib/api", () => {
  const pending = () => new Promise(() => {});
  return {
    api: new Proxy(
      {},
      {
        get: (_, k) =>
          k === "putRunnerMicrovms"
            ? (id: string, settings: G.MicrovmSettings) => {
                saves.push({ id, settings });
                // As the server answers: empty lists and what is off left out.
                const kept = JSON.parse(
                  JSON.stringify(settings, (_, v) =>
                    (Array.isArray(v) && !v.length) || v === false ? undefined : v,
                  ),
                );
                return Promise.resolve({ runner: id, settings: kept, manage: true, sessions: [] });
              }
            : pending,
      },
    ),
    workspaces: new Proxy({}, { get: () => pending }),
    ApiFailure: class extends Error {},
  };
});

vi.mock("@tanstack/react-router", () => ({
  Link: ({ children }: { children: ReactNode }) => <a href="/">{children}</a>,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: (() => void)[] = [];
afterEach(() => {
  for (const unmount of roots.splice(0)) unmount();
  document.body.innerHTML = "";
  queryClient.clear();
  saves.splice(0);
});

const acme = {
  id: "wsp_acme",
  slug: "acme",
  name: "Acme",
  role: "admin",
  primary: { id: "usr_ada", name: "Ada" },
} as G.Workspace;
const now = Date.now();
const IMAGE = "arn:aws:lambda:us-east-1:123456789012:microvm-image:fctl-sandbox";

const report = (r: Partial<G.MicrovmReport> = {}): G.MicrovmReport => ({
  region: "us-east-1",
  account: "123456789012",
  configured: true,
  image: {
    arn: IMAGE,
    status: "ready",
    version: "3.0",
    fctl_version: "0.40.0",
    size: { memory_mb: 2048, vcpu_milli: 1000, disk_gb: 32 },
    arch: "arm64",
  },
  running: 3,
  suspended: 1,
  warm: 2,
  changing: 0,
  max: 20,
  ...r,
});

const runner = (r: Partial<G.Runner> = {}): G.Runner =>
  ({
    id: "run_lambda",
    name: "microvms",
    status: "online",
    driver: "lambda",
    drivers: [],
    labels: [],
    workspace: { id: acme.id, slug: acme.slug, name: acme.name },
    microvms: report(),
    microvms_configured: true,
    ...r,
  }) as G.Runner;

const settings = (s: Partial<G.MicrovmSettings> = {}): G.MicrovmSettings => ({
  image: { kind: "own", arn: IMAGE },
  memory_mb: 2048,
  egress_connectors: [],
  suspend_after_secs: 90,
  terminate_after_minutes: 60,
  warm: 2,
  max_microvms: 20,
  first: false,
  ...s,
});

const vm = (id: string, state: G.MicrovmState, session?: string): G.MicrovmVm => ({
  id,
  state,
  session,
  since: now - 5 * 60_000,
  started_at: now - 60 * 60_000,
  ends_at: now + 7 * 3_600_000,
  terminates_at: state === "suspended" && session ? now + 55 * 60_000 : undefined,
});

function show(node: ReactNode, microvms?: G.RunnerMicrovms) {
  if (microvms) queryClient.setQueryData(keys.runnerMicrovms(microvms.runner), microvms);
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  act(() => root.render(<QueryClientProvider client={queryClient}>{node}</QueryClientProvider>));
  roots.push(() => act(() => root.unmount()));
  return container;
}

const noop = () => {};

const button = (label: string) => {
  const b = [...document.querySelectorAll("button")].find((x) => x.textContent?.trim() === label);
  if (!b) throw new Error(`no button ${label}`);
  return b;
};

/** Types into a controlled input, as a person does. */
function type(input: HTMLInputElement | null | undefined, value: string) {
  if (!input) throw new Error("no input");
  const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  act(() => {
    set?.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

const input = (label: string) => {
  const l = [...document.querySelectorAll("label")].find((x) => x.textContent?.startsWith(label));
  const id = l?.getAttribute("for");
  return id ? document.querySelector<HTMLInputElement>(`[id="${id}"]`) : null;
};

describe("the Runners tab's microVMs", () => {
  it("say what they do for sessions, and how to set up a runner of them while there is none", () => {
    const text = show(<MicrovmsSection w={acme} admin runners={[]} onTakeOut={noop} />).textContent ?? "";
    expect(text).toContain("Sessions in AWS Lambda microVMs");
    expect(text).toContain(
      "A session's microVM suspends once it has waited 90 seconds with nothing running, and costs no compute while it waits for CI or for you",
    );
    expect(text).toContain("After 1 hour suspended it goes");
    expect(text).toContain("fctl host install --driver lambda --workspace acme");
    expect(text).toContain("lambda:SuspendMicrovm");
    // The drawing of a session's microVM over its life.
    expect(text).toContain("90 seconds with nothing running");
    expect(text).toContain("1 hour suspended");
  });

  it("say a session starts again from its task and branch where the workspace keeps no snapshots", () => {
    const text = show(
      <MicrovmsSection w={{ ...acme, snapshots: false }} admin runners={[]} onTakeOut={noop} />,
    ).textContent;
    expect(text).toContain(
      "the next message starts the session again in a new microVM, from its task and branch: Acme keeps no snapshots.",
    );
    expect(text).toContain("a message starts the session again in a new one");
  });

  it("show each runner of them, with what its microVMs do and the room left", () => {
    const view = show(<MicrovmsSection w={acme} admin runners={[runner()]} onTakeOut={noop} />);
    const card = view.querySelector("li");
    expect(card?.textContent).toContain("microvmsonline");
    // Each fact whole, a dot between each, which wrap between them on a phone.
    const facts = (n: number) =>
      [...(card?.querySelectorAll(".flex-wrap.gap-y-1")[n]?.children ?? [])].map((f) => f.textContent);
    expect(facts(0)).toEqual(["3 running", "1 suspended", "2 warm", "14 free of 20"]);
    expect(facts(1)).toEqual(["AWS Lambda in us-east-1", "fctl-sandbox", "2 GiB, 1 vCPU"]);
    // A pip for each microVM it may have.
    const pips = view.querySelector('[role="img"]');
    expect(pips?.getAttribute("aria-label")).toBe("3 running · 1 suspended · 2 warm, 14 free of 20");
    expect(pips?.children).toHaveLength(20);
    // Nothing to set up: no steps.
    expect(view.textContent).not.toContain("To run sessions in microVMs");
  });

  it("say, in the section, when its sessions' microVMs suspend and go", () => {
    const r = runner();
    const text = show(<MicrovmsSection w={acme} admin runners={[r]} onTakeOut={noop} />, {
      runner: r.id,
      settings: settings({ suspend_after_secs: 120, terminate_after_minutes: 30 }),
      manage: true,
      sessions: [],
    }).textContent;
    expect(text).toContain("once it has waited 2 minutes with nothing running");
    expect(text).toContain("After 30 minutes suspended it goes");
  });

  it("ask those who manage a runner without settings to set it up, in amber", () => {
    const view = show(
      <MicrovmsSection
        w={acme}
        admin
        runners={[runner({ microvms_configured: false, microvms: report({ configured: false }) })]}
        onTakeOut={noop}
      />,
    );
    expect(view.querySelector(".text-amber")?.textContent).toBe(
      "Its microVMs have no settings yet: until they do, it runs no sessions.",
    );
    expect(button("Set up")).toBeTruthy();
    // Members open it, to see.
    const member = show(
      <MicrovmsSection
        w={{ ...acme, role: "member" }}
        admin={false}
        runners={[runner({ id: "run_other", microvms_configured: false })]}
        onTakeOut={noop}
      />,
    );
    expect([...member.querySelectorAll("button")].map((b) => b.textContent)).toContain("Open");
  });

  it("say what stops its sessions, as its host says it", () => {
    const text = show(
      <MicrovmsSection
        w={acme}
        admin
        runners={[
          runner({
            microvms: report({
              problem: {
                kind: "access",
                message: "Its host may not run microVMs: lambda:RunMicrovm is denied.",
                since: now,
              },
            }),
          }),
        ]}
        onTakeOut={noop}
      />,
    ).textContent;
    expect(text).toContain("Its host may not run microVMs: lambda:RunMicrovm is denied.");
  });

  it("let admins take out one added from elsewhere, and remove a member's that enrolled here", () => {
    const asked: string[] = [];
    const onTakeOut = (r: G.Runner) => asked.push(r.id);
    const added = runner({ id: "run_added", workspace: undefined, yours: false });
    show(<MicrovmsSection w={acme} admin runners={[added]} onTakeOut={onTakeOut} />);
    act(() => button("Take out").click());
    const grace = { id: "usr_grace", name: "Grace" } as G.UserRef;
    const graces = runner({ id: "run_grace", created_by: grace, yours: false });
    show(<MicrovmsSection w={acme} admin runners={[graces]} onTakeOut={onTakeOut} />);
    act(() => button("Remove").click());
    expect(asked).toEqual(["run_added", "run_grace"]);
    // Members do neither with others' runners.
    const member = { ...acme, role: "member" } as G.Workspace;
    const view = show(<MicrovmsSection w={member} admin={false} runners={[added]} onTakeOut={onTakeOut} />);
    const labels = [...view.querySelectorAll("button")].map((b) => b.textContent?.trim());
    expect(labels).not.toContain("Take out");
  });
});

describe("a runner's microVMs sheet", () => {
  const sessions: G.MicrovmSessionRef[] = [
    {
      id: "ses_1",
      number: 4,
      title: "Retry failed uploads",
      project_slug: "playground",
      project_name: "Playground",
      status: "idle",
    },
    {
      id: "ses_2",
      number: 7,
      title: "Fix the login redirect",
      project_slug: "web",
      project_name: "Web",
      status: "running",
    },
  ];
  const microvms = (m: Partial<G.RunnerMicrovms> = {}): G.RunnerMicrovms => ({
    runner: "run_lambda",
    settings: settings(),
    updated_at: now - 3_600_000,
    updated_by: { id: "usr_ada", name: "Ada" },
    report: report({
      vms: [
        vm("mvm-warm-0000001", "suspended"),
        vm("mvm-suspended-01", "suspended", "ses_1"),
        vm("mvm-running-0001", "running", "ses_2"),
      ],
    }),
    sessions,
    manage: true,
    ...m,
  });

  const open = (m: G.RunnerMicrovms, admin = true) => {
    show(<MicrovmsSection w={acme} admin={admin} runners={[runner()]} onTakeOut={noop} />, m);
    act(() => button("Open").click());
    // The sheet, not the runner's menu's dialogs.
    return [...document.querySelectorAll("dialog")].find((d) => d.textContent?.includes("'s microVMs"));
  };

  it("lists its microVMs, sessions at work first and warm ones last", () => {
    const sheet = open(microvms());
    expect(sheet?.textContent).toContain("microvms's microVMs");
    expect(sheet?.textContent).toContain("AWS Lambda in us-east-1 · account 123456789012");
    const rows = [...(sheet?.querySelectorAll("ul > li") ?? [])].map((li) => li.textContent);
    expect(rows).toHaveLength(3);
    expect(rows[0]).toContain("web#7 Fix the login redirect");
    expect(rows[0]).toContain("Running for 5m");
    expect(rows[1]).toContain("playground#4 Retry failed uploads");
    expect(rows[1]).toContain("Suspended for 5m · goes in 55 min");
    expect(rows[2]).toContain("Waiting for a session");
    expect(rows[2]).toContain("Warm for 5m");
  });

  it("saves the settings its host runs new microVMs with, once they are right", async () => {
    const sheet = open(microvms());
    expect(sheet?.textContent).toContain("Saved 1 hour ago by Ada.");
    // Nothing changed: nothing to save.
    expect(button("Save").disabled).toBe(true);
    type(input("Warm"), "30");
    expect(button("Save").disabled).toBe(false);
    await act(async () => button("Save").click());
    // Past what the limits allow, it says so under the field, and saves nothing.
    expect(saves).toEqual([]);
    expect(sheet?.textContent).toContain("Keep 0 to 20 warm");
    type(input("Warm"), "4");
    expect(sheet?.textContent).toContain("4 microVMs wait warm for new sessions, of 20 at most.");
    await act(async () => button("Save").click());
    expect(saves).toEqual([{ id: "run_lambda", settings: settings({ warm: 4 }) }]);
  });

  it("says under its version what's wrong with one Lambda wouldn't take", async () => {
    const sheet = open(microvms());
    type(input("Version"), "1 0");
    await act(async () => button("Save").click());
    expect(saves).toEqual([]);
    expect(sheet?.textContent).toContain("No spaces, and 64 characters at most");
  });

  it("asks for a bucket and a build role for an image fctl builds", async () => {
    const sheet = open(microvms({ settings: undefined, updated_at: undefined, updated_by: undefined }));
    expect(sheet?.textContent).toContain("Its host runs no session until it has these.");
    // With no settings yet, fctl's image comes first.
    const radios = [...(sheet?.querySelectorAll<HTMLInputElement>('input[type="radio"]') ?? [])];
    expect(radios.map((r) => r.checked)).toEqual([true, false]);
    await act(async () => button("Save").click());
    expect(saves).toEqual([]);
    expect(sheet?.textContent).toContain("Where its host puts what Lambda builds it from");
    type(input("Where its host puts"), "s3://acme-fctl/microvms");
    type(input("The role Lambda builds it as"), "arn:aws:iam::123456789012:role/fctl-microvm-build");
    await act(async () => button("Save").click());
    expect(saves[0]?.settings.image).toEqual({
      kind: "managed",
      artifacts: "s3://acme-fctl/microvms",
      build_role_arn: "arn:aws:iam::123456789012:role/fctl-microvm-build",
    });
  });

  it("shows the policy its host needs, for its account, bucket and roles, at once when AWS refuses it", () => {
    const managed = settings({
      image: {
        kind: "managed",
        artifacts: "s3://acme-fctl/microvms",
        build_role_arn: "arn:aws:iam::123456789012:role/fctl-microvm-build",
      },
    });
    // The policy's box: the one code that is JSON.
    const box = (d?: HTMLElement) =>
      [...(d?.querySelectorAll("code") ?? [])].find((c) => c.textContent?.trim().startsWith("{"));
    let sheet = open(microvms({ settings: managed }));
    expect(sheet?.textContent).toContain("Its host's AWS policy");
    expect(box(sheet)).toBeUndefined();
    act(() => button("Show it").click());
    const policy = JSON.parse(box(sheet)?.textContent ?? "{}");
    const of = (sid: string) => policy.Statement.find((x: { Sid: string }) => x.Sid === sid)?.Resource;
    expect(of("Images")).toBe("arn:aws:lambda:us-east-1:123456789012:microvm-image:*");
    expect(of("Roles")).toEqual(["arn:aws:iam::123456789012:role/fctl-microvm-build"]);
    expect(of("Artifacts")).toBe("arn:aws:s3:::acme-fctl/microvms/*");
    for (const unmount of roots.splice(0)) unmount();
    document.body.innerHTML = "";

    const problem = { kind: "access", message: "AWS refused running a microVM", since: now };
    sheet = open(microvms({ settings: managed, report: report({ problem }) }));
    expect(box(sheet)).toBeDefined();
    expect(sheet?.querySelector(".text-amber")?.textContent).toContain("AWS refuses its host something");
  });

  it("takes egress connectors a line each, as typed", async () => {
    const sheet = open(microvms());
    act(() => button("Network, role, encryption and logs").click());
    const area = sheet?.querySelector("textarea");
    if (!area) throw new Error("no textarea");
    const typeArea = (value: string) => {
      const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
      act(() => {
        set?.call(area, value);
        area.dispatchEvent(new Event("input", { bubbles: true }));
      });
    };
    const first = "arn:aws:lambda:us-east-1:123456789012:network-connector:nc-1";
    const second = "arn:aws:lambda:us-east-1:123456789012:network-connector:nc-2";
    // The line break after the first stays, for the second to follow it.
    typeArea(`${first}\n`);
    expect(area.value).toBe(`${first}\n`);
    typeArea(`${first}\n${second}`);
    await act(async () => button("Save").click());
    expect(saves.at(-1)?.settings.egress_connectors).toEqual([first, second]);
  });

  it("has nothing left to save once saved, its connectors cleared", async () => {
    const first = "arn:aws:lambda:us-east-1:123456789012:network-connector:nc-1";
    const sheet = open(microvms({ settings: settings({ egress_connectors: [first] }) }));
    const area = sheet?.querySelector("textarea");
    if (!area) throw new Error("no textarea");
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
    act(() => {
      set?.call(area, "");
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(button("Save").disabled).toBe(false);
    await act(async () => button("Save").click());
    expect(saves.at(-1)?.settings.egress_connectors).toBeUndefined();
    await act(() => new Promise((r) => setTimeout(r, 10)));
    expect(button("Save").disabled).toBe(true);
  });

  it("shows members the settings in words, with no form", () => {
    const sheet = open(microvms({ manage: false }), false);
    expect(sheet?.querySelector("form")).toBeNull();
    expect(sheet?.textContent).toContain(
      "It suspends once the session has waited 90 seconds with nothing running, and goes 1 hour later",
    );
  });
});
