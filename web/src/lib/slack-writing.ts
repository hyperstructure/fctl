// How agents write what they post in Slack (`instructions` in a workspace's Slack settings): fctl's
// guidance until the workspace's admins write their own, and nothing when they empty it. The rules
// people add with a click, and what the page says of each state.

import { DEFAULT_SLACK_INSTRUCTIONS, MAX_SLACK_INSTRUCTIONS } from "@/gen/defaults";

export { DEFAULT_SLACK_INSTRUCTIONS, MAX_SLACK_INSTRUCTIONS };

/** A text as the control plane keeps it: its line ends Unix's, trimmed. */
const kept = (text: string) => text.replace(/\r\n/g, "\n").trim();

/** What the page shows of what a workspace stores: fctl's guidance where it stores none. */
export const shownWriting = (stored: string | null | undefined) => stored ?? DEFAULT_SLACK_INSTRUCTIONS;

/** Whose instructions a text is: fctl's guidance, the workspace's own, or none at all. */
export type WritingKind = "fctl" | "own" | "none";

export function writingKind(text: string | null | undefined): WritingKind {
  if (text == null) return "fctl";
  const t = kept(text);
  if (t === DEFAULT_SLACK_INSTRUCTIONS) return "fctl";
  return t === "" ? "none" : "own";
}

/**
 * What saving a text sends: `null` for fctl's guidance, so that agents follow it as fctl changes it
 * rather than a copy, else the text (empty for none).
 */
export const writingUpdate = (text: string): string | null =>
  writingKind(text) === "fctl" ? null : kept(text);

/** Whether a text differs from what is stored, as saving it would change it. */
export const writingChanged = (text: string, stored: string | null | undefined) =>
  kept(text) !== kept(shownWriting(stored));

/** How many characters it has left, as the control plane counts them: negative once it has too many. */
export const charactersLeft = (text: string) => MAX_SLACK_INSTRUCTIONS - [...kept(text)].length;

/**
 * Rules people add with a click, each a line of its own: what fctl's guidance leaves to each
 * workspace (how short, which language, what goes first).
 */
export const RULES: { label: string; line: string }[] = [
  { label: "Three sentences at most", line: "- Keep each message to three sentences at most." },
  { label: "Pull request first", line: "- When you opened a pull request, start with its link." },
  { label: "Plain words", line: "- Write for people who don't read the code: no file names, no jargon." },
  { label: "No emoji", line: "- Use no emoji." },
  { label: "Their language", line: "- Answer in the language the person who asked wrote in." },
];

/** Whether a text has a rule's line already, as a line of its own. */
export const hasRule = (text: string, line: string) => text.split(/\r?\n/).some((l) => l.trim() === line);

/**
 * A text with a rule added at its end: under its list where it ends with one, else after a blank
 * line, so that it reads as a list of its own.
 */
export function withRule(text: string, line: string): string {
  const t = text.replace(/\s+$/, "");
  if (!t) return line;
  const last = t.split("\n").at(-1) ?? "";
  return `${t}${/^\s*[-*] /.test(last) ? "\n" : "\n\n"}${line}`;
}

/** What the hint under the text says of it, for an admin who can change it or anyone else. */
export function writingHint(kind: WritingKind, workspace: string, admin: boolean): string {
  if (kind === "fctl")
    return admin
      ? "fctl's guidance, which changes with fctl. Edit it, and agents follow yours instead."
      : `fctl's guidance, which changes with fctl, until ${workspace}'s admins write their own.`;
  if (kind === "own")
    return admin
      ? `${workspace}'s own: agents follow it instead of fctl's guidance.`
      : `${workspace}'s admins wrote it: agents follow it instead of fctl's guidance.`;
  return "Empty: agents are told nothing about writing in Slack, and write as they would anywhere.";
}

/** What saving it comes to, for its toast. */
export function writingSaved(sent: string | null): string {
  if (sent === null)
    return "Saved: agents follow fctl's guidance in Slack, as their sessions start or resume";
  if (sent === "")
    return "Saved: agents are told nothing about writing in Slack, from their next start or resume";
  return "Saved: agents write in Slack this way as their sessions start or resume";
}
