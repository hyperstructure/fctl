// A token from `claude setup-token` as people paste it, checked as the control plane checks it
// (`fctl_domain::claude::setup_token`), so that the form says what is wrong before it is sent.

/** What every token from `claude setup-token` starts with. */
export const SETUP_TOKEN_PREFIX = "sk-ant-oat01-";

/** What `claude setup-token` prints in a sandbox that puts the real token in Claude's requests itself. */
export const PROXY_MANAGED_TOKEN = "sk-ant-oat01-proxy-managed";

/** How long one is, in characters. */
export const SETUP_TOKEN_LENGTH = { min: 100, max: 120 } as const;

/**
 * `pasted` without its whitespace, which a token never holds: the spaces around a paste, and the
 * line breaks and indents a terminal puts in one it wraps. With what is wrong with it, if anything.
 */
export function setupToken(pasted: string): { token: string; problem?: string } {
  const token = pasted.replace(/\s+/g, "");
  if (token.startsWith("sk-ant-api"))
    return {
      token,
      problem:
        "That is an API key, which bills per token. fctl only runs on subscriptions: paste the token claude setup-token printed.",
    };
  // `claude setup-token` in a sandbox that keeps the real token out of it (sbx or similar) prints this.
  if (token === PROXY_MANAGED_TOKEN)
    return {
      token,
      problem:
        "That is the placeholder a sandbox such as sbx gives Claude Code in place of a real token. Run claude setup-token directly on your machine, outside the sandbox (if Claude Code isn't installed there, install it with curl -fsSL https://claude.ai/install.sh | bash), and paste the token it prints.",
    };
  if (!token.startsWith(SETUP_TOKEN_PREFIX) || !/^[A-Za-z0-9_-]*$/.test(token))
    return {
      token,
      problem: `Paste the token claude setup-token printed: it starts with ${SETUP_TOKEN_PREFIX}.`,
    };
  if (token.length < SETUP_TOKEN_LENGTH.min || token.length > SETUP_TOKEN_LENGTH.max)
    return {
      token,
      problem: `A token from claude setup-token has ${SETUP_TOKEN_LENGTH.min} to ${SETUP_TOKEN_LENGTH.max} characters, and this has ${token.length}: copy all of it, from ${SETUP_TOKEN_PREFIX} to its end, and paste it once.`,
    };
  return { token };
}
