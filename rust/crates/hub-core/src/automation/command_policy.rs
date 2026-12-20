//! Fail-closed command and argument validation without invoking a shell.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::AutomationError;

const DEFAULT_MAX_COMMAND_LEN: usize = 4096;
const DEFAULT_MAX_ARGS: usize = 64;

const SHELL_METACHARACTERS: &[char] = &[';', '&', '|', '<', '>', '$', '`', '(', ')', '{', '}'];

const DANGEROUS_UNIX_PATHS: &[&str] = &[
    "/etc/passwd",
    "/etc/shadow",
    "/etc/gshadow",
    "/etc/sudoers",
    "/etc/sudoers.d",
    "/proc",
    "/sys",
    "/dev",
    "/boot",
    "/root",
];

const DANGEROUS_SEGMENTS: &[&str] = &[".ssh"];

const COMMAND_INTERPRETERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ash",
    "cmd",
    "powershell",
    "pwsh",
    "osascript",
];

/// Allowlist rule matching parsed argv tokens case-insensitively.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandPolicyRule {
    pub tokens: Vec<String>,
    pub exact: bool,
}

impl CommandPolicyRule {
    /// Matches a leading token sequence for non-interpreter commands.
    /// Interpreter rules always match the full argv to block injected code args.
    pub fn prefix<I, S>(tokens: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            tokens: tokens.into_iter().map(Into::into).collect(),
            exact: false,
        }
    }

    /// Matches the full argv token sequence exactly.
    pub fn exact<I, S>(tokens: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            tokens: tokens.into_iter().map(Into::into).collect(),
            exact: true,
        }
    }

    fn matches(&self, argv: &[String]) -> bool {
        if self.tokens.is_empty() || argv.len() < self.tokens.len() {
            return false;
        }
        let interpreter = is_command_interpreter(&self.tokens[0]);
        if (self.exact || interpreter) && argv.len() != self.tokens.len() {
            return false;
        }
        self.tokens
            .iter()
            .zip(argv.iter())
            .all(|(rule_tok, arg)| rule_tok.eq_ignore_ascii_case(arg))
    }
}

/// A command verified against a [`CommandPolicy`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatedCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl ValidatedCommand {
    /// Returns the full argv vector with program at index 0.
    pub fn to_argv(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(1 + self.args.len());
        out.push(self.program.clone());
        out.extend(self.args.iter().cloned());
        out
    }

    /// Formats argv with single quotes for remote SSH transport.
    pub fn quoted(&self) -> String {
        quote_argv(&self.to_argv())
    }
}

/// Fail-closed policy validating command strings and argument vectors.
///
/// The default policy allows no binaries and denies dangerous paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandPolicy {
    pub allowed_binaries: BTreeSet<String>,
    pub allowed_rules: Vec<CommandPolicyRule>,
    pub allow_dangerous_paths: bool,
    pub max_command_len: usize,
    pub max_args: usize,
}

impl Default for CommandPolicy {
    fn default() -> Self {
        Self {
            allowed_binaries: BTreeSet::new(),
            allowed_rules: Vec::new(),
            allow_dangerous_paths: false,
            max_command_len: DEFAULT_MAX_COMMAND_LEN,
            max_args: DEFAULT_MAX_ARGS,
        }
    }
}

impl CommandPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allow_binary(mut self, binary: impl Into<String>) -> Self {
        let normalized = binary.into().trim().to_ascii_lowercase();
        if !normalized.is_empty() {
            self.allowed_binaries.insert(normalized);
        }
        self
    }

    pub fn allow_rule(mut self, rule: CommandPolicyRule) -> Self {
        self.allowed_rules.push(rule);
        self
    }

    pub fn allow_dangerous_paths(mut self, allow: bool) -> Self {
        self.allow_dangerous_paths = allow;
        self
    }

    pub fn validate_command(&self, raw: &str) -> Result<ValidatedCommand, AutomationError> {
        if raw.len() > self.max_command_len {
            return Err(AutomationError::InvalidCommand(format!(
                "command exceeds {} bytes",
                self.max_command_len
            )));
        }
        let argv = parse_argv(raw)?;
        self.validate_argv(&argv)
    }

    pub fn validate_argv(&self, argv: &[String]) -> Result<ValidatedCommand, AutomationError> {
        let Some(program) = argv.first() else {
            return Err(AutomationError::InvalidCommand(
                "command is required".to_owned(),
            ));
        };
        if program.trim().is_empty() {
            return Err(AutomationError::InvalidCommand(
                "command binary is required".to_owned(),
            ));
        }
        if argv.len().saturating_sub(1) > self.max_args {
            return Err(AutomationError::InvalidCommand(format!(
                "command exceeds {} arguments",
                self.max_args
            )));
        }

        for token in argv {
            check_token_safe(token)?;
            if !self.allow_dangerous_paths && contains_dangerous_path(token) {
                return Err(AutomationError::CommandDenied(format!(
                    "dangerous path rejected: {token}"
                )));
            }
        }

        let rule_match = self.allowed_rules.iter().any(|rule| rule.matches(argv));
        let binary_match = !is_command_interpreter(program) && self.is_binary_allowed(program);
        if !rule_match && !binary_match {
            return Err(AutomationError::CommandDenied(format!(
                "binary not allowed: {program}"
            )));
        }

        Ok(ValidatedCommand {
            program: program.clone(),
            args: argv[1..].to_vec(),
        })
    }

    fn is_binary_allowed(&self, program: &str) -> bool {
        let candidate = program.trim().to_ascii_lowercase();
        let has_path = candidate.contains('/') || candidate.contains('\\');
        if self.allowed_binaries.contains(&candidate) {
            return true;
        }
        if !has_path {
            let stripped = candidate.strip_suffix(".exe").unwrap_or(&candidate);
            return self.allowed_binaries.contains(stripped);
        }
        false
    }
}

/// Parses a structured command string into argv without a shell.
/// Quotes and backslashes group literal text; shell operators are rejected.
pub fn parse_argv(raw: &str) -> Result<Vec<String>, AutomationError> {
    let mut argv = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut token_started = false;

    let flush = |argv: &mut Vec<String>, current: &mut String, started: &mut bool| {
        if *started {
            argv.push(std::mem::take(current));
            *started = false;
        }
    };

    for ch in raw.chars() {
        if escaped {
            if ch.is_control() {
                return Err(AutomationError::InvalidCommand(
                    "control characters are not allowed".to_owned(),
                ));
            }
            current.push(ch);
            token_started = true;
            escaped = false;
            continue;
        }
        if let Some(active_quote) = quote {
            if ch == active_quote {
                quote = None;
                token_started = true;
                continue;
            }
            if ch == '\\' && active_quote == '"' {
                escaped = true;
                continue;
            }
            if ch.is_control() {
                return Err(AutomationError::InvalidCommand(
                    "control characters are not allowed".to_owned(),
                ));
            }
            current.push(ch);
            token_started = true;
            continue;
        }

        match ch {
            '\\' => {
                escaped = true;
                token_started = true;
            }
            '\'' | '"' => {
                quote = Some(ch);
                token_started = true;
            }
            c if c.is_control() && c != '\t' => {
                return Err(AutomationError::InvalidCommand(
                    "control characters are not allowed".to_owned(),
                ));
            }
            c if c.is_whitespace() => flush(&mut argv, &mut current, &mut token_started),
            c if SHELL_METACHARACTERS.contains(&c) => {
                return Err(AutomationError::InvalidCommand(
                    "shell metacharacters are not allowed".to_owned(),
                ));
            }
            other => {
                current.push(other);
                token_started = true;
            }
        }
    }

    if escaped {
        return Err(AutomationError::InvalidCommand(
            "command ends with an incomplete escape".to_owned(),
        ));
    }
    if quote.is_some() {
        return Err(AutomationError::InvalidCommand(
            "command contains an unterminated quote".to_owned(),
        ));
    }
    flush(&mut argv, &mut current, &mut token_started);
    if argv.is_empty() || argv[0].trim().is_empty() {
        return Err(AutomationError::InvalidCommand(
            "command is required".to_owned(),
        ));
    }
    Ok(argv)
}

/// Single-quotes every argv token for safe transmission to a remote shell.
pub fn quote_argv(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| format!("'{}'", arg.replace('\'', "'\"'\"'")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn check_token_safe(token: &str) -> Result<(), AutomationError> {
    if token.chars().any(char::is_control) {
        return Err(AutomationError::InvalidCommand(
            "control characters are not allowed".to_owned(),
        ));
    }
    if token.chars().any(|ch| SHELL_METACHARACTERS.contains(&ch)) {
        return Err(AutomationError::InvalidCommand(
            "shell metacharacters are not allowed".to_owned(),
        ));
    }
    Ok(())
}

fn is_command_interpreter(program: &str) -> bool {
    let lower = program.trim().to_ascii_lowercase();
    let base = lower
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&lower)
        .strip_suffix(".exe")
        .unwrap_or_else(|| lower.rsplit(['/', '\\']).next().unwrap_or(&lower));
    COMMAND_INTERPRETERS.contains(&base)
}

fn contains_dangerous_path(token: &str) -> bool {
    if path_value_is_dangerous(token) {
        return true;
    }
    if let Some((_, rhs)) = token.split_once('=') {
        return path_value_is_dangerous(rhs);
    }
    false
}

fn path_value_is_dangerous(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase().replace('\\', "/");
    if lower.is_empty() {
        return false;
    }
    if lower
        .split('/')
        .any(|seg| seg == ".." || DANGEROUS_SEGMENTS.contains(&seg))
    {
        return true;
    }
    let mut collapsed = String::with_capacity(lower.len());
    let mut prev_slash = false;
    for ch in lower.chars() {
        if ch == '/' {
            if !prev_slash {
                collapsed.push('/');
            }
            prev_slash = true;
        } else {
            collapsed.push(ch);
            prev_slash = false;
        }
    }
    if collapsed.starts_with("c:/windows/system32/config") {
        return true;
    }
    DANGEROUS_UNIX_PATHS.iter().any(|prefix| {
        collapsed == *prefix
            || collapsed
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

#[cfg(test)]
mod tests {
    use super::{CommandPolicy, CommandPolicyRule, quote_argv};
    use crate::automation::AutomationError;

    /// Risk: shell metacharacters or control characters could inject arbitrary commands.
    #[test]
    fn rejects_shell_injection_and_empty_commands() {
        let policy = CommandPolicy::new()
            .allow_binary("echo")
            .allow_binary("cat");
        for bad in [
            "",
            "   ",
            "echo ok; id",
            "echo ok && id",
            "cat file | head",
            "echo $(id)",
            "echo \"$(id)\"",
            "echo `id`",
            "echo ok\nid",
            "echo ok > /tmp/out",
            "echo \"unterminated",
            "echo trailing\\",
        ] {
            assert!(
                matches!(
                    policy.validate_command(bad),
                    Err(AutomationError::InvalidCommand(_))
                ),
                "expected rejection for {bad:?}"
            );
        }
    }

    /// Risk: an empty policy or spoofed binary path could execute unapproved binaries.
    #[test]
    fn fails_closed_and_blocks_spoofed_binary_paths_and_interpreters() {
        let empty = CommandPolicy::new();
        assert!(matches!(
            empty.validate_command("uptime"),
            Err(AutomationError::CommandDenied(_))
        ));

        let policy = CommandPolicy::new()
            .allow_binary("systemctl")
            .allow_binary("bash")
            .allow_rule(CommandPolicyRule::prefix([
                "powershell",
                "-Command",
                "Get-Date",
            ]));

        assert!(policy.validate_command("systemctl status nginx").is_ok());
        assert!(matches!(
            policy.validate_command("/tmp/systemctl status nginx"),
            Err(AutomationError::CommandDenied(_))
        ));
        assert!(matches!(
            policy.validate_command("bash -c id"),
            Err(AutomationError::CommandDenied(_))
        ));
        assert!(matches!(
            policy.validate_command("powershell -Command Get-Date extra"),
            Err(AutomationError::CommandDenied(_))
        ));
        assert!(
            policy
                .validate_command("powershell -Command Get-Date")
                .is_ok()
        );
    }

    /// Risk: traversal or sensitive OS paths could expose credentials or host state.
    #[test]
    fn blocks_dangerous_paths_unless_explicitly_allowed() {
        let strict = CommandPolicy::new().allow_binary("cat");
        for cmd in [
            "cat /etc/shadow",
            "cat /etc//passwd",
            "cat --file=/etc/sudoers",
            "cat ../../etc/hosts",
            "cat /proc/1/environ",
            "cat /home/demo/.ssh/id_ed25519",
        ] {
            assert!(
                matches!(
                    strict.validate_command(cmd),
                    Err(AutomationError::CommandDenied(_))
                ),
                "expected path denial for {cmd:?}"
            );
        }

        let permissive = strict.allow_dangerous_paths(true);
        assert!(permissive.validate_command("cat /etc/passwd").is_ok());
        let quoted = quote_argv(&["grep".to_owned(), "a'b".to_owned()]);
        assert_eq!(quoted, "'grep' 'a'\"'\"'b'");
    }
}
