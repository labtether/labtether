//! What needs an administrator. macOS asks the person itself, so the app never sees a password.

use std::path::Path;
use std::process::{Command, Stdio};

use labtether_agent_macos_sys::tray;

use crate::system::AdminError;

/// AppleScript's number for "the person closed the question".
const CANCELLED: &str = "-128";
/// The newest lines of both files. The agent writes to the second one.
const READ_LOG: &str = "cd /var/log/labtether && \
    for log in agent.out.log agent.err.log; do tail -n 500 \"$log\" 2>/dev/null; done | tail -n 500";

/// The first argument is the sentence in the question, the others are the program and what it
/// gets. They are never a part of this text: AppleScript quotes each of them for the shell.
const ASK: &str = r#"on run argv
    set typed to ""
    repeat with part in rest of argv
        set typed to typed & quoted form of (contents of part) & " "
    end repeat
    do shell script typed with prompt (item 1 of argv) ADMIN without altering line endings
end run"#;
const ADMIN: &str = "with administrator privileges";

pub fn run(program: &Path, args: &[String]) -> Result<String, AdminError> {
    let (why, is_short) = match args.first().map(String::as_str) {
        Some("configure") => ("LabTether wants to change the settings of the agent.", true),
        Some("restart") => ("LabTether wants to restart the agent.", true),
        _ => (
            "LabTether wants to connect this computer to your Hub.",
            false,
        ),
    };
    let said = ask(ADMIN, why, program, args);
    // The installer takes a while, and the person may be in another app by then.
    if is_short || said == Err(AdminError::Cancelled) {
        tray::come_back();
    }
    said
}

/// The last 500 lines. Only an administrator may read them.
pub fn log() -> Result<Option<String>, AdminError> {
    let why = "LabTether wants to read the log of the agent.";
    let args = ["-c", READ_LOG].map(str::to_owned);
    let lines = ask(ADMIN, why, Path::new("/bin/sh"), &args);
    tray::come_back();
    let lines = lines?;
    if lines.trim().is_empty() {
        return Err(AdminError::Failed("The log is empty.".to_owned()));
    }
    Ok(Some(lines))
}

fn ask(admin: &str, why: &str, program: &Path, args: &[String]) -> Result<String, AdminError> {
    let ended = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(ASK.replace("ADMIN", admin))
        .arg(why)
        .arg(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| AdminError::Failed(error.to_string()))?;
    if ended.status.success() {
        let said = String::from_utf8_lossy(&ended.stdout);
        // `osascript` ends with a line break of its own.
        Ok(said.strip_suffix('\n').unwrap_or(&said).to_owned())
    } else {
        Err(reason(&String::from_utf8_lossy(&ended.stderr)))
    }
}

/// `osascript` writes `12:34: execution error: What the program said. (1)`.
fn reason(said: &str) -> AdminError {
    let said = said.trim();
    let said = said
        .split_once("execution error: ")
        .map_or(said, |(_, rest)| rest);
    let (words, number) = said
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once('('))
        .unwrap_or((said, ""));
    if number == CANCELLED {
        return AdminError::Cancelled;
    }
    let last = words.lines().rfind(|line| !line.trim().is_empty());
    AdminError::Failed(last.unwrap_or("It did not work.").trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: an address or a path with a quote in it runs as a command of root.
    #[test]
    fn what_a_person_types_stays_one_argument() {
        let typed = [
            "https://192.0.2.10:8443/$(id)`id`",
            "a'b\"c\\d",
            "'; id; '",
            "\" & (do shell script \"id\") & \"",
            "-e",
            "two  words\nand a line",
            "",
            "\u{e9}\u{1f600}",
        ]
        .map(str::to_owned);
        let printf = Path::new("/usr/bin/printf");
        let args = [&["%s|".to_owned()], &typed[..]].concat();
        let said = ask("", "Nobody sees this.", printf, &args);
        assert_eq!(said, Ok(format!("{}|", typed.join("|"))));
    }

    /// Risk: the app shows an error after the person closed the question, or hides the sentence
    /// that says what to do.
    #[test]
    fn a_closed_question_is_no_failure() {
        let closed = "0:254: execution error: User canceled. (-128)\n";
        assert_eq!(reason(closed), AdminError::Cancelled);
        let script =
            "echo 'Installed (not yet).' >&2; echo 'The token was used already.' >&2; exit 1";
        let args = ["-c", script].map(str::to_owned);
        let said = ask("", "Nobody sees this.", Path::new("/bin/sh"), &args);
        let wanted = AdminError::Failed("The token was used already.".to_owned());
        assert_eq!(said, Err(wanted));
    }
}
