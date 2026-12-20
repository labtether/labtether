//! Tailscale CLI output parsers, ported from Go's
//! `internal/agentplatform/tailscale/tailscale.go`: `tailscale status --json`
//! and `tailscale version [--json]`.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct TailscaleStatus {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "ExitNodeStatus", default)]
    exit_node_status: Option<Value>,
    #[serde(rename = "CurrentTailnet", default)]
    current_tailnet: CurrentTailnet,
    #[serde(rename = "Self", default)]
    self_node: SelfNode,
}

#[derive(Default, Deserialize)]
struct CurrentTailnet {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "MagicDNSSuffix", default)]
    magic_dns_suffix: String,
}

#[derive(Default, Deserialize)]
struct SelfNode {
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
    #[serde(rename = "ExitNode", default)]
    exit_node: bool,
    #[serde(rename = "ExitNodeOption", default)]
    exit_node_option: bool,
}

/// Go's `mergeTailscaleStatusMetadata`: extracts backend state, tailnet,
/// self DNS name, Tailscale IPs and exit-node flag from `tailscale status
/// --json`. Returns empty on invalid JSON.
pub fn parse_status_metadata(raw: &[u8]) -> BTreeMap<String, String> {
    let mut metadata = BTreeMap::new();
    let Ok(status) = serde_json::from_slice::<TailscaleStatus>(raw) else {
        return metadata;
    };
    let backend_state = status.backend_state.trim();
    if !backend_state.is_empty() {
        metadata.insert(
            "tailscale_backend_state".to_owned(),
            backend_state.to_owned(),
        );
    }
    let tailnet = status.current_tailnet.name.trim();
    let tailnet = if tailnet.is_empty() {
        status
            .current_tailnet
            .magic_dns_suffix
            .trim()
            .trim_end_matches('.')
    } else {
        tailnet
    };
    if !tailnet.is_empty() {
        metadata.insert("tailscale_tailnet".to_owned(), tailnet.to_owned());
    }
    let dns_name = status.self_node.dns_name.trim();
    if !dns_name.is_empty() {
        metadata.insert("tailscale_self_dns_name".to_owned(), dns_name.to_owned());
    }
    if !status.self_node.tailscale_ips.is_empty() {
        metadata.insert(
            "tailscale_self_tailscale_ip".to_owned(),
            status.self_node.tailscale_ips.join(","),
        );
    }
    let exit_node = status.self_node.exit_node
        || status.self_node.exit_node_option
        || match status.exit_node_status {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) => !s.trim().is_empty(),
            Some(_) => true,
        };
    metadata.insert("tailscale_exit_node".to_owned(), exit_node.to_string());
    metadata
}

/// Go's `parseTailscaleVersion`: checks JSON `short`/`long`/`version` keys
/// first when output starts with `{`, then scans lines for a semver token.
pub fn parse_version(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
    {
        for key in ["short", "long", "version"] {
            if let Some(Value::String(value)) = map.get(key)
                && let Some(version) = extract_version_token(value)
            {
                return Some(version);
            }
        }
    }
    for line in trimmed.split('\n') {
        if let Some(version) = extract_version_token(line) {
            return Some(version);
        }
    }
    None
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_suffix_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

/// Matches Go's `(?i)\bv?\d+\.\d+\.\d+(?:[-+][0-9a-z._-]+)?\b` and strips a
/// leading `v`/`V`.
pub fn extract_version_token(raw: &str) -> Option<String> {
    let bytes = raw.trim().as_bytes();
    let len = bytes.len();
    for start in 0..len {
        if start > 0 && is_word_byte(bytes[start - 1]) {
            continue;
        }
        let mut i = start;
        if matches!(bytes[i], b'v' | b'V') {
            i += 1;
        }
        let num_start = i;
        // Three dot-separated digit runs.
        let mut ok = true;
        for part in 0..3 {
            let d_start = i;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == d_start {
                ok = false;
                break;
            }
            if part < 2 {
                if i >= len || bytes[i] != b'.' {
                    ok = false;
                    break;
                }
                i += 1;
            }
        }
        if !ok {
            continue;
        }
        let base_end = i;
        // Optional `[-+][0-9a-z._-]+` ending on a word boundary `\b`.
        let mut best_end = None;
        if i + 1 < len && matches!(bytes[i], b'-' | b'+') && is_suffix_byte(bytes[i + 1]) {
            let mut end = i + 2;
            while end < len && is_suffix_byte(bytes[end]) {
                end += 1;
            }
            // Backtrack greedy suffix until the right-hand `\b` holds.
            while end > i + 1 {
                let left_word = is_word_byte(bytes[end - 1]);
                let right_word = end < len && is_word_byte(bytes[end]);
                if left_word != right_word {
                    best_end = Some(end);
                    break;
                }
                end -= 1;
            }
        }
        let end = match best_end {
            Some(end) => end,
            None => {
                // `bytes[base_end - 1]` is always a digit (word byte), so
                // `\b` holds iff the next byte is absent or not a word byte.
                if base_end < len && is_word_byte(bytes[base_end]) {
                    continue;
                }
                base_end
            }
        };
        if let Ok(token) = std::str::from_utf8(&bytes[num_start..end]) {
            return Some(token.to_owned());
        }
    }
    None
}
