//! An update of the agent puts another app in the place of this one while it runs. Then this one
//! goes on as the new app, and nobody has to sign in again for it.
//!
//! In `main`, before `system::only_one()`: [`wait_for_the_earlier_one`]. At the start:
//! [`OwnProgram::running`]. Then every few seconds [`OwnProgram::look`], and quit when it says so.

use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Tells the new app that the earlier one is about to end.
const AFTER_UPDATE: &str = "--after-update";
/// Longer than the earlier app needs to close.
const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Stay,
    /// The new app was started, or this one was removed.
    Quit,
}

pub struct OwnProgram {
    path: PathBuf,
    /// What the file was when the app started.
    mark: Mark,
    /// Windows has no file in this place for a moment while it swaps the programs.
    was_gone: bool,
}

impl OwnProgram {
    /// Call it at the start: later the system may name another path.
    pub fn running() -> io::Result<Self> {
        Self::at(std::env::current_exe()?)
    }

    fn at(path: PathBuf) -> io::Result<Self> {
        Ok(Self {
            mark: mark(&fs::metadata(&path)?),
            path,
            was_gone: false,
        })
    }

    /// On Linux this does not return when there is a new app, because this one turns into it.
    pub fn look(&mut self) -> Next {
        match self.successor() {
            Successor::None => Next::Stay,
            Successor::Gone if !self.was_gone => {
                self.was_gone = true;
                Next::Stay
            }
            Successor::Gone => Next::Quit,
            Successor::At(path) => match start(&path) {
                Ok(()) => Next::Quit,
                Err(error) => {
                    eprintln!("the new app does not start: {error}");
                    Next::Stay
                }
            },
        }
    }

    fn successor(&self) -> Successor {
        if let Some(path) = package::better_than(&self.path) {
            return Successor::At(path);
        }
        match fs::metadata(&self.path) {
            Ok(now) if mark(&now) == self.mark => Successor::None,
            Ok(_) => Successor::At(self.path.clone()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                package::app().map_or(Successor::Gone, Successor::At)
            }
            Err(_) => Successor::None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Successor {
    /// This app is still the right one.
    None,
    At(PathBuf),
    Gone,
}

/// Waits until the app that started this one has ended, so that it does not count as a second
/// one.
pub fn wait_for_the_earlier_one() {
    if !std::env::args().any(|arg| arg == AFTER_UPDATE) {
        return;
    }
    let (ended, is_over) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // The earlier app holds the other end and never writes. It is gone when this closes.
        let _ = io::stdin().read(&mut [0]);
        let _ = ended.send(());
    });
    let _ = is_over.recv_timeout(PATIENCE);
}

fn command(path: &Path) -> Command {
    let mut command = Command::new(path);
    command.arg(crate::IN_BACKGROUND);
    command
}

/// The desktop may end everything that an app of its own leaves behind, so it stays one process.
#[cfg(target_os = "linux")]
fn start(path: &Path) -> io::Result<()> {
    use std::os::unix::process::CommandExt;

    Err(command(path).exec())
}

#[cfg(not(target_os = "linux"))]
fn start(path: &Path) -> io::Result<()> {
    let mut command = command(path);
    command
        .arg(AFTER_UPDATE)
        .stdin(std::process::Stdio::piped());
    // launchd ends the group of an app that it started together with the app.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    // Its input closes when this process ends, and not before.
    std::mem::forget(command.spawn()?);
    Ok(())
}

/// The files of a Linux package never change in an update. The installer puts a copy of the app
/// beside the agent, and that copy is the one to run while it is there.
#[cfg(target_os = "linux")]
mod package {
    use std::path::{Path, PathBuf};

    const FOLDER: &str = "/usr/lib/labtether-agent";
    const NAME: &str = "labtether-agent-app";

    pub fn app() -> Option<PathBuf> {
        Some(Path::new(FOLDER).join(NAME)).filter(|app| app.is_file())
    }

    pub fn better_than(running: &Path) -> Option<PathBuf> {
        if !running.starts_with(FOLDER) {
            return None;
        }
        let beside = crate::system::agent_program()?.with_file_name(NAME);
        beside.is_file().then_some(beside)
    }
}

#[cfg(not(target_os = "linux"))]
mod package {
    use std::path::{Path, PathBuf};

    pub fn app() -> Option<PathBuf> {
        None
    }

    pub fn better_than(_running: &Path) -> Option<PathBuf> {
        None
    }
}

/// Every new file has another number.
#[cfg(unix)]
type Mark = (u64, u64);

#[cfg(unix)]
fn mark(about: &Metadata) -> Mark {
    use std::os::unix::fs::MetadataExt;

    (about.dev(), about.ino())
}

/// The numbers of files are out of reach here. A new file can have the birthday of the one that
/// it replaces, but not its size and the time of its last change, too.
#[cfg(windows)]
type Mark = (u64, u64, u64);

#[cfg(windows)]
fn mark(about: &Metadata) -> Mark {
    use std::os::windows::fs::MetadataExt;

    (
        about.creation_time(),
        about.last_write_time(),
        about.file_size(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: after an update the earlier app runs on until the next sign-in, or the app starts
    /// again and again although nothing changed, or it stays after the agent was removed.
    #[test]
    fn the_app_notices_that_it_was_replaced() {
        let folder = std::env::temp_dir().join(format!("lt-app-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (path, new) = (folder.join("app"), folder.join("new"));
        fs::write(&path, "old").unwrap();
        let mut program = OwnProgram::at(path.clone()).unwrap();
        assert_eq!(program.look(), Next::Stay);
        fs::write(&new, "the new one").unwrap();
        fs::rename(&new, &path).unwrap();
        assert_eq!(program.successor(), Successor::At(path));
        fs::remove_dir_all(&folder).unwrap();
        // The package of this computer, if it has one, would be the next app.
        if package::app().is_none() {
            assert_eq!([program.look(), program.look()], [Next::Stay, Next::Quit]);
        }
    }
}
