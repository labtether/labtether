//! tmux control-mode wire helpers and session command formatting, ported from
//! Go's `internal/agentcore/remoteaccess/tmux_control_protocol.go` and
//! `terminal_tmux.go`.

const TMUX_CONTROL_MIN_MAJOR: u32 = 3;
const TMUX_CONTROL_MIN_MINOR: u32 = 2;

/// Maximum input bytes encoded into a single `send-keys -H` command line.
pub const TMUX_SEND_KEYS_CHUNK: usize = 512;

/// Parses `tmux -V` output (e.g. `"tmux 3.5a"`, `"tmux next-3.6"`). Returns
/// `true` for tmux >= 3.2 (which provides `new-session -e` and `pause-after`).
pub fn tmux_supports_control(version_output: &str) -> bool {
    let mut fields = version_output.split_whitespace();
    let Some("tmux") = fields.next() else {
        return false;
    };
    let Some(version) = fields.next() else {
        return false;
    };
    let trimmed = version.strip_prefix("next-").unwrap_or(version);
    let Some((major_text, rest)) = trimmed.split_once('.') else {
        return false;
    };
    let Ok(major) = major_text.parse::<u32>() else {
        return false;
    };
    let digits_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    let Ok(minor) = rest[..digits_end].parse::<u32>() else {
        return false;
    };
    major > TMUX_CONTROL_MIN_MAJOR
        || (major == TMUX_CONTROL_MIN_MAJOR && minor >= TMUX_CONTROL_MIN_MINOR)
}

/// Returns the `"time number flags"` stamp of a `%begin`, `%end`, or `%error`
/// control-mode guard line.
pub fn tmux_guard_stamp<'a>(line: &'a [u8], kind: &str) -> Option<&'a [u8]> {
    let prefix = kind.as_bytes();
    if line.len() <= prefix.len() || !line.starts_with(prefix) || line[prefix.len()] != b' ' {
        return None;
    }
    Some(&line[prefix.len() + 1..])
}

/// Reports whether a reply block guard answers a command sent by this control
/// client (bit 0 of the trailing flags field is set).
pub fn tmux_guard_is_own(stamp: &[u8]) -> bool {
    let flags_bytes = match stamp.iter().rposition(|&b| b == b' ') {
        Some(idx) => &stamp[idx + 1..],
        None => stamp,
    };
    std::str::from_utf8(flags_bytes)
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .is_some_and(|flags| flags & 1 == 1)
}

/// Splits `%output %1 data` and `%extended-output %1 12 : data` into
/// `(pane, escaped_data)`.
pub fn tmux_output_line(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let (rest, extended) = if let Some(r) = line.strip_prefix(b"%output ") {
        (r, false)
    } else {
        let r = line.strip_prefix(b"%extended-output ")?;
        (r, true)
    };
    let Some(space) = rest.iter().position(|&b| b == b' ') else {
        return (!extended).then_some((rest, b"".as_slice()));
    };
    let pane = &rest[..space];
    let data = &rest[space + 1..];
    if !extended {
        return Some((pane, data));
    }
    if let Some(after) = data.strip_prefix(b": ") {
        return Some((pane, after));
    }
    let sep = data.windows(3).position(|w| w == b" : ")?;
    Some((pane, &data[sep + 3..]))
}

/// Decodes tmux control-mode octal escapes (`\ooo`) and appends to `dst`.
pub fn append_tmux_unescaped(dst: &mut Vec<u8>, mut src: &[u8]) {
    while !src.is_empty() {
        let Some(slash) = src.iter().position(|&b| b == b'\\') else {
            dst.extend_from_slice(src);
            return;
        };
        dst.extend_from_slice(&src[..slash]);
        src = &src[slash..];
        if src.len() >= 4 && is_octal(src[1]) && is_octal(src[2]) && is_octal(src[3]) {
            let byte = ((src[1] - b'0') << 6) | ((src[2] - b'0') << 3) | (src[3] - b'0');
            dst.push(byte);
            src = &src[4..];
        } else {
            dst.push(b'\\');
            src = &src[1..];
        }
    }
}

fn is_octal(c: u8) -> bool {
    (b'0'..=b'7').contains(&c)
}

/// Encodes raw input bytes as ordered `send-keys -t <pane> -H <hex>...` lines.
pub fn tmux_send_keys_lines(pane: &str, mut data: &[u8]) -> Vec<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut lines = Vec::with_capacity(data.len() / TMUX_SEND_KEYS_CHUNK + 1);
    while !data.is_empty() {
        let len = data.len().min(TMUX_SEND_KEYS_CHUNK);
        let (chunk, rest) = data.split_at(len);
        data = rest;
        let mut line = String::with_capacity(16 + pane.len() + chunk.len() * 3);
        line.push_str("send-keys -t ");
        line.push_str(pane);
        line.push_str(" -H");
        for &b in chunk {
            line.push(' ');
            line.push(HEX[(b >> 4) as usize] as char);
            line.push(HEX[(b & 0x0f) as usize] as char);
        }
        lines.push(line);
    }
    lines
}

/// Single-quotes an argument for a tmux control-mode command line.
pub fn tmux_quote(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str(r"'\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Escapes `#` so tmux does not expand `#{...}` or `#(...)` in a format string.
pub fn tmux_literal_format(value: &str) -> String {
    value.replace('#', "##")
}

/// Mirrors tmux (< 3.7) session name sanitization (`.` and `:` become `_`).
pub fn tmux_sanitized_session_name(name: &str) -> String {
    name.replace(['.', ':'], "_")
}

/// Arguments for the PTY fallback path (`tmux new-session -A -s ... ; set-option status off`).
pub fn tmux_start_args(session: &str, dir: &str) -> Vec<String> {
    let mut args = vec![
        "new-session".to_owned(),
        "-A".to_owned(),
        "-s".to_owned(),
        session.to_owned(),
    ];
    if !dir.is_empty() {
        args.push("-c".to_owned());
        args.push(dir.to_owned());
    }
    args.push(";".to_owned());
    args.push("set-option".to_owned());
    args.push("status".to_owned());
    args.push("off".to_owned());
    args
}

/// Returns the first pane ID (`"%3"`) among tmux reply lines.
pub fn tmux_first_pane(lines: &[Vec<u8>]) -> Option<String> {
    for line in lines {
        if line.len() < 2 || line[0] != b'%' {
            continue;
        }
        if let Ok(text) = std::str::from_utf8(line)
            && text[1..].parse::<u32>().is_ok()
        {
            return Some(text.to_owned());
        }
    }
    None
}
