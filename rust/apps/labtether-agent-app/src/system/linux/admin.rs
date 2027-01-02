//! What needs an administrator goes through `pkexec`, so the desktop asks for the password and
//! this app never sees it.

use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use super::super::AdminError;

const PKEXEC: &str = "pkexec";
/// What `pkexec` itself exits with: the person closed the question, or it could not ask.
const DISMISSED: i32 = 126;
const REFUSED: i32 = 127;
/// How `pkexec` begins what it says itself.
const ITS_WORDS: &str = "Error ";
const LOG: [&str; 6] = [
    "-u",
    "labtether-agent-rs",
    "-n",
    "500",
    "--no-pager",
    "--quiet",
];

/// Runs the program as root. `pkexec` must not ask in a terminal that the app was started from,
/// where nobody looks.
pub fn run(program: &Path, args: &[String]) -> Result<String, AdminError> {
    let output = Command::new(PKEXEC)
        .arg("--disable-internal-agent")
        .arg(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            AdminError::Failed(match error.kind() {
                ErrorKind::NotFound => {
                    "pkexec is missing. Install it with the packages of this system.".to_owned()
                }
                _ => error.to_string(),
            })
        })?;
    judge(&output)
}

/// The log of the service. Members of some groups may read it; the others are asked for the
/// password of an administrator.
pub fn log() -> Result<Option<String>, AdminError> {
    let own = Command::new("journalctl")
        .args(LOG)
        .stdin(Stdio::null())
        .output();
    if let Ok(own) = own
        && own.status.success()
        && !own.stdout.is_empty()
    {
        return Ok(Some(text(&own.stdout)));
    }
    let args = LOG.map(str::to_owned);
    let log = run(Path::new("/usr/bin/journalctl"), &args)?;
    if log.is_empty() {
        return Ok(Some("The agent has written nothing yet.".to_owned()));
    }
    Ok(Some(log))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim_end().to_owned()
}

fn judge(output: &Output) -> Result<String, AdminError> {
    if output.status.success() {
        return Ok(text(&output.stdout));
    }
    let said = text(&output.stderr);
    let is_from_pkexec = said.is_empty() || said.starts_with(ITS_WORDS);
    let why = match output.status.code() {
        Some(DISMISSED) if is_from_pkexec => return Err(AdminError::Cancelled),
        Some(REFUSED) if is_from_pkexec => refusal(&said),
        _ => last_line(&said)
            .or_else(|| last_line(&text(&output.stdout)))
            .unwrap_or_else(|| "It did not work, and the program did not say why.".to_owned()),
    };
    Err(AdminError::Failed(why))
}

fn refusal(said: &str) -> String {
    if said.contains("No authentication agent") {
        "This desktop has no window that asks for the password of an administrator. Install a polkit agent."
    } else {
        "This account got no administrator rights."
    }
    .to_owned()
}

fn last_line(said: &str) -> Option<String> {
    said.lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    use super::*;

    fn ended(code: i32, said: &str) -> Result<String, AdminError> {
        judge(&Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: Vec::new(),
            stderr: said.as_bytes().to_vec(),
        })
    }

    /// Risk: the person closes the question and gets an error for it, or the installer fails with
    /// the same number and the app says nothing at all.
    #[test]
    fn only_a_closed_question_is_silent() {
        let closed = "Error executing command as another user: Request dismissed\n";
        assert_eq!(ended(126, closed), Err(AdminError::Cancelled));
        assert_eq!(
            ended(126, "Checking\nThe Hub did not answer.\n\n"),
            Err(AdminError::Failed("The Hub did not answer.".to_owned()))
        );
        let refused = "Error executing command as another user: Not authorized\n\nThis incident has been reported.\n";
        assert!(
            matches!(ended(127, refused), Err(AdminError::Failed(why)) if why.contains("administrator"))
        );
    }
}
