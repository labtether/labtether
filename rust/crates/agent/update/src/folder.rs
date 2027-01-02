//! The rules of the installers for the program's folder: the agent runs with all rights, so no
//! other account may be able to swap its program or a folder above it.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use crate::{Layout, disk};

/// Checks the program and every folder above it, then makes the private folder for updates.
pub fn prepare(layout: &Layout) -> Result<(), String> {
    system::check(layout)?;
    let folder = layout.folder();
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match builder.create(folder) {
        Ok(()) => return disk::flush_folder(folder).map_err(|err| disk::explain(&err, folder)),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(err) => return Err(disk::explain(&err, folder)),
    }
    // Links are not followed here.
    let is_private =
        fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir() && system::is_private(&meta));
    is_private.then_some(()).ok_or_else(|| {
        format!(
            "Other accounts can change {}. Delete it and try again.",
            folder.display()
        )
    })
}

fn others_can_change(path: &Path) -> String {
    format!(
        "Other accounts can change {}, and the agent runs with all rights. Run the installer again.",
        path.display()
    )
}

#[cfg(unix)]
mod system {
    use std::fs::Metadata;
    use std::os::unix::fs::MetadataExt;

    use super::{Layout, fs, others_can_change};

    pub fn check(layout: &Layout) -> Result<(), String> {
        let account = rustix::process::geteuid().as_raw();
        // The app of macOS is where administrators put their apps. It never runs with the
        // rights of the agent.
        let has_app = layout.has_app() && !layout.app_is_bundle();
        let others = [
            layout.has_helper().then(|| layout.helper()),
            has_app.then(|| layout.app()),
        ];
        let others = others.iter().flatten().map(std::path::PathBuf::as_path);
        for path in layout.program().ancestors().chain(others) {
            let meta = fs::metadata(path)
                .map_err(|_| format!("The agent cannot read {}.", path.display()))?;
            if !is_closed(&meta, account) {
                return Err(others_can_change(path));
            }
        }
        Ok(())
    }

    pub fn is_private(meta: &Metadata) -> bool {
        meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o022 == 0
    }

    fn is_closed(meta: &Metadata, account: u32) -> bool {
        is_closed_for((meta.uid(), meta.gid(), meta.mode()), account)
    }

    /// `account` is the one the agent runs as, which is root with every installer.
    pub fn is_closed_for((owner, group, mode): (u32, u32, u32), account: u32) -> bool {
        // Members of Debian's group staff (50) count as root there.
        let group_is_root = group == 0 || (cfg!(target_os = "linux") && group == 50);
        // In a folder like /tmp only the owner of an entry can move it away.
        (owner == 0 || owner == account)
            && mode & 0o002 == 0
            && (mode & 0o020 == 0 || group_is_root)
    }
}

#[cfg(unix)]
#[cfg(test)]
pub use system::is_closed_for;

#[cfg(windows)]
mod system {
    use std::fs::Metadata;
    use std::path::Path;
    use std::process::{Command, Stdio};

    use data_encoding::BASE64;

    use super::{Layout, others_can_change};
    use crate::start::plain;

    /// The checks of `install-agent.ps1`. It prints the first folder that is open to others.
    const SCRIPT: &str = include_str!("folder_check.ps1");

    pub fn check(layout: &Layout) -> Result<(), String> {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let shell = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let script: Vec<u8> = SCRIPT.encode_utf16().flat_map(u16::to_le_bytes).collect();
        // A fixed script. The folder is passed beside it and never read as a command.
        #[allow(clippy::disallowed_methods)]
        let output = Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-EncodedCommand"])
            .arg(BASE64.encode(&script))
            .env("LABTETHER_CHECK_PROGRAM", plain(layout.program()).as_ref())
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|_| "Windows PowerShell did not start.".to_owned())?;
        match (output.status.success(), output.stdout.trim_ascii()) {
            (true, b"closed") => Ok(()),
            (true, open) if !open.is_empty() => {
                let open = String::from_utf8_lossy(open);
                Err(others_can_change(Path::new(open.as_ref())))
            }
            _ => Err("The rights of the program's folder could not be read.".to_owned()),
        }
    }

    /// It is inside the program's folder, passes on that folder's rights and was checked there.
    pub fn is_private(_meta: &Metadata) -> bool {
        true
    }
}
