import { describe, expect, it } from "vitest";
import {
  charactersLeft,
  DEFAULT_SLACK_INSTRUCTIONS,
  hasRule,
  MAX_SLACK_INSTRUCTIONS,
  RULES,
  shownWriting,
  withRule,
  writingChanged,
  writingHint,
  writingKind,
  writingSaved,
  writingUpdate,
} from "./slack-writing";

describe("how agents write in Slack", () => {
  it("is fctl's guidance until a workspace writes its own, and nothing once it empties it", () => {
    expect(shownWriting(undefined)).toBe(DEFAULT_SLACK_INSTRUCTIONS);
    expect(shownWriting(null)).toBe(DEFAULT_SLACK_INSTRUCTIONS);
    expect(writingKind(null)).toBe("fctl");
    expect(writingKind(`\n${DEFAULT_SLACK_INSTRUCTIONS.replace(/\n/g, "\r\n")}  `)).toBe("fctl");
    expect(writingKind("Answer in one line.")).toBe("own");
    expect(writingKind(" \n")).toBe("none");
  });

  it("sends fctl's guidance as none, so that agents follow it as fctl changes it", () => {
    expect(writingUpdate(DEFAULT_SLACK_INSTRUCTIONS)).toBeNull();
    expect(writingUpdate(" Answer in one line.\n")).toBe("Answer in one line.");
    expect(writingUpdate("  ")).toBe("");
  });

  it("changes only what saving would change", () => {
    expect(writingChanged(`${DEFAULT_SLACK_INSTRUCTIONS}\n`, null)).toBe(false);
    expect(writingChanged("Answer in one line.", null)).toBe(true);
    expect(writingChanged(DEFAULT_SLACK_INSTRUCTIONS, "Answer in one line.")).toBe(true);
    expect(writingChanged("", "")).toBe(false);
  });

  it("counts characters as the control plane does, trimmed and by code point", () => {
    expect(charactersLeft("  ab  ")).toBe(MAX_SLACK_INSTRUCTIONS - 2);
    expect(charactersLeft("👋")).toBe(MAX_SLACK_INSTRUCTIONS - 1);
    expect(charactersLeft("x".repeat(MAX_SLACK_INSTRUCTIONS + 3))).toBe(-3);
  });

  it("adds a rule under the list it ends with, or as a list of its own", () => {
    const [rule] = RULES;
    if (!rule) throw new Error("no rules");
    expect(withRule("", rule.line)).toBe(rule.line);
    expect(withRule("- Be brief.\n\n", rule.line)).toBe(`- Be brief.\n${rule.line}`);
    expect(withRule("Write for a phone.", rule.line)).toBe(`Write for a phone.\n\n${rule.line}`);
    expect(hasRule(withRule(DEFAULT_SLACK_INSTRUCTIONS, rule.line), rule.line)).toBe(true);
    // fctl's guidance has none of them yet, so each adds something.
    for (const r of RULES) expect(hasRule(DEFAULT_SLACK_INSTRUCTIONS, r.line)).toBe(false);
  });

  it("says whose it is, and what saving it comes to", () => {
    expect(writingHint("fctl", "Acme", true)).toContain("Edit it, and agents follow yours instead.");
    expect(writingHint("fctl", "Acme", false)).toContain("until Acme's admins write their own");
    expect(writingHint("own", "Acme", true)).toBe("Acme's own: agents follow it instead of fctl's guidance.");
    expect(writingHint("none", "Acme", true)).toContain("told nothing");
    expect(writingSaved(null)).toContain("fctl's guidance");
    expect(writingSaved("")).toContain("told nothing");
    expect(writingSaved("Answer in one line.")).toBe(
      "Saved: agents write in Slack this way as their sessions start or resume",
    );
  });
});
