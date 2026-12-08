import { describe, expect, it } from "vitest";
import type * as G from "@/gen";
import {
  counts,
  countWords,
  defaultSettings,
  hostPolicy,
  imageWords,
  lifeUsed,
  peakWords,
  settingsKey,
  settingsProblem,
  settingsWords,
  sizeOf,
  sizeWords,
  span,
  vmWords,
  withValue,
} from "./microvms";

const OWN = "arn:aws:lambda:us-east-1:123456789012:microvm-image:agents";
const own = (): G.MicrovmSettings => defaultSettings({ kind: "own", arn: OWN });

describe("sizes", () => {
  it("say their baseline and what they burst to", () => {
    const two = sizeOf(2048);
    expect(two && sizeWords(two)).toBe("2 GiB, 1 vCPU");
    expect(two && peakWords(two)).toBe("8 GiB, 4 vCPUs");
    const half = sizeOf(512);
    expect(half && sizeWords(half)).toBe("512 MiB, 0.25 vCPU");
    expect(half && peakWords(half)).toBe("2 GiB, 1 vCPU");
    expect(sizeOf(3000)).toBeUndefined();
  });
});

describe("spans", () => {
  it("read as fctl_domain::microvm::span says them", () => {
    expect(span(90)).toBe("90 seconds");
    expect(span(60)).toBe("1 minute");
    expect(span(3600)).toBe("1 hour");
    expect(span(5400)).toBe("1h 30m");
    expect(withValue([60, 90], 75)).toEqual([60, 75, 90]);
    expect(withValue([60, 90], 90)).toEqual([60, 90]);
  });
});

describe("settings", () => {
  it("the defaults suspend after 90 seconds and let go an hour later", () => {
    const s = own();
    expect(s.suspend_after_secs).toBe(90);
    expect(s.terminate_after_minutes).toBe(60);
    expect(settingsProblem(s)).toBeUndefined();
    expect(settingsWords(s)).toBe(
      "Each session runs in a microVM of 2 GiB, 1 vCPU, which bursts to 8 GiB, 4 vCPUs as it needs. It suspends once the session has waited 90 seconds with nothing running, and goes 1 hour later: a message before then resumes it as it was, one after carries the session on in a new one. 2 microVMs wait warm for new sessions, of 20 at most.",
    );
  });

  it("compare by what they say, whatever their keys' order or what is left unset", () => {
    const saved = { ...own(), execution_role_arn: "arn:aws:iam::123456789012:role/fctl-microvm-agent" };
    // As a form builds it: the role last, connectors emptied, first turned off.
    const { execution_role_arn, ...rest } = saved;
    const draft = { ...rest, egress_connectors: [], first: false, execution_role_arn };
    expect(settingsKey(draft)).toBe(settingsKey(saved));
    expect(settingsKey({ ...saved, warm: 3 })).not.toBe(settingsKey(saved));
  });

  it("say what's wrong, the field first", () => {
    expect(settingsProblem({ ...own(), image: { kind: "own", arn: "nope" } })?.field).toBe("image.arn");
    expect(settingsProblem({ ...own(), image: { kind: "own", arn: OWN, version: "1.0" } })).toBeUndefined();
    for (const version of ["1 0", "1".repeat(65)])
      expect(settingsProblem({ ...own(), image: { kind: "own", arn: OWN, version } })?.field).toBe(
        "image.version",
      );
    expect(
      settingsProblem({
        ...own(),
        image: { kind: "managed", artifacts: "s3://acme-fctl/microvms", build_role_arn: "role" },
      })?.field,
    ).toBe("image.build_role_arn");
    expect(settingsProblem({ ...own(), suspend_after_secs: 30 })?.field).toBe("suspend_after_secs");
    expect(settingsProblem({ ...own(), warm: 5, max_microvms: 3 })?.field).toBe("warm");
    const elsewhere = settingsProblem({
      ...own(),
      egress_connectors: ["arn:aws:lambda:eu-west-1:123456789012:network-connector:nc-1"],
    });
    expect(elsewhere?.message).toBe(
      "This is in eu-west-1, and the image in us-east-1: they must be in one region",
    );
  });
});

describe("microVMs", () => {
  const now = 10 * 3_600_000;
  const vm = (state: G.MicrovmState, session?: string, more: Partial<G.MicrovmVm> = {}): G.MicrovmVm => ({
    id: "mvm-1",
    state,
    session,
    since: now - 5 * 60_000,
    started_at: now - 2 * 3_600_000,
    ends_at: now + 6 * 3_600_000,
    ...more,
  });

  it("say what each does and what comes next", () => {
    expect(vmWords(vm("running", "ses_1"), now)).toEqual({ state: "Running", text: "Running for 5m" });
    expect(vmWords(vm("running", "ses_1", { since: now - 10_000 }), now).text).toBe("Running, just started");
    expect(vmWords(vm("suspended"), now)).toEqual({ state: "Warm", text: "Warm for 5m" });
    expect(vmWords(vm("suspended", "ses_1", { terminates_at: now + 55 * 60_000 }), now)).toEqual({
      state: "Suspended",
      text: "Suspended for 5m · goes in 55 min",
    });
    expect(vmWords(vm("resuming", "ses_1"), now).text).toBe("Resuming");
    expect(lifeUsed(vm("running"), now)).toBe(0.25);
  });

  it("count what they do, and the room left", () => {
    const report: G.MicrovmReport = {
      configured: true,
      running: 3,
      suspended: 4,
      warm: 2,
      changing: 1,
      max: 20,
    };
    expect(counts(report)).toMatchObject({ used: 10, free: 10 });
    expect(countWords(report)).toBe("3 running · 4 suspended · 2 warm · 1 changing");
    expect(countWords(undefined)).toBe("No microVMs");
  });

  it("say how the image is", () => {
    const ready = imageWords({
      arn: "arn:aws:lambda:us-east-1:123456789012:microvm-image:fctl-sandbox",
      status: "ready",
      version: "3.0",
      fctl_version: "0.40.0",
    });
    expect(ready).toEqual({ name: "fctl-sandbox · 3.0 · fctl 0.40.0", state: "Ready", tone: "ok" });
    const building = imageWords({ arn: OWN, status: "building", version: "2.0", building: "0.41.0" });
    expect(building.state).toBe(
      "Lambda builds it for fctl 0.41.0: sessions run on the version before meanwhile",
    );
    expect(building.tone).toBe("busy");
  });
});

describe("the host's policy", () => {
  it("lets it run and suspend microVMs, and build the image fctl keeps", () => {
    const p = JSON.parse(
      hostPolicy({ region: "us-east-1", account: "123456789012", artifacts: "s3://acme-fctl/microvms/" }),
    );
    const actions = p.Statement.flatMap((s: { Action: string | string[] }) => [s.Action].flat());
    expect(actions).toContain("lambda:SuspendMicrovm");
    expect(actions).toContain("lambda:CreateMicrovmImage");
    expect(actions).toContain("lambda:PassNetworkConnector");
    expect(p.Statement.at(-1).Resource).toBe("arn:aws:s3:::acme-fctl/microvms/*");
    // Lambda authorizes these two on no resource.
    const on = (action: string) =>
      p.Statement.find((s: { Action: string | string[] }) => [s.Action].flat().includes(action)).Resource;
    expect(on("lambda:CreateMicrovmImage")).toBe("*");
    expect(on("lambda:PassNetworkConnector")).toBe("*");
    expect(on("lambda:UpdateMicrovmImage")).toBe("arn:aws:lambda:us-east-1:123456789012:microvm-image:*");
    const plain = JSON.parse(hostPolicy({}));
    expect(plain.Statement.map((s: { Sid: string }) => s.Sid)).toEqual(["MicroVMs", "Images", "Connectors"]);
  });
});
