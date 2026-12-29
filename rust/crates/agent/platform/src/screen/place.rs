//! Where the helper listens, and which helper belongs to the person at the device.

#[cfg(unix)]
use std::path::{Path, PathBuf};

use super::Obstacle;

/// The helper of the person at the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Helper {
    #[cfg(unix)]
    pub socket: PathBuf,
    /// The program behind the socket has to run as this person.
    #[cfg(unix)]
    pub uid: u32,
    #[cfg(windows)]
    pub pipe: String,
}

/// Finds the helper in the session that has the screen and the keyboard of this device.
#[cfg(target_os = "linux")]
pub fn helper() -> Result<Helper, Obstacle> {
    linux::helper(Path::new("/run"))
}

/// Where the helper of the person who runs it listens. The folder belongs to them alone.
#[cfg(target_os = "linux")]
pub fn own_socket() -> std::io::Result<PathBuf> {
    let uid = rustix::process::getuid().as_raw();
    let folder = linux::folder(Path::new("/run"), uid);
    is_own_folder(&folder, uid)?;
    Ok(folder.join(linux::SOCKET))
}

#[cfg(target_os = "linux")]
mod linux {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    use super::{Helper, Obstacle, Path, PathBuf};

    pub const SOCKET: &str = "labtether-screen.sock";

    pub fn folder(run: &Path, uid: u32) -> PathBuf {
        run.join("user").join(uid.to_string())
    }

    /// logind says who is at the first seat. Without a seat, as in a container or on a machine
    /// that is used from afar only, the one helper that runs is the right one.
    pub fn helper(run: &Path) -> Result<Helper, Obstacle> {
        let seat = read(&run.join("systemd/seats/seat0"));
        match value(&seat, "ACTIVE") {
            Some(session) => {
                let session = read(&run.join("systemd/sessions").join(session));
                // Not the login screen, which runs as a person of its own.
                if value(&session, "CLASS").is_none_or(|class| !class.starts_with("user")) {
                    return Err(Obstacle::Nobody);
                }
                let uid = value(&session, "UID").and_then(|uid| uid.parse().ok());
                find(run, uid.ok_or(Obstacle::Nobody)?).ok_or(Obstacle::NoHelper)
            }
            None => {
                let people = std::fs::read_dir(run.join("user")).ok();
                let names = people.into_iter().flatten().flatten();
                let uids = names.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
                let mut helpers = uids.filter_map(|uid| find(run, uid));
                match (helpers.next(), helpers.next()) {
                    (Some(helper), None) => Ok(helper),
                    (None, _) => Err(Obstacle::Nobody),
                    // Nothing says which of them is meant.
                    (Some(_), Some(_)) => Err(Obstacle::NoHelper),
                }
            }
        }
    }

    fn find(run: &Path, uid: u32) -> Option<Helper> {
        let socket = folder(run, uid).join(SOCKET);
        let about = std::fs::symlink_metadata(&socket).ok()?;
        let is_theirs = about.file_type().is_socket() && about.uid() == uid;
        is_theirs.then_some(Helper { socket, uid })
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn value<'a>(text: &'a str, name: &str) -> Option<&'a str> {
        let mut lines = text.lines().filter_map(|line| line.split_once('='));
        let (_, value) = lines.find(|(key, _)| *key == name)?;
        Some(value).filter(|value| !value.is_empty())
    }
}

/// The person who is signed in on a Mac owns the console. At the login window it is root.
#[cfg(target_os = "macos")]
pub fn helper() -> Result<Helper, Obstacle> {
    use std::os::unix::fs::MetadataExt;

    let console = std::fs::metadata("/dev/console").map_err(|_| Obstacle::Nobody)?;
    let uid = console.uid();
    if uid == 0 {
        return Err(Obstacle::Nobody);
    }
    let socket = folder(uid).join(SOCKET);
    is_own_folder(&folder(uid), uid).map_err(|_| Obstacle::NoHelper)?;
    if !socket.exists() {
        return Err(Obstacle::NoHelper);
    }
    Ok(Helper { socket, uid })
}

#[cfg(target_os = "macos")]
const SOCKET: &str = "screen.sock";

/// Other accounts cannot take the place of a folder in `/tmp`, only be there first.
#[cfg(target_os = "macos")]
fn folder(uid: u32) -> PathBuf {
    PathBuf::from(format!("/private/tmp/com.labtether.screen-{uid}"))
}

#[cfg(target_os = "macos")]
pub fn own_socket() -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;

    let uid = rustix::process::getuid().as_raw();
    let folder = folder(uid);
    match std::fs::DirBuilder::new().mode(0o700).create(&folder) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error),
        _ => is_own_folder(&folder, uid)?,
    }
    Ok(folder.join(SOCKET))
}

/// A folder that only `uid` can enter, besides root.
#[cfg(unix)]
fn is_own_folder(folder: &Path, uid: u32) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let about = std::fs::symlink_metadata(folder)?;
    if about.is_dir() && about.uid() == uid && about.mode() & 0o077 == 0 {
        return Ok(());
    }
    Err(std::io::Error::other(format!(
        "{} is not a folder that belongs to this account alone",
        folder.display()
    )))
}

#[cfg(target_os = "windows")]
const PIPE: &str = r"\\.\pipe\labtether-screen-";

#[cfg(target_os = "windows")]
pub fn helper() -> Result<Helper, Obstacle> {
    use labtether_agent_windows_sys::session;

    let session = session::active()
        .filter(|session| session::has_person(*session))
        .ok_or(Obstacle::Nobody)?;
    Ok(Helper {
        pipe: format!("{PIPE}{session}"),
    })
}

/// The name of the pipe for the helper in this session.
#[cfg(target_os = "windows")]
pub fn own_pipe() -> std::io::Result<String> {
    Ok(format!(
        "{PIPE}{}",
        labtether_agent_windows_sys::session::own()?
    ))
}

/// Whether the program behind an open pipe runs in the session that has the screen.
#[cfg(target_os = "windows")]
pub fn is_helper_pipe(pipe: std::os::windows::io::BorrowedHandle<'_>) -> bool {
    use labtether_agent_windows_sys::session;

    session::of_pipe_server(pipe).is_ok_and(|session| session::active() == Some(session))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;

    fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        std::fs::write(path, text).expect("write");
    }

    /// Risk: the agent shows the login screen, or the screen of a person who is signed in
    /// somewhere behind the one at the device.
    #[test]
    fn only_the_person_at_the_device_shows_their_screen() {
        let own = rustix::process::getuid().as_raw();
        let base = std::env::temp_dir();
        let base = if base.as_os_str().len() > 48 {
            PathBuf::from("/tmp")
        } else {
            base
        };
        let run = base.join(format!("lt-seat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&run);
        std::fs::create_dir_all(linux::folder(&run, own)).expect("folder");
        assert_eq!(linux::helper(&run), Err(Obstacle::Nobody), "no helper runs");

        let socket = linux::folder(&run, own).join(linux::SOCKET);
        let _listener = UnixListener::bind(&socket).expect("listen");
        let found = Ok(Helper { socket, uid: own });
        assert_eq!(linux::helper(&run), found, "no seat");

        let (seat, session) = (
            run.join("systemd/seats/seat0"),
            run.join("systemd/sessions/c1"),
        );
        write(seat, "IS_VTCONSOLE=1\nACTIVE=c1\nACTIVE_UID=1\n");
        write(session.clone(), &format!("UID={own}\nCLASS=greeter\n"));
        assert_eq!(linux::helper(&run), Err(Obstacle::Nobody), "login screen");
        write(session.clone(), &format!("UID={}\nCLASS=user\n", own + 1));
        assert_eq!(linux::helper(&run), Err(Obstacle::NoHelper), "someone else");
        write(session, &format!("UID={own}\nCLASS=user\n"));
        assert_eq!(linux::helper(&run), found);
        std::fs::remove_dir_all(&run).expect("remove");
    }
}
