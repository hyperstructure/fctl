import { describe, expect, it } from "vitest";
import { setupToken } from "./setup-token";

/** 108 characters, as `claude setup-token`'s are. */
const TOKEN = `sk-ant-oat01-${"aB3_-".repeat(19)}`;

describe("setupToken", () => {
  it("takes a token from claude setup-token as it is", () => {
    expect(TOKEN).toHaveLength(108);
    expect(setupToken(TOKEN)).toEqual({ token: TOKEN });
  });

  it("takes out the whitespace around it, and the line breaks of a terminal that wrapped it", () => {
    expect(setupToken(`  ${TOKEN}\n`)).toEqual({ token: TOKEN });
    expect(setupToken(`${TOKEN.slice(0, 40)}\n  ${TOKEN.slice(40, 80)}\r\n${TOKEN.slice(80)}\t`)).toEqual({
      token: TOKEN,
    });
  });

  it("says when it isn't one", () => {
    for (const bad of ["ghp_abc", TOKEN.replace("oat01", "ort01"), TOKEN.replace("aB3", "a=3"), "x"])
      expect(setupToken(bad).problem).toBe(
        "Paste the token claude setup-token printed: it starts with sk-ant-oat01-.",
      );
    expect(setupToken("sk-ant-api03-abc").problem).toContain("API key");
    expect(setupToken(" sk-ant-oat01-proxy-managed\n").problem).toBe(
      "That is the placeholder a sandbox such as sbx gives Claude Code in place of a real token. Run claude setup-token directly on your machine, outside the sandbox (if Claude Code isn't installed there, install it with curl -fsSL https://claude.ai/install.sh | bash), and paste the token it prints.",
    );
  });

  it("says when it isn't all of one", () => {
    expect(setupToken(TOKEN.slice(0, 99)).problem).toBe(
      "A token from claude setup-token has 100 to 120 characters, and this has 99: copy all of it, from sk-ant-oat01- to its end, and paste it once.",
    );
    expect(setupToken(TOKEN.slice(0, 100)).problem).toBeUndefined();
    expect(setupToken(`${TOKEN}${"a".repeat(12)}`).problem).toBeUndefined();
    expect(setupToken(`${TOKEN}${"a".repeat(13)}`).problem).toContain("this has 121");
  });
});
