import { describe, expect, it } from "vitest";
import type * as G from "@/gen";
import { answered, fixOf, isSignInCommand, refusalOf, signInCommandOf } from "./claude-refused";
import type { AssistantMessage } from "./claude-types";

/** An assistant message as Claude Code 2.1.334 writes it (the fields that matter here). */
const said = (
  text: string,
  more: Partial<AssistantMessage> = {},
  model = "<synthetic>",
): AssistantMessage => ({
  type: "assistant",
  message: { id: "m1", model, content: [{ type: "text", text }] },
  parent_tool_use_id: null,
  ...more,
});

describe("refusalOf", () => {
  it("reads Claude refusing the token, as Claude Code says it", () => {
    const m = said("Failed to authenticate. API Error: 401 OAuth access token is invalid.", {
      error: "authentication_failed",
      is_api_error_message: true,
    });
    expect(refusalOf(m)).toEqual({
      why: "refused",
      text: "Failed to authenticate. API Error: 401 OAuth access token is invalid.",
    });
  });

  it("reads Claude Code without a sign-in it can use", () => {
    const m = said("Not logged in · Please run /login", {
      error: "authentication_failed",
      api_error: "no_credential",
      is_api_error_message: true,
    });
    expect(refusalOf(m)?.why).toBe("signed_out");
    // From versions that didn't say what it was.
    expect(
      refusalOf(said("Not logged in · Please run /login", { error: "authentication_failed" }))?.why,
    ).toBe("signed_out");
  });

  it("reads versions that didn't say so in error by what Claude Code wrote itself", () => {
    expect(refusalOf(said("Invalid API key · Please run /login"))?.why).toBe("refused");
    expect(refusalOf(said("OAuth token has expired. Please obtain a new token."))?.why).toBe("refused");
    expect(refusalOf(said("Not logged in · Please run /login", { isApiErrorMessage: true }))?.why).toBe(
      "signed_out",
    );
  });

  it("leaves what Claude writes, and Claude Code's other errors, alone", () => {
    // The agent writing about a login page isn't a refusal.
    expect(
      refusalOf(said("Not logged in users see the landing page.", {}, "claude-opus-5-5")),
    ).toBeUndefined();
    expect(
      refusalOf(said("Failed to authenticate the webhook: the signature differs.", {}, "claude-opus-5-5")),
    ).toBeUndefined();
    expect(refusalOf(said("Claude usage limit reached.", { error: "rate_limit" }))).toBeUndefined();
    expect(refusalOf(said("API Error: 529 Overloaded", { error: "overloaded" }))).toBeUndefined();
  });
});

describe("signInCommandOf", () => {
  it("reads Claude Code answering /login or /logout that it can't", () => {
    const login = said("/login isn't available in this environment.", {
      local_command_outcome: { kind: "unavailable_headless" },
    });
    expect(signInCommandOf(login)).toEqual({
      command: "/login",
      text: "/login isn't available in this environment.",
    });
    expect(signInCommandOf(said("/logout isn't available in this environment."))?.command).toBe("/logout");
  });

  it("leaves other commands and Claude's words alone", () => {
    expect(signInCommandOf(said("/cost isn't available in this environment."))).toBeUndefined();
    expect(
      signInCommandOf(said("/login isn't available in this environment.", {}, "claude-opus-5-5")),
    ).toBeUndefined();
  });

  it("knows a sign-in command as someone types it", () => {
    expect(isSignInCommand("/login")).toBe(true);
    expect(isSignInCommand("  /logout ")).toBe(true);
    expect(isSignInCommand("/login please")).toBe(true);
    expect(isSignInCommand("/loginx")).toBe(false);
    expect(isSignInCommand("try /login")).toBe(false);
  });
});

describe("answered", () => {
  it("counts Claude's answers, not what Claude Code made of an error or a command", () => {
    expect(answered(said("Here's the fix.", {}, "claude-opus-5-5"))).toBe(true);
    expect(answered(said("Not logged in · Please run /login", { error: "authentication_failed" }))).toBe(
      false,
    );
    expect(answered(said("/login isn't available in this environment."))).toBe(false);
    expect(answered(said("Claude usage limit reached.", { error: "rate_limit" }, "claude-opus-5-5"))).toBe(
      false,
    );
  });
});

describe("fixOf", () => {
  const ada: G.UserRef = { id: "usr_ada", name: "Ada" };
  const bo: G.UserRef = { id: "usr_bo", name: "Bo" };
  const cred = (c: Partial<G.ClaudeCredentialInfo> & { id: string }): G.ClaudeCredentialInfo => ({
    kind: "setup_token",
    remote_control: false,
    status: "active",
    is_default: false,
    created_at: 0,
    ...c,
  });
  const me = (user: G.UserRef, claude: G.ClaudeCredentialInfo[]) =>
    ({ user: { ...user }, claude }) as unknown as Pick<G.Me, "user" | "claude">;
  const session = (more: Partial<G.Session> = {}) =>
    ({ id: "ses_1", status: "idle", created_by: ada, ...more }) as G.Session;
  const AT = 1_000;

  it("asks you to connect Claude again while only the refused connection is yours", () => {
    const old = cred({ id: "crd_old", kind: "oauth" });
    expect(fixOf(session(), "owner", me(ada, [old]), { mine: "crd_old" }, AT)).toEqual({
      kind: "login",
      canAct: true,
    });
    // Marked ended, it isn't one to go on on either.
    expect(
      fixOf(session(), "owner", me(ada, [{ ...old, status: "invalid" }]), { mine: "crd_old" }, AT),
    ).toEqual({
      kind: "login",
      canAct: true,
    });
  });

  it("says what kind of connection Claude refused", () => {
    const kind = (c: G.ClaudeCredentialInfo) =>
      fixOf(session(), "owner", me(ada, [c]), { mine: c.id }, AT).kind;
    expect(kind(cred({ id: "crd_1" }))).toBe("token");
    expect(kind(cred({ id: "crd_1", kind: "oauth" }))).toBe("login");
    expect(kind(cred({ id: "crd_1", on_runners: true }))).toBe("runners");
    // Which one it runs on is unknown.
    expect(fixOf(session(), "owner", me(ada, [cred({ id: "crd_1" })]), {}, AT).kind).toBe("connection");
  });

  it("goes on on the connection you connected since", () => {
    const old = cred({ id: "crd_old", status: "invalid" });
    const fresh = cred({ id: "crd_new", kind: "oauth", is_default: true, created_at: AT + 5 });
    expect(fixOf(session(), "owner", me(ada, [old, fresh]), { mine: "crd_old" }, AT)).toEqual({
      kind: "token",
      canAct: true,
      next: fresh,
      carryOn: "continue",
    });
    // Still marked working, it is the one the session runs on, and the new one is the default.
    expect(
      fixOf(session(), "owner", me(ada, [{ ...old, status: "active" }, fresh]), { mine: "crd_old" }, AT)
        .carryOn,
    ).toBe("continue");
    // Which one it runs on is unknown: one connected after the refusal is another.
    expect(fixOf(session(), "owner", me(ada, [fresh]), {}, AT).next).toBe(fresh);
    expect(
      fixOf(session(), "owner", me(ada, [{ ...fresh, created_at: AT - 5 }]), {}, AT).next,
    ).toBeUndefined();
  });

  it("goes on from a connection that was removed", () => {
    // The session's own request names none of yours: the one it ran on is gone.
    const fresh = cred({ id: "crd_new", is_default: true, created_at: AT + 5 });
    expect(fixOf(session(), "owner", me(ada, [fresh]), { mine: null }, AT)).toEqual({
      kind: "connection",
      canAct: true,
      next: fresh,
      carryOn: "continue",
    });
  });

  it("resumes a failed session, for its owner", () => {
    const fresh = cred({ id: "crd_new", created_at: AT + 5 });
    const failed = session({ status: "failed" });
    expect(fixOf(failed, "owner", me(ada, [fresh]), { mine: "crd_old" }, AT).carryOn).toBe("resume");
    expect(fixOf(failed, "editor", me(ada, [fresh]), { mine: "crd_old" }, AT).carryOn).toBeUndefined();
    // At work, it goes on nowhere else for now.
    expect(
      fixOf(session({ status: "running" }), "owner", me(ada, [fresh]), { mine: "crd_old" }, AT).carryOn,
    ).toBeUndefined();
  });

  it("names the person whose connection it is, and offers yours", () => {
    const mine = cred({ id: "crd_bo" });
    expect(fixOf(session(), "editor", me(bo, [mine]), {}, AT)).toEqual({
      whose: "Ada",
      kind: "connection",
      canAct: true,
      next: mine,
      carryOn: "continue",
    });
    // Without a connection of yours: connect one first.
    expect(fixOf(session(), "editor", me(bo, []), {}, AT)).toEqual({
      whose: "Ada",
      kind: "connection",
      canAct: true,
    });
    // Following it, there's nothing to do but read.
    expect(fixOf(session(), "viewer", me(bo, [mine]), {}, AT)).toMatchObject({ canAct: false });
    expect(fixOf(session(), "viewer", me(bo, [mine]), {}, AT).carryOn).toBeUndefined();
  });

  it("follows whose subscription it runs on now", () => {
    expect(fixOf(session({ claude: bo }), "owner", me(bo, []), {}, AT).whose).toBeUndefined();
    expect(fixOf(session({ claude: bo }), "owner", me(ada, []), {}, AT).whose).toBe("Bo");
  });

  it("leaves review agents and autopilots' own sessions to what they work for", () => {
    const review = { repo: { owner: "acme", name: "shop" }, number: 4, url: "u", head_sha: "abc" };
    expect(fixOf(session({ review }), "owner", me(ada, []), {}, AT).canAct).toBe(false);
    const pilot = { role: "pilot", project_id: "prj_1", project_slug: "shop" } as G.SessionAutopilot;
    expect(fixOf(session({ autopilot: pilot }), "owner", me(ada, []), {}, AT).canAct).toBe(false);
  });

  it("says when the workspace you chose the refused connection for keeps your sessions on it", () => {
    const old = cred({ id: "crd_old" });
    const fresh = cred({ id: "crd_new", is_default: true, created_at: AT + 5 });
    const fix = fixOf(session(), "owner", me(ada, [old, fresh]), { mine: "crd_old", chosen: "crd_old" }, AT);
    expect(fix.chosenRefused).toBe(true);
    // The one that works is the way on, once chosen there: nothing here moves the session yet.
    expect(fix.next).toBe(fresh);
    expect(fix.carryOn).toBeUndefined();
    expect(
      fixOf(
        session({ status: "failed" }),
        "owner",
        me(ada, [old, fresh]),
        { mine: "crd_old", chosen: "crd_old" },
        AT,
      ).carryOn,
    ).toBeUndefined();
    // Without a refusal that stands, choosing a connection for a workspace is no problem.
    expect(
      fixOf(session(), "owner", me(ada, [old, fresh]), { mine: "crd_old", chosen: "crd_old" }, undefined)
        .chosenRefused,
    ).toBeUndefined();
    // Once Claude's refusals ended it, the workspace's sessions run on the default.
    expect(
      fixOf(
        session(),
        "owner",
        me(ada, [{ ...old, status: "invalid" }, fresh]),
        { mine: "crd_old", chosen: "crd_old" },
        AT,
      ),
    ).toMatchObject({ next: fresh, carryOn: "continue" });
  });
});
