//! The program file that the helper runs from. An update of the agent puts another one in its
//! place while the helper runs.

use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub struct Program {
    path: PathBuf,
    /// What the file was when the helper started.
    mark: Mark,
}

impl Program {
    pub fn running() -> io::Result<Self> {
        Self::at(std::env::current_exe()?)
    }

    fn at(path: PathBuf) -> io::Result<Self> {
        Ok(Self {
            mark: mark(&fs::metadata(&path)?),
            path,
        })
    }

    /// Whether another file is in its place now, or none.
    pub fn is_replaced(&self) -> bool {
        match fs::metadata(&self.path) {
            Ok(now) => mark(&now) != self.mark,
            Err(error) => error.kind() == ErrorKind::NotFound,
        }
    }

    /// Goes on as the new program.
    pub fn start_again(&self) -> ExitCode {
        start(&self.path)
    }
}

/// Nothing else starts the helper before the next sign-in, so it turns into the new program.
#[cfg(target_os = "linux")]
fn start(path: &Path) -> ExitCode {
    let error = labtether_agent_security::screen_stream::become_helper(path);
    if error.kind() == ErrorKind::NotFound {
        log::info!("the agent was removed, so the screen helper ends");
        return ExitCode::SUCCESS;
    }
    log::error!("the new screen helper does not start: {error}");
    ExitCode::FAILURE
}

/// launchd starts the helper again, and on Windows its task does.
#[cfg(not(target_os = "linux"))]
fn start(_: &Path) -> ExitCode {
    ExitCode::SUCCESS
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

    /// Risk: after an update the helper goes on with the old program, or starts again and again
    /// although nothing changed.
    #[test]
    fn a_helper_notices_that_its_program_was_replaced() {
        let folder = std::env::temp_dir().join(format!("labtether-program-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("folder");
        let (path, new) = (folder.join("agent"), folder.join("new"));
        fs::write(&path, "old").expect("write");
        let program = Program::at(path.clone()).expect("program");
        assert!(!program.is_replaced());
        fs::write(&new, "the new one").expect("write");
        fs::rename(&new, &path).expect("replace");
        assert!(program.is_replaced());
        fs::remove_dir_all(&folder).expect("remove");
        assert!(program.is_replaced(), "the agent was removed");
    }
}
