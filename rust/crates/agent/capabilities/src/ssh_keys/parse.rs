//! Pure-Rust OpenSSH `authorized_keys` parser and RFC 4251 public key
//! validator, matching Go's `golang.org/x/crypto/ssh.ParseAuthorizedKey`
//! behavior for LabTether's `ssh_key.install`, `ssh_key.remove`, host key
//! pinning, and uninstall key cleanup.

use data_encoding::BASE64;

/// A validated OpenSSH `authorized_keys` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedAuthorizedKey {
    pub options: Vec<String>,
    pub key_type: String,
    pub blob: Vec<u8>,
    pub comment: String,
}

/// Go's `validateAuthorizedKey`: asserts `pub_key` is a single valid
/// `authorized_keys` entry with no embedded newlines, returning the trimmed
/// original string unchanged (never canonicalized).
pub(crate) fn validate_authorized_key(pub_key: &str) -> Result<String, String> {
    let trimmed = pub_key.trim();
    if trimmed.is_empty() {
        return Err("public key is empty".to_owned());
    }
    if trimmed.contains(['\r', '\n']) {
        return Err("public key must not contain newlines".to_owned());
    }
    parse_authorized_key(trimmed)?;
    Ok(trimmed.to_owned())
}

/// Re-encodes a parsed public key as `"<key-type> <base64>"` without options
/// or comment, matching Go's `strings.TrimSpace(string(ssh.MarshalAuthorizedKey(key)))`.
pub(crate) fn marshal_authorized_key(key: &ParsedAuthorizedKey) -> String {
    format!("{} {}", key.key_type, BASE64.encode(&key.blob))
}

/// Go's `isHubSSHKeyLine`: one valid key, no options, comment exactly
/// `labtether-hub`.
#[cfg(test)]
pub(crate) fn is_hub_ssh_key_line(line: &str) -> bool {
    const HUB_COMMENT: &str = "labtether-hub";
    if !line.ends_with(" labtether-hub") {
        return false;
    }
    match parse_authorized_key(line) {
        Ok(parsed) => parsed.options.is_empty() && parsed.comment == HUB_COMMENT,
        Err(_) => false,
    }
}

/// Parses one OpenSSH `authorized_keys` entry (without newlines).
pub(crate) fn parse_authorized_key(line: &str) -> Result<ParsedAuthorizedKey, String> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') || line.contains(['\r', '\n']) {
        return Err("invalid authorized_keys entry".to_owned());
    }
    let (first, rest) = take_quoted_token(line)?;
    let (options, key_type, after_type) = if is_supported_key_type(first) {
        (Vec::new(), first, rest)
    } else {
        let options = split_options(first)?;
        let (kt, after) = take_plain_token(rest)?;
        if !is_supported_key_type(kt) {
            return Err(format!(
                "invalid authorized_keys entry: unknown key type {kt:?}"
            ));
        }
        (options, kt, after)
    };

    let (b64, comment_raw) = take_plain_token(after_type)?;
    let blob = BASE64
        .decode(b64.as_bytes())
        .map_err(|e| format!("invalid authorized_keys entry: base64: {e}"))?;
    validate_wire_blob(key_type, &blob)?;

    Ok(ParsedAuthorizedKey {
        options,
        key_type: key_type.to_owned(),
        blob,
        comment: comment_raw.trim().to_owned(),
    })
}

fn is_supported_key_type(token: &str) -> bool {
    matches!(
        token,
        "ssh-ed25519"
            | "ssh-rsa"
            | "ecdsa-sha2-nistp256"
            | "ecdsa-sha2-nistp384"
            | "ecdsa-sha2-nistp521"
            | "sk-ssh-ed25519@openssh.com"
            | "sk-ecdsa-sha2-nistp256@openssh.com"
            | "ssh-dss"
    )
}

fn take_quoted_token(input: &str) -> Result<(&str, &str), String> {
    let input = input.trim_start_matches([' ', '\t']);
    let bytes = input.as_bytes();
    let mut in_quotes = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if matches!(b, b' ' | b'\t') {
            break;
        }
        i += 1;
    }
    if in_quotes || i == 0 {
        return Err("invalid authorized_keys entry: malformed option or key type".to_owned());
    }
    Ok((&input[..i], &input[i..]))
}

fn take_plain_token(input: &str) -> Result<(&str, &str), String> {
    let trimmed = input.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() {
        return Err("invalid authorized_keys entry: missing field".to_owned());
    }
    match trimmed.find([' ', '\t']) {
        Some(idx) => Ok((&trimmed[..idx], &trimmed[idx..])),
        None => Ok((trimmed, "")),
    }
}

fn split_options(raw: &str) -> Result<Vec<String>, String> {
    let bytes = raw.as_bytes();
    let mut options = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b',' {
            let opt = &raw[start..i];
            if opt.is_empty() {
                return Err("invalid authorized_keys entry: empty option".to_owned());
            }
            options.push(opt.to_owned());
            start = i + 1;
        }
        i += 1;
    }
    let last = &raw[start..];
    if in_quotes || last.is_empty() {
        return Err("invalid authorized_keys entry: malformed options".to_owned());
    }
    options.push(last.to_owned());
    Ok(options)
}

fn read_wire_bytes<'a>(cursor: &mut &'a [u8]) -> Result<&'a [u8], String> {
    if cursor.len() < 4 {
        return Err("invalid authorized_keys entry: truncated key blob".to_owned());
    }
    let len = u32::from_be_bytes([cursor[0], cursor[1], cursor[2], cursor[3]]) as usize;
    *cursor = &cursor[4..];
    if cursor.len() < len {
        return Err("invalid authorized_keys entry: truncated key field".to_owned());
    }
    let field = &cursor[..len];
    *cursor = &cursor[len..];
    Ok(field)
}

fn validate_wire_blob(key_type: &str, blob: &[u8]) -> Result<(), String> {
    let mut cursor = blob;
    let inner_type = read_wire_bytes(&mut cursor)?;
    if inner_type != key_type.as_bytes() {
        return Err("invalid authorized_keys entry: key type mismatch".to_owned());
    }
    match key_type {
        "ssh-ed25519" => {
            let key = read_wire_bytes(&mut cursor)?;
            if key.len() != 32 {
                return Err("invalid authorized_keys entry: invalid ed25519 key length".to_owned());
            }
        }
        "ssh-rsa" => {
            let e = read_wire_bytes(&mut cursor)?;
            let n = read_wire_bytes(&mut cursor)?;
            if e.is_empty() || n.is_empty() || (e[0] & 0x80 != 0) || (n[0] & 0x80 != 0) {
                return Err("invalid authorized_keys entry: invalid rsa key".to_owned());
            }
        }
        "ecdsa-sha2-nistp256" => validate_ecdsa(&mut cursor, b"nistp256", 65)?,
        "ecdsa-sha2-nistp384" => validate_ecdsa(&mut cursor, b"nistp384", 97)?,
        "ecdsa-sha2-nistp521" => validate_ecdsa(&mut cursor, b"nistp521", 133)?,
        "sk-ssh-ed25519@openssh.com" => {
            let key = read_wire_bytes(&mut cursor)?;
            let _app = read_wire_bytes(&mut cursor)?;
            if key.len() != 32 {
                return Err("invalid authorized_keys entry: invalid sk-ed25519 key".to_owned());
            }
        }
        "sk-ecdsa-sha2-nistp256@openssh.com" => {
            validate_ecdsa(&mut cursor, b"nistp256", 65)?;
            let _app = read_wire_bytes(&mut cursor)?;
        }
        "ssh-dss" => {
            for _ in 0..4 {
                let part = read_wire_bytes(&mut cursor)?;
                if part.is_empty() || (part[0] & 0x80 != 0) {
                    return Err("invalid authorized_keys entry: invalid dss key".to_owned());
                }
            }
        }
        _ => return Err("invalid authorized_keys entry: unsupported key type".to_owned()),
    }
    if !cursor.is_empty() {
        return Err("invalid authorized_keys entry: trailing bytes in key blob".to_owned());
    }
    Ok(())
}

fn validate_ecdsa(cursor: &mut &[u8], want_curve: &[u8], point_len: usize) -> Result<(), String> {
    let curve = read_wire_bytes(cursor)?;
    let point = read_wire_bytes(cursor)?;
    if curve != want_curve || point.len() != point_len || point[0] != 0x04 {
        return Err("invalid authorized_keys entry: invalid ecdsa key".to_owned());
    }
    Ok(())
}
