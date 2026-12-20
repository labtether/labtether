//! Log value sanitization, ported from Go's `internal/securityruntime/log.go`.
//!
//! Neutralizes newlines, carriage returns, tabs, and other control characters
//! so untrusted peer or hub strings cannot forge log entries, and truncates
//! long values to the configured ceiling (`LABTETHER_LOG_SANITIZE_MAX_LEN`,
//! 64..=4096, default 512).

pub const DEFAULT_MAX_LEN: usize = 512;
pub const MIN_MAX_LEN: usize = 64;
pub const MAX_MAX_LEN: usize = 4096;

/// Go's `SanitizeLogValue`: escapes `\n`, `\r`, `\t`, replaces other Unicode
/// control characters with `?`, and truncates to `max_len` bytes (clamped to
/// `MIN_MAX_LEN..=MAX_MAX_LEN`) with `...(truncated)` when shortened.
pub fn sanitize_log_value(raw: &str, max_len: usize) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let limit = max_len.clamp(MIN_MAX_LEN, MAX_MAX_LEN);
    let mut out = String::with_capacity(raw.len().min(limit));
    for ch in raw.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push('?'),
            c => out.push(c),
        }
        if out.len() >= limit {
            break;
        }
    }
    if out.len() > limit {
        let mut end = limit;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    if out.len() < raw.len() {
        out.push_str("...(truncated)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use labtether_agent_config::{Environment, parse_log_sanitize_max_len};

    // Faults: newlines/CR/tabs/control bytes reaching logs unescaped (log
    // injection), long untrusted strings not truncated with `...(truncated)`,
    // or signed/malformed LABTETHER_LOG_SANITIZE_MAX_LEN values accepted.
    #[test]
    fn sanitize_log_value_matches_go() {
        assert_eq!(sanitize_log_value("", DEFAULT_MAX_LEN), "");
        let escaped = sanitize_log_value("line1\nline2\r\n\t\x07ok", DEFAULT_MAX_LEN);
        assert_eq!(escaped, "line1\\nline2\\r\\n\\t?ok");
        assert!(!escaped.contains(['\n', '\r', '\t']));

        let long = "x".repeat(160);
        let truncated = sanitize_log_value(&long, 64);
        assert_eq!(truncated, format!("{}...(truncated)", "x".repeat(64)));

        for (raw, want) in [
            ("", DEFAULT_MAX_LEN),
            ("10", MIN_MAX_LEN),
            ("64", 64),
            ("99999", MAX_MAX_LEN),
            ("+64", DEFAULT_MAX_LEN),
            ("-64", DEFAULT_MAX_LEN),
            ("64abc", DEFAULT_MAX_LEN),
        ] {
            let env = Environment::from_pairs([("LABTETHER_LOG_SANITIZE_MAX_LEN", raw)]);
            assert_eq!(parse_log_sanitize_max_len(&env), want, "{raw:?}");
        }
    }
}
