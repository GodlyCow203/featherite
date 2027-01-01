//! Turns Claude Code's errors into messages that say what to do.

pub(crate) const NOT_INSTALLED: &str = "Claude Code is not installed. Install it from \
https://claude.com/claude-code, run `claude` once in a terminal to sign in, then ask again.";

const SIGNED_OUT: &str = "Claude Code is not signed in. Run `claude` in a terminal, sign in with \
/login, then ask again.";

pub(crate) const NO_NETWORK: &str =
    "Claude could not be reached. Check your internet connection, then ask again.";

const TOO_OLD: &str = "This version of Claude Code is too old for Featherite. Run `claude update` \
in a terminal, then ask again.";

const NETWORK_SIGNS: [&str; 12] = [
    "unable to connect",
    "can't reach the api server",
    "no internet route",
    "connection refused",
    "connection dropped",
    "couldn't connect through your proxy",
    "request timed out",
    "enotfound",
    "econnrefused",
    "econnreset",
    "etimedout",
    "network error",
];

/// `kind` is Claude Code's own error category, when it gave one.
pub(crate) fn explain(kind: Option<&str>, text: &str) -> String {
    let text = text.trim();
    let lower = text.to_lowercase();
    let has = |sign: &str| lower.contains(sign);
    let detail = crate::prompt::one_line(text, 500);

    if kind == Some("authentication_failed") || has("not logged in") || has("please run /login") {
        return SIGNED_OUT.into();
    }
    if has("unknown option") {
        return TOO_OLD.into();
    }
    if NETWORK_SIGNS.iter().any(|sign| has(sign)) {
        return NO_NETWORK.into();
    }
    let limit = has("you've hit your") || has("usage limit reached");
    if limit || (kind == Some("rate_limit") && !has("not your usage limit")) {
        return format!("Your Claude usage limit is reached. {detail}").trim_end().into();
    }
    if matches!(kind, Some("rate_limit" | "overloaded" | "server_error")) {
        return format!("Claude is busy or has a fault at the moment. Try again soon. {detail}")
            .trim_end()
            .into();
    }
    match detail.as_str() {
        "" => "Claude Code stopped without saying why.".into(),
        _ => format!("Claude Code reported a problem: {detail}"),
    }
}

/// For a process that ended without giving a result.
pub(crate) fn died(code: Option<i32>, stderr: &str) -> String {
    let known = explain(None, stderr);
    if [SIGNED_OUT, TOO_OLD, NO_NETWORK].contains(&known.as_str()) {
        return known;
    }
    let how = match code {
        Some(code) => format!("exit code {code}"),
        None => "it was ended from outside".into(),
    };
    let detail = crate::prompt::one_line(stderr, 500);
    format!("Claude Code stopped before it finished ({how}). {detail}").trim_end().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_problems_say_what_to_do() {
        let signed_out = [
            (Some("authentication_failed"), "Failed to authenticate: OAuth token revoked."),
            (None, "Not logged in · Please run /login"),
        ];
        for (kind, text) in signed_out {
            assert_eq!(explain(kind, text), SIGNED_OUT);
        }
        for text in [
            "Unable to connect to API. Check your internet connection",
            "Can't reach the API server — check your internet or DNS (ENOTFOUND)",
            "No internet route — check your connection or VPN (EHOSTUNREACH)",
            "Connection dropped (ECONNRESET)",
        ] {
            assert_eq!(explain(Some("unknown"), text), NO_NETWORK);
        }
        assert_eq!(explain(None, "error: unknown option '--restricted'"), TOO_OLD);
    }

    #[test]
    fn a_usage_limit_keeps_its_reset_time() {
        let text = "You've hit your session limit · resets 3:45pm";
        let message = explain(Some("rate_limit"), text);
        assert!(message.starts_with("Your Claude usage limit is reached."));
        assert!(message.ends_with("resets 3:45pm"));
        assert!(explain(None, text).starts_with("Your Claude usage limit"));
    }

    #[test]
    fn a_busy_server_is_not_a_usage_limit() {
        let text = "API Error: Server is temporarily limiting requests (not your usage limit)";
        assert!(explain(Some("rate_limit"), text).starts_with("Claude is busy"));
        assert!(explain(Some("server_error"), "API Error: 500").starts_with("Claude is busy"));
    }

    #[test]
    fn other_problems_are_passed_on() {
        assert_eq!(
            explain(None, "Prompt is too long\n"),
            "Claude Code reported a problem: Prompt is too long"
        );
        assert_eq!(explain(None, ""), "Claude Code stopped without saying why.");
    }

    #[test]
    fn a_dead_process_shows_its_last_words() {
        assert_eq!(
            died(Some(3), "out of\nmemory\n"),
            "Claude Code stopped before it finished (exit code 3). out of memory"
        );
        assert!(died(None, "").ends_with("(it was ended from outside)."));
        assert_eq!(died(Some(1), "Not logged in · Please run /login"), SIGNED_OUT);
    }
}
