//! Hides passwords, tokens and keys in a log line before it leaves the device.
//!
//! A line is free text, so this goes by what a secret looks like: a value
//! after a name such as `password=`, the password in a URL, what follows
//! `Bearer`, the known starts of tokens, and private keys. When in doubt it
//! hides too much. A secret that none of this points at stays.

use std::borrow::Cow;

/// What a secret is replaced with.
pub const HIDDEN: &str = "[hidden]";

/// A name with one of these in it is the name of a secret.
const SECRET_NAMES: [&str; 15] = [
    "password",
    "passwd",
    "passphrase",
    "passcode",
    "secret",
    "token",
    "credential",
    "api_key",
    "apikey",
    "access_key",
    "accesskey",
    "private_key",
    "privatekey",
    "encryption_key",
    "signing_key",
];
/// Short names that are only secret as a whole.
const SECRET_SHORT_NAMES: [&str; 4] = ["pass", "pwd", "psk", "otp"];
/// `ask-password.service: Failed` names a unit of systemd.
const UNIT_ENDS: [&str; 5] = [".service", ".socket", ".timer", ".mount", ".path"];
/// Headers in which everything up to the end of the line is secret.
const SECRET_HEADERS: [&str; 3] = ["authorization", "cookie", "set_cookie"];
/// How tokens of well-known services and of LabTether begin.
const TOKEN_STARTS: [&str; 19] = [
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "sk-",
    "sk_live_",
    "rk_live_",
    "AKIA",
    "ASIA",
    "AIza",
    "eyJ",
    "lt_",
    "ltd_",
];
const SHORTEST_TOKEN: usize = 16;
const KEY_BEGINS: &str = "-----BEGIN ";
const KEY_WORDS: &str = "PRIVATE KEY-----";

/// `text` with [`HIDDEN`] in the place of each secret.
pub fn hide_secrets(text: &str) -> String {
    let text = hide_private_keys(text);
    let text = hide_url_passwords(&text);
    hide_values(&text)
}

/// From the first line of a private key to its last, or to the end of the text.
fn hide_private_keys(text: &str) -> Cow<'_, str> {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(begin) = rest.find(KEY_BEGINS) {
        let after = &rest[begin + KEY_BEGINS.len()..];
        let Some(words) = after.find(KEY_WORDS).filter(|at| *at <= 32) else {
            let (kept, next) = rest.split_at(begin + KEY_BEGINS.len());
            out.push_str(kept);
            rest = next;
            continue;
        };
        out.push_str(&rest[..begin]);
        out.push_str(HIDDEN);
        let body = &after[words + KEY_WORDS.len()..];
        rest = body
            .find(KEY_WORDS)
            .map_or("", |end| &body[end + KEY_WORDS.len()..]);
    }
    if out.is_empty() {
        return Cow::Borrowed(rest);
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// `scheme://user:password@host`, and a long name without a password, which is a token.
fn hide_url_passwords(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        out.push_str(before);
        let ends = |c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'');
        let host_end = after.find(ends).unwrap_or(after.len());
        let (place, next) = after.split_at(host_end);
        match place.rsplit_once('@') {
            Some((person, host)) => {
                match person.split_once(':') {
                    Some((name, _)) => {
                        out.push_str(name);
                        out.push(':');
                        out.push_str(HIDDEN);
                    }
                    None if person.len() >= SHORTEST_TOKEN => out.push_str(HIDDEN),
                    None => out.push_str(person),
                }
                out.push('@');
                out.push_str(host);
            }
            None => out.push_str(place),
        }
        rest = next;
    }
    out.push_str(rest);
    out
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// Goes through the text word by word, and hides the words and values that are secret.
fn hide_values(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(start) = rest.find(is_name_char) {
        let (before, from_word) = rest.split_at(start);
        out.push_str(before);
        let end = from_word.find(|c| !is_name_char(c));
        let (word, after) = from_word.split_at(end.unwrap_or(from_word.len()));
        if is_token(word) {
            out.push_str(HIDDEN);
            rest = after;
            continue;
        }
        out.push_str(word);
        rest = match secret_after(word, after) {
            Some((kept, end)) => {
                out.push_str(&after[..kept]);
                out.push_str(HIDDEN);
                &after[end..]
            }
            None => after,
        };
    }
    out.push_str(rest);
    out
}

fn is_token(word: &str) -> bool {
    word.len() >= SHORTEST_TOKEN && TOKEN_STARTS.iter().any(|start| word.starts_with(start))
}

/// Where in `after` the secret lies that `word` announces.
fn secret_after(word: &str, after: &str) -> Option<(usize, usize)> {
    if UNIT_ENDS.iter().any(|end| word.ends_with(end)) {
        return None;
    }
    let name = word.to_ascii_lowercase().replace(['-', '.'], "_");
    let plain = name.trim_start_matches('_');
    if matches!(plain, "bearer" | "basic") {
        let begin = spaces(after, 0);
        let end = word_end(after, begin);
        return (begin > 0 && looks_random(&after[begin..end])).then_some((begin, end));
    }
    let header = SECRET_HEADERS.contains(&plain);
    let secret = header
        || SECRET_SHORT_NAMES.contains(&plain)
        || SECRET_NAMES.iter().any(|part| plain.contains(part));
    if !secret {
        return None;
    }
    let value = match value_start(after) {
        Some(at) => at,
        // `--password hunter2`
        None if word.starts_with("--") => {
            let at = spaces(after, 0);
            if at == 0 || after[at..].starts_with('-') {
                return None;
            }
            at
        }
        None => return None,
    };
    // `PWD=/root` is a folder, as sudo writes it.
    if value == after.len() || (plain == "pwd" && after[value..].starts_with('/')) {
        return None;
    }
    if header {
        let line = after[value..].find(['\n', '\r']);
        return Some((value, line.map_or(after.len(), |at| value + at)));
    }
    Some(value_range(after, value))
}

/// The start of the value after `=`, `:` or `=>`, with the quote that ends the name.
fn value_start(after: &str) -> Option<usize> {
    let quotes = after.find(|c| !matches!(c, '\\' | '"' | '\''))?;
    let sign = spaces(after, quotes);
    let value = after[sign..]
        .find(|c| !matches!(c, '=' | ':' | '>'))
        .unwrap_or(after.len() - sign);
    (value > 0 && !after[sign..].starts_with('>')).then(|| spaces(after, sign + value))
}

/// A value in quotes ends with the same quotes, one without them at the next space.
fn value_range(after: &str, value: usize) -> (usize, usize) {
    let text = &after[value..];
    for quote in ["\\\"", "\"", "'"] {
        if let Some(inside) = text.strip_prefix(quote) {
            let begin = value + quote.len();
            return (begin, begin + quoted_len(inside, quote));
        }
    }
    let end = word_end(after, value);
    // `token: Bearer abc`
    let scheme = after[value..end].to_ascii_lowercase();
    if matches!(scheme.as_str(), "bearer" | "basic" | "token") {
        return (value, word_end(after, spaces(after, end)));
    }
    (value, end)
}

fn quoted_len(inside: &str, quote: &str) -> usize {
    let mut from = 0;
    while let Some(at) = inside[from..].find(quote) {
        let end = from + at;
        let slashes = inside[..end].bytes().rev().take_while(|b| *b == b'\\');
        if slashes.count() % 2 == 0 {
            return end;
        }
        from = end + quote.len();
    }
    inside.len()
}

/// The first place from `at` on that is not a space.
fn spaces(text: &str, at: usize) -> usize {
    text[at..]
        .find(|c: char| !c.is_whitespace())
        .map_or(text.len(), |skip| at + skip)
}

fn word_end(text: &str, at: usize) -> usize {
    text[at..]
        .find(char::is_whitespace)
        .map_or(text.len(), |len| at + len)
}

/// A token and not a word of a sentence, as in "Basic Authentication failed".
fn looks_random(word: &str) -> bool {
    let inside = word.bytes().skip(1);
    word.len() >= 8
        && inside
            .into_iter()
            .any(|b| b.is_ascii_digit() || b == b'=' || b.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::hide_secrets;

    /// Risk: a password or token in a log line leaves the device and is shown to everyone who may
    /// read logs.
    #[test]
    fn secrets_in_log_lines_are_hidden() {
        for (line, clean) in [
            (
                "login password=hunter2 user=bob",
                "login password=[hidden] user=bob",
            ),
            (
                "DB_PASSWORD: 'two words' set",
                "DB_PASSWORD: '[hidden]' set",
            ),
            (
                r#"{"apiKey":"a\"b c","user":"bob"}"#,
                r#"{"apiKey":"[hidden]","user":"bob"}"#,
            ),
            (
                r#"body={\"password\":\"x y\",\"id\":1}"#,
                r#"body={\"password\":\"[hidden]\",\"id\":1}"#,
            ),
            (
                r#""client_secret" => "x y", b"#,
                r#""client_secret" => "[hidden]", b"#,
            ),
            (
                "run --password hunter2 --verbose",
                "run --password [hidden] --verbose",
            ),
            ("run --db-password=hunter2", "run --db-password=[hidden]"),
            ("Authorization: Digest a=1, b=2", "Authorization: [hidden]"),
            (
                "sent Bearer abcDEF123456.x/y+z= ok",
                "sent Bearer [hidden] ok",
            ),
            ("token: Bearer abc.def", "token: [hidden]"),
            (
                "GET /x?access_token=abc&user=bob 401",
                "GET /x?access_token=[hidden] 401",
            ),
            (
                "dial postgres://app:p@ss:w@db:5432/x failed",
                "dial postgres://app:[hidden]@db:5432/x failed",
            ),
            (
                "clone https://ghp_abcdefghijklmnop1234@example.com/r",
                "clone https://[hidden]@example.com/r",
            ),
            ("key ghp_abcdefghijklmnop1234 is old", "key [hidden] is old"),
            (
                "bad key -----BEGIN RSA PRIVATE KEY-----\nMIIE\n-----END RSA PRIVATE KEY----- in x", // gitleaks:allow
                "bad key [hidden] in x",
            ),
            ("-----BEGIN PRIVATE KEY-----\nMIIE", "[hidden]"),
            ("пароль password=ключ é", "пароль password=[hidden] é"),
        ] {
            assert_eq!(hide_secrets(line), clean);
        }
    }

    /// Risk: the cleaning eats what a person needs to find the fault.
    #[test]
    fn other_lines_stay_as_they_are() {
        for line in [
            "Failed password for root from 192.0.2.9 port 22 ssh2",
            "bob : 1 incorrect password attempt ; PWD=/home/bob ; USER=root ; COMMAND=/bin/ls",
            "Basic Authentication failed for user bob",
            "ask-password.service: Main process exited, code=exited, status=1/FAILURE",
            "fetch https://example.com:8443/a@b?x=1 timed out",
            "ssh://git@example.com/repo.git",
            "password:",
            "-----BEGIN CERTIFICATE----- é ✓",
            "",
        ] {
            assert_eq!(hide_secrets(line), line);
        }
    }
}
