//! What needs an administrator. Windows asks the person, and hides from this app what the
//! program says then. So the app starts itself with those rights: that second part, [`errand`],
//! runs the program without a window, listens to it, and passes the last words on through a
//! [`Mailbox`]. It runs nothing but the installed agent and the installer that came with it.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use labtether_agent_platform::windows::windows_default_config_dir;
use labtether_agent_windows_sys::elevated::{
    Elevated, LETTER_BYTES, Mailbox, REFUSED, mailbox_path,
};

use super::{NAME, agent_program, installer, setup_folder, text, windows_program};
use crate::system::AdminError;

/// The first argument of the part with the rights of an administrator. Then come the name of the
/// mailbox, the program and its arguments.
const ERRAND: &str = "--as-administrator";
/// What the agent does for the app.
const AGENT_WORDS: [&str; 2] = ["configure", "restart"];
const INSTALLER_ANSWERS: [&str; 3] = ["-HubUrl", "-TokenFile", "-CaFingerprint"];

/// The program gets a console without a window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The one who reads the letter learns nothing about the writer, who is an administrator.
const SECURITY_ANONYMOUS: u32 = 0;

pub fn run(program: &Path, args: &[String]) -> Result<String, AdminError> {
    let app = std::env::current_exe().map_err(|error| failed(&error))?;
    let mailbox = Mailbox::open(NAME).map_err(|error| failed(&error))?;
    let program = text(program).map_err(AdminError::Failed)?;
    let mut all = vec![ERRAND.to_owned(), mailbox.name().to_owned(), program];
    all.extend_from_slice(args);
    let code = Elevated::start(&app, &all, false)
        .and_then(|started| started.wait())
        .map_err(|error| failed(&error))?;
    let words = mailbox.read();
    if code == 0 {
        Ok(words)
    } else if words.is_empty() {
        Err(AdminError::Failed(format!("It ended with code {code}.")))
    } else {
        Err(AdminError::Failed(words))
    }
}

/// Opens the log in Notepad. Only an administrator may read it.
pub fn log() -> Result<Option<String>, AdminError> {
    let data = std::env::var("ProgramData").ok();
    let log = windows_default_config_dir(data.as_deref()).join("agent.log");
    // Without the rights to look into the folder Windows gives another answer than "not there".
    if matches!(log.try_exists(), Ok(false)) {
        return Err(AdminError::Failed("There is no log yet.".to_owned()));
    }
    let notepad = windows_program("notepad.exe").map_err(AdminError::Failed)?;
    let log = text(&log).map_err(AdminError::Failed)?;
    Elevated::start(&notepad, &[log], true).map_err(|error| failed(&error))?;
    Ok(None)
}

fn failed(error: &std::io::Error) -> AdminError {
    if error.raw_os_error() == Some(REFUSED) {
        return AdminError::Cancelled;
    }
    AdminError::Failed(plain(error))
}

/// The sentence of Windows without the number behind it.
fn plain(error: &std::io::Error) -> String {
    let said = error.to_string();
    match said.rsplit_once(" (os error ") {
        Some((sentence, _)) => sentence.to_owned(),
        None => said,
    }
}

/// The part with the rights of an administrator, with its exit code. `None` in the app itself.
pub fn errand() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != ERRAND {
        return None;
    }
    let args: Option<Vec<String>> = args.map(|arg| arg.into_string().ok()).collect();
    let Some([mailbox, program, args @ ..]) = args.as_deref() else {
        return Some(2);
    };
    let (code, words) = if is_ours(Path::new(program), args) {
        listen(Path::new(program), args)
    } else {
        (1, "This is not a program of LabTether.".to_owned())
    };
    write(mailbox, &words);
    Some(code)
}

/// Otherwise every program could use the good name of this one in the question of Windows.
fn is_ours(program: &Path, args: &[String]) -> bool {
    let is_agent = || {
        let word = args.first().map(String::as_str);
        word.is_some_and(|it| AGENT_WORDS.contains(&it))
            && agent_program().is_some_and(|agent| agent == program)
    };
    let is_installer = || {
        let known = setup_folder().and_then(|folder| installer(&folder).ok());
        known.is_some_and(|(powershell, start)| {
            powershell == program && args.strip_prefix(&start[..]).is_some_and(are_answers)
        })
    };
    is_agent() || is_installer()
}

/// What the form asks for, and nothing else that the installer can do.
fn are_answers(args: &[String]) -> bool {
    args.chunks(2).all(|pair| match pair {
        [name, answer] => INSTALLER_ANSWERS.contains(&name.as_str()) && !answer.starts_with('-'),
        _ => false,
    })
}

fn listen(program: &Path, args: &[String]) -> (i32, String) {
    let modules = match windows_program(r"WindowsPowerShell\v1.0\Modules") {
        Ok(modules) => modules,
        Err(error) => return (1, error),
    };
    let ended = Command::new(program)
        .args(args)
        .current_dir(
            program
                .parent()
                .map_or(PathBuf::from(r"C:\"), Path::to_owned),
        )
        // PowerShell would also load modules from a folder of the person, with these rights.
        .env("PSModulePath", modules)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let ended = match ended {
        Ok(ended) => ended,
        Err(error) => return (1, plain(&error)),
    };
    let said = String::from_utf8_lossy(&ended.stdout);
    if ended.status.success() {
        return (0, said.trim().to_owned());
    }
    let complaint = String::from_utf8_lossy(&ended.stderr);
    let last = last_words(&complaint).or_else(|| last_words(&said));
    (ended.status.code().unwrap_or(1), last.unwrap_or_default())
}

/// The sentence for the person: the last line, or the words of an error of PowerShell, which
/// come first, cut into lines, with the place in the script behind them:
///
/// ```text
/// The checksum does not match. Nothing was
/// installed.
/// At C:\Program Files\LabTether\setup\install-agent.ps1:424 char:9
/// +         throw "The checksum ...
/// +         ~~~~~~~~~~~~~~~~~~~~
/// ```
fn last_words(said: &str) -> Option<String> {
    let lines: Vec<&str> = said.lines().map(str::trim).collect();
    let Some(code) = lines.iter().position(|line| line.starts_with("+ ")) else {
        let last = lines.iter().rev().find(|line| !line.is_empty())?;
        return Some((*last).to_owned());
    };
    // The place is one line, or more when the path is long.
    let place = lines[..code]
        .iter()
        .rposition(|line| line.contains(".ps1:"));
    let words = lines[..place.unwrap_or(code)].join(" ");
    let words = words.trim();
    (!words.is_empty()).then(|| words.to_owned())
}

fn write(mailbox: &str, words: &str) {
    let Some(path) = mailbox_path(NAME, mailbox) else {
        return;
    };
    let mut start = words.len().saturating_sub(LETTER_BYTES);
    while !words.is_char_boundary(start) {
        start += 1;
    }
    let letter = OpenOptions::new()
        .write(true)
        .security_qos_flags(SECURITY_ANONYMOUS)
        .open(path);
    // Nobody is left to hear about it when this fails.
    if let Ok(mut letter) = letter {
        let _ = letter.write_all(&words.as_bytes()[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: after a failed installation the person reads "FullyQualifiedErrorId" in place of
    /// the reason. The text is what Windows PowerShell 5.1 wrote.
    #[test]
    fn the_reason_is_found_in_an_error_of_powershell() {
        let said = "The agent is installed but not connected. It keeps trying. Log: Get-Content -Tail 50 \r\n\
            'C:\\ProgramData\\LabTether\\agent.log'\r\n\
            At C:\\Program Files\\LabTether\\setup\\install-agent.ps1:475 \r\nchar:5\r\n\
            +     throw \"The agent is installed but not connected. It keeps trying. ...\r\n\
            +     ~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~\r\n    \
            + CategoryInfo          : OperationStopped: (:String) [], RuntimeException\r\n    \
            + FullyQualifiedErrorId : The agent is installed but not connected.\r\n \r\n";
        let words = "The agent is installed but not connected. It keeps trying. \
            Log: Get-Content -Tail 50 'C:\\ProgramData\\LabTether\\agent.log'";
        assert_eq!(last_words(said).as_deref(), Some(words));
        let agent = "configuring\nThe service did not start.\n\n";
        assert_eq!(
            last_words(agent).as_deref(),
            Some("The service did not start.")
        );
        assert_eq!(last_words(" \r\n"), None);
    }

    /// Risk: another program uses this one to get a question of Windows with the name of
    /// LabTether for something else.
    #[test]
    fn only_our_own_programs_are_run() {
        let Ok((powershell, start)) = installer(Path::new(r"C:\elsewhere\setup")) else {
            panic!("Windows has PowerShell");
        };
        assert!(!is_ours(&powershell, &start));
        assert!(!is_ours(
            &powershell,
            &["-Command".to_owned(), "calc".to_owned()]
        ));
        assert!(!is_ours(
            Path::new(r"C:\Windows\System32\cmd.exe"),
            &["restart".to_owned()]
        ));
        let (powershell, mut args) = installer(&setup_folder().unwrap()).unwrap();
        args.extend(["-HubUrl", "https://192.0.2.10:8443"].map(str::to_owned));
        assert!(is_ours(&powershell, &args));
        args.push("-Uninstall".to_owned());
        assert!(!is_ours(&powershell, &args));
    }
}
