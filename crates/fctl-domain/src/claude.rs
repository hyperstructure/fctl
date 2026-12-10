//! Claude subscription tokens: what a token from `claude setup-token` looks
//! like, wherever it is kept (in the control plane, or on its owner's
//! runners), and moving sessions from one connection to another.

use fctl_proto::session::SessionStatus;

/// What every token from `claude setup-token` starts with.
pub const SETUP_TOKEN_PREFIX: &str = "sk-ant-oat01-";

/// What `claude setup-token` prints when it runs in a sandbox that keeps
/// the real token out of it and puts it into Claude's requests itself
/// (sbx or similar): a placeholder that is worth nothing outside it.
pub const PROXY_MANAGED_TOKEN: &str = "sk-ant-oat01-proxy-managed";

/// How long a token from `claude setup-token` is, in characters.
pub const SETUP_TOKEN_LENGTH: std::ops::RangeInclusive<usize> = 100..=120;

/// `pasted` as a token from `claude setup-token`, or what is wrong with it.
///
/// A token holds no whitespace, so all of it goes: the spaces around a
/// paste, and the line breaks (and indents) a terminal puts in one it
/// wraps.
pub fn setup_token(pasted: &str) -> Result<String, &'static str> {
    let token: String = pasted.chars().filter(|c| !c.is_whitespace()).collect();
    match setup_token_problem(&token) {
        Some(problem) => Err(problem),
        None => Ok(token),
    }
}

/// Whether a token from `claude setup-token` pasted onto lines goes on
/// after `so_far`, the lines read yet: they start one and are too short
/// for all of it. A terminal that wrapped the token copied it with line
/// breaks, and a prompt reads one line at a time.
pub fn setup_token_goes_on(so_far: &str) -> bool {
    let token: String = so_far.chars().filter(|c| !c.is_whitespace()).collect();
    token.starts_with(SETUP_TOKEN_PREFIX)
        && token.len() < *SETUP_TOKEN_LENGTH.start()
        && token != PROXY_MANAGED_TOKEN
}

/// What is wrong with `token` as a token from `claude setup-token`, or
/// `None` when it looks like one. `token` holds no whitespace already
/// ([`setup_token`] takes it out).
///
/// Long-lived tokens look like `sk-ant-oat01-…`, 100 to 120 characters; an
/// API key, which bills per token, looks like `sk-ant-api…`.
pub fn setup_token_problem(token: &str) -> Option<&'static str> {
    if token.starts_with("sk-ant-api") {
        return Some(
            "That is an API key, which bills per token. fctl only runs on subscriptions: run `claude setup-token` and paste its output.",
        );
    }
    if token == PROXY_MANAGED_TOKEN {
        return Some(
            "That is the placeholder a sandbox such as sbx gives Claude Code in place of a real token. Run `claude setup-token` directly on your machine, outside the sandbox (if Claude Code isn't installed there, install it with `curl -fsSL https://claude.ai/install.sh | bash`), and paste the token it prints.",
        );
    }
    if !token.starts_with(SETUP_TOKEN_PREFIX)
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Some("Paste the token `claude setup-token` printed: it starts with sk-ant-oat01-.");
    }
    if !SETUP_TOKEN_LENGTH.contains(&token.len()) {
        return Some(
            "A token from `claude setup-token` has 100 to 120 characters: copy all of it, from sk-ant-oat01- to its end, and paste it once.",
        );
    }
    None
}

/// `sk-ant-oat01-…Xy3Q`: enough of a token to tell it from another, in the
/// terminal of the machine that keeps it.
pub fn masked(token: &str) -> String {
    let tail: String = token
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let head = token
        .match_indices('-')
        .nth(2)
        .map_or("", |(i, _)| &token[..=i]);
    format!("{head}…{tail}")
}

/// What moving a session to another Claude connection does to its run
/// ([`moving`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    /// Its run waits (on its subscription's limit, or for a message): it
    /// stops, and the session starts again on the new connection, where
    /// Claude continues the same conversation.
    Restart,
    /// No run works for it, or the last one stops: it starts again on the
    /// new connection, if whoever moves it wants it to go on.
    Start,
    /// It waits to start: it starts on the new connection.
    Queued,
}

/// How a session in `status` moves to another Claude connection, or why
/// it doesn't now.
pub fn moving(status: SessionStatus) -> Result<Move, &'static str> {
    match status {
        SessionStatus::Paused | SessionStatus::Idle => Ok(Move::Restart),
        SessionStatus::Stopping | SessionStatus::Stopped => Ok(Move::Start),
        SessionStatus::Queued => Ok(Move::Queued),
        SessionStatus::Provisioning | SessionStatus::Preparing | SessionStatus::Running => Err(
            "Its agent is at work on the subscription it runs on: take it over once it pauses on a usage limit, waits for a message or stops.",
        ),
        SessionStatus::Failed => {
            Err("The session failed: resuming it runs it on your Claude subscription.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 108 characters, as `claude setup-token`'s are.
    const TOKEN: &str = "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyz0-Xy3Q";

    const NOT_ONE: &str =
        "Paste the token `claude setup-token` printed: it starts with sk-ant-oat01-.";
    const NOT_WHOLE: &str = "A token from `claude setup-token` has 100 to 120 characters: copy all of it, from sk-ant-oat01- to its end, and paste it once.";

    #[test]
    fn takes_only_tokens_from_claude_setup_token() {
        assert_eq!(TOKEN.len(), 108);
        assert_eq!(setup_token_problem(TOKEN), None);
        assert_eq!(
            setup_token_problem("sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789"),
            Some(
                "That is an API key, which bills per token. fctl only runs on subscriptions: run `claude setup-token` and paste its output."
            )
        );
        let swapped = |from: &str, to: &str| TOKEN.replacen(from, to, 1);
        for bad in [
            String::new(),
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789ABCDEF".into(),
            // Another kind of Claude token: a refresh token, an older one.
            swapped("oat01", "ort01"),
            swapped("oat01", "oat00"),
            swapped("abc", "a c"),
            swapped("abc", "a\u{7}c"),
            swapped("abc", "a=c"),
            swapped("abc", "a\u{e9}c"),
        ] {
            assert_eq!(setup_token_problem(&bad), Some(NOT_ONE), "{bad}");
        }
        let long = |n: usize| format!("{SETUP_TOKEN_PREFIX}{}", "a".repeat(n - 13));
        assert_eq!(setup_token_problem(&long(100)), None);
        assert_eq!(setup_token_problem(&long(120)), None);
        for cut in [
            "sk-ant-oat01-short".into(),
            TOKEN[..80].to_owned(),
            long(99),
            long(121),
            // Pasted twice.
            format!("{TOKEN}{TOKEN}"),
        ] {
            assert_eq!(setup_token_problem(&cut), Some(NOT_WHOLE), "{cut}");
        }
    }

    #[test]
    fn takes_the_whitespace_out_of_a_pasted_token() {
        assert_eq!(setup_token(TOKEN).as_deref(), Ok(TOKEN));
        // Around it, and the line breaks and indents of a terminal that
        // wrapped it.
        let wrapped = format!(
            "  {}\n{}\r\n    {}\t\n",
            &TOKEN[..40],
            &TOKEN[40..80],
            &TOKEN[80..]
        );
        assert_eq!(setup_token(&wrapped).as_deref(), Ok(TOKEN));
        assert_eq!(setup_token(&format!("{TOKEN} ")).as_deref(), Ok(TOKEN));
        assert_eq!(setup_token("   \n"), Err(NOT_ONE));
        assert_eq!(setup_token(&TOKEN[..80]), Err(NOT_WHOLE));
        // The placeholder from a sandbox that keeps the real token: made
        // there, not on the machine.
        assert!(
            setup_token(" sk-ant-oat01-proxy-managed\n")
                .is_err_and(|e| e.contains("outside the sandbox") && e.contains("install.sh"))
        );
        assert!(
            setup_token("sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789")
                .is_err_and(|e| e.contains("API key"))
        );
    }

    #[test]
    fn a_wrapped_token_goes_on_until_it_is_long_enough() {
        assert!(setup_token_goes_on("sk-ant-oat01-abcdefghij\n"));
        assert!(setup_token_goes_on(&format!("{}\n", &TOKEN[..99])));
        assert!(!setup_token_goes_on(&format!("{}\n", &TOKEN[..100])));
        assert!(!setup_token_goes_on(TOKEN));
        // Not a token at all: nothing more is waited for.
        assert!(!setup_token_goes_on(""));
        assert!(!setup_token_goes_on("hunter2\n"));
        assert!(!setup_token_goes_on("sk-ant-api03-abc\n"));
        // A sandbox's placeholder is all there is.
        assert!(!setup_token_goes_on("sk-ant-oat01-proxy-managed\n"));
    }

    #[test]
    fn masks_all_but_the_kind_and_the_end() {
        assert_eq!(masked(TOKEN), "sk-ant-oat01-…Xy3Q");
        // Something else entirely shows its end alone.
        assert_eq!(masked("abcdef"), "…cdef");
        assert_eq!(masked("ab"), "…ab");
    }
    #[test]
    fn sessions_move_while_they_wait_or_rest() {
        assert_eq!(moving(SessionStatus::Paused), Ok(Move::Restart));
        assert_eq!(moving(SessionStatus::Idle), Ok(Move::Restart));
        assert_eq!(moving(SessionStatus::Stopping), Ok(Move::Start));
        assert_eq!(moving(SessionStatus::Stopped), Ok(Move::Start));
        assert_eq!(moving(SessionStatus::Queued), Ok(Move::Queued));
        for at_work in [
            SessionStatus::Provisioning,
            SessionStatus::Preparing,
            SessionStatus::Running,
        ] {
            assert!(moving(at_work).is_err_and(|why| why.contains("at work")));
        }
        assert!(moving(SessionStatus::Failed).is_err_and(|why| why.contains("resuming")));
    }
}
