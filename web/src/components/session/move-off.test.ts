import { describe, expect, it } from "vitest";
import { moveOffWords, ON_RUNNER } from "./move-off";

describe("moving a session off its runner", () => {
  const base = { runner: "laptop", status: "running" as const, since: 0, showFrom: 0 };

  it("says what it starts from on another runner", () => {
    expect(moveOffWords({ ...base, kind: "away" })).toBe(
      "It starts again on another runner from its branch, with a new conversation: what it hasn't pushed stays on runner laptop.",
    );
    expect(moveOffWords({ ...base, kind: "unreachable", reason: "x" })).toContain("stays on runner laptop");
    // A runner that paused its sandbox for want of disk is there to stop it.
    expect(moveOffWords({ ...base, kind: "paused", reason: "x" })).toBe(
      "Runner laptop stops it first, then it starts again on another runner.",
    );
    expect(moveOffWords({ ...base, runner: undefined, kind: "away" })).toContain("stays on its runner");
  });

  it("is offered while it runs on a runner, stopping included", () => {
    expect(ON_RUNNER.has("stopping")).toBe(true);
    expect(ON_RUNNER.has("idle")).toBe(true);
    expect(ON_RUNNER.has("queued")).toBe(false);
    expect(ON_RUNNER.has("stopped")).toBe(false);
  });
});
