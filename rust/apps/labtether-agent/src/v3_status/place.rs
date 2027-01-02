//! Where the status file is, and who may change it there: every account at the device reads it,
//! and only an administrator can put something in its place.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use labtether_agent_config::Environment;
use labtether_agent_core::fsutil;
use labtether_agent_platform::own_status::{
    self, FILE_NAME, FILE_SETTING, Liveness, liveness, lock_path,
};

const LOCK_ATTEMPTS: usize = 10;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(10);

/// The place that only the agent can read. Earlier agents used it, and it is there for an agent
/// without the rights to make the other one.
fn private(env: &Environment) -> PathBuf {
    super::state_dir(env).join(FILE_NAME)
}

/// Where the agent of this device writes now.
pub fn to_read(env: &Environment) -> PathBuf {
    if let Some(path) = env.get(FILE_SETTING) {
        return PathBuf::from(path);
    }
    let (place, private) = (own_status::default_path(), private(env));
    if !place.exists() && private.exists() {
        private
    } else {
        place
    }
}

/// Called once by the agent when it starts.
pub fn to_write(env: &Environment) -> PathBuf {
    if let Some(path) = env.get(FILE_SETTING) {
        return PathBuf::from(path);
    }
    let (place, private) = (own_status::default_path(), private(env));
    match place.parent().map(open_to_readers) {
        Some(Ok(())) => {
            // Or `status` would show what an earlier agent wrote.
            for old in [lock_path(&private), private] {
                let _ = fsutil::remove_if_present(&old);
            }
            place
        }
        Some(Err(error)) => {
            log::info!("the agent app cannot show this agent: {error}");
            private
        }
        None => private,
    }
}

fn unsafe_folder(folder: &Path) -> io::Error {
    let text = format!("another account can change {}", folder.display());
    io::Error::new(ErrorKind::PermissionDenied, text)
}

/// The folder above it belongs to root, so nobody else can put a folder or a link here first. If
/// one is there all the same, it has to be a folder of this account that others cannot change.
#[cfg(unix)]
pub(super) fn open_to_readers(folder: &Path) -> io::Result<()> {
    use std::fs::{DirBuilder, Permissions, set_permissions, symlink_metadata};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    const READABLE: u32 = 0o755;
    match DirBuilder::new().mode(READABLE).create(folder) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let found = symlink_metadata(folder)?;
    let is_own = found.uid() == rustix::process::geteuid().as_raw();
    if !found.is_dir() || !is_own || found.mode() & 0o022 != 0 {
        return Err(unsafe_folder(folder));
    }
    if found.mode() & 0o777 != READABLE {
        set_permissions(folder, Permissions::from_mode(READABLE))?;
    }
    Ok(())
}

/// The installer closes the folder above it to every account but administrators, and stops when
/// something in it belongs to another one. So nobody else can be here first, and a new folder is
/// closed until the rights to read are added.
#[cfg(windows)]
pub(super) fn open_to_readers(folder: &Path) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const IS_LINK: u32 = 0x400;
    const NO_WINDOW: u32 = 0x0800_0000;
    /// SYSTEM and administrators may do everything, users may read.
    const RIGHTS: [&str; 5] = [
        "/inheritance:r",
        "/grant:r",
        "*S-1-5-18:(OI)(CI)F",
        "*S-1-5-32-544:(OI)(CI)F",
        "*S-1-5-32-545:(OI)(CI)RX",
    ];
    match std::fs::create_dir(folder) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let found = std::fs::symlink_metadata(folder)?;
    if !found.is_dir() || found.file_attributes() & IS_LINK != 0 {
        return Err(unsafe_folder(folder));
    }
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    // A fixed command with a fixed folder.
    #[allow(clippy::disallowed_methods)]
    let done = Command::new(Path::new(&root).join(r"System32\icacls.exe"))
        .arg(folder)
        .args(RIGHTS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(NO_WINDOW)
        .status()?;
    done.success()
        .then_some(())
        .ok_or_else(|| io::Error::other("Windows did not change the rights of the folder"))
}

/// Takes the lock that shows readers that the agent lives. `None` when another agent has it, or
/// where there are no locks.
///
/// Each agent brings a new file that is locked already. Every account may open the one that is
/// there, and could otherwise keep the next agent from taking it.
pub async fn lock(status: &Path) -> Option<File> {
    for attempt in 0..LOCK_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(LOCK_RETRY_DELAY).await;
        }
        if liveness(status) != Liveness::Running
            && let Ok(lock) = new_lock(status)
        {
            return Some(lock);
        }
    }
    None
}

fn new_lock(status: &Path) -> io::Result<File> {
    let folder = status.parent().unwrap_or(Path::new("."));
    if !folder.exists() {
        std::fs::create_dir_all(folder)?;
    }
    let (new, file) = fsutil::create_temp_file(folder, ".labtether-lock-", fsutil::PUBLIC)?;
    let taken = (|| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(fsutil::PUBLIC))?;
        }
        file.try_lock()?;
        std::fs::rename(&new, lock_path(status))
    })();
    if taken.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    taken.map(|()| file)
}
