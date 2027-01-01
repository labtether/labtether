//! Says in the result of a run why this device refused a command, and which setting allows it.

use labtether_agent_config::command_security::{
    ENV_EXEC_ALLOWED_BINARIES, ENV_EXEC_ALLOWLIST_ACCEPT_RISK, ENV_EXEC_ALLOWLIST_MODE,
    ENV_EXEC_BLOCKED_BINARIES, ENV_SHELL_ALLOWLIST_ACCEPT_RISK, ENV_SHELL_ALLOWLIST_MODE,
    ENV_SHELL_ALLOWLIST_PREFIXES, ENV_SHELL_BLOCKED_SUBSTRINGS,
};
use labtether_agent_security::lists::DEFAULT_SHELL_BLOCKED_TOKENS;
use labtether_agent_security::{
    CommandPolicy, Refusal, normalize_executable_name, parse_command_line,
};

const MAX_PROGRAM_CHARS: usize = 40;
const IN_A_SCRIPT: &str = "Put it in a script on the device, and allow the script.";

/// `file` is where the settings of this agent are.
pub(super) fn explain(
    refusal: &Refusal,
    command: &str,
    policy: &CommandPolicy,
    file: &str,
) -> String {
    let words = parse_command_line(command).unwrap_or_default();
    let program = normalize_executable_name(words.first().map_or("", String::as_str));
    let program: String = program.chars().take(MAX_PROGRAM_CHARS).collect();
    let program_too = matches!(
        policy.validate_exec_binary(&program),
        Err(Refusal::ExecNotAllowlisted(_))
    );
    let program_allowed = format!("{program} to {ENV_EXEC_ALLOWED_BINARIES}");
    let add = |what: String| {
        format!(
            "To allow it, add {what} in {file} on the device and restart the agent. \
             A list there replaces the default list."
        )
    };
    let needs = |mode: &str, risk: &str| {
        format!("{mode}=false in {file} on the device works only together with {risk}=true.")
    };
    match refusal {
        Refusal::NotInAllowlist => {
            let command_allowed = format!("the command to {ENV_SHELL_ALLOWLIST_PREFIXES}");
            add(if program_too {
                format!("{command_allowed} and {program_allowed}")
            } else {
                command_allowed
            })
        }
        Refusal::ExecNotAllowlisted(_) => add(program_allowed),
        Refusal::ExecBlocked(_) => {
            format!("{ENV_EXEC_BLOCKED_BINARIES} in {file} on the device blocks {program}.")
        }
        Refusal::ExecNotFullPath(_) | Refusal::ExecNotPathProgram(..) => format!(
            "The agent starts only programs that it finds by their name. Write {program} \
             without a folder."
        ),
        Refusal::SafetyBlocked => {
            let blocked = |word: &str| {
                let words = words.iter().flat_map(|arg| arg.split_whitespace());
                words.into_iter().any(|arg| arg.eq_ignore_ascii_case(word))
            };
            if DEFAULT_SHELL_BLOCKED_TOKENS
                .iter()
                .any(|word| blocked(word))
            {
                let words = DEFAULT_SHELL_BLOCKED_TOKENS.join(", ");
                format!("These words are always blocked: {words}.")
            } else {
                format!(
                    "It contains a text that is blocked. The list is \
                     {ENV_SHELL_BLOCKED_SUBSTRINGS} in {file} on the device."
                )
            }
        }
        Refusal::ShellAllowlistOffWithoutRisk => {
            needs(ENV_SHELL_ALLOWLIST_MODE, ENV_SHELL_ALLOWLIST_ACCEPT_RISK)
        }
        Refusal::ExecAllowlistOffWithoutRisk(_) => {
            needs(ENV_EXEC_ALLOWLIST_MODE, ENV_EXEC_ALLOWLIST_ACCEPT_RISK)
        }
        Refusal::ControlOperator(operator) => {
            format!("No shell reads the command, so {operator} does not work. {IN_A_SCRIPT}")
        }
        Refusal::Multiline => format!("A command has one line. {IN_A_SCRIPT}"),
        other => sentence(&other.to_string()),
    }
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().into_iter().flat_map(char::to_uppercase);
    first.chain(chars).chain(['.']).collect()
}
