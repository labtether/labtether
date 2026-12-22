//! Makes a new program ready: accepted, downloaded, checked and tried, with the running one
//! kept beside it.

use std::fs::{self, File};
use std::future::Future;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use data_encoding::HEXLOWER;
use labtether_release_trust::{
    AgentFile, System, TrustedKeys, is_newer, parse_version, plain_version, this_arch, verify,
};
use sha2::{Digest, Sha256};

use crate::{Layout, Record, disk, folder, record};

/// Stays free beside the new program, for the record and for the rest of the system.
const SPARE_BYTES: u64 = 32 * 1024 * 1024;
const TRY_LIMIT: Duration = Duration::from_secs(20);
const TRY_POLL: Duration = Duration::from_millis(50);
/// Linux: a process that is just being started can still hold the new file open.
const TEXT_FILE_BUSY: i32 = 26;

/// What was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// Nothing else is accepted when it is set.
    pub version: Option<String>,
    /// The Hub's mark for this attempt.
    pub attempt: String,
    /// Only a person on the device can allow this.
    pub allow_older: bool,
}

/// A release that this device accepts, and its program for this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub file: AgentFile,
}

/// Parts of a download, in order. `None` is the end.
pub trait Chunks {
    fn next(&mut self) -> impl Future<Output = Result<Option<impl AsRef<[u8]>>, String>>;
}

/// Decides about a release from its signed list. Everything that comes from the Hub or from a
/// proxy is checked here against the keys in this program.
pub fn accept_offer(
    manifest: &[u8],
    signature: &[u8],
    keys: &TrustedKeys,
    running: &str,
    wanted: &Wanted,
) -> Result<Offer, String> {
    let release = verify(manifest, signature, keys).map_err(|err| err.to_string())?;
    let version = release.manifest.version().to_owned();
    if let Some(asked) = &wanted.version
        && plain_version(asked) != version
    {
        return Err(format!("The Hub offers {version}, not {asked}."));
    }
    let running = plain_version(running);
    if running == version {
        return Err(format!("This device already has {version}."));
    }
    if !is_newer(&version, running) && !wanted.allow_older {
        return Err(if parse_version(running).is_some() {
            format!(
                "{version} is older than {running}, which this device has. Only a person on the device can go back."
            )
        } else {
            format!("The version {running} of this agent cannot be compared with {version}.")
        });
    }
    let system = System::this().ok_or("There is no agent for this system.")?;
    let file = release
        .manifest
        .file_for(system, this_arch())
        .map_err(|err| err.to_string())?;
    Ok(Offer {
        file: file.clone(),
        version,
    })
}

/// Makes the update ready. Afterwards the agent has to stop, so that its service starts it
/// again with the update step. After an error nothing is left behind.
pub async fn stage(
    layout: &Layout,
    offer: &Offer,
    running: &str,
    attempt: &str,
    download: &mut impl Chunks,
) -> Result<(), String> {
    folder::prepare(layout)?;
    let _lock = lock(layout)?;
    if Record::read(layout).is_some_and(|record| record.is_open()) {
        return Err("An update of this agent is already running.".to_owned());
    }
    record::clean(layout);
    let result = make_ready(layout, offer, running, attempt, download).await;
    if result.is_err() {
        record::clean(layout);
    }
    result
}

/// Forgets an update that is ready, when the agent could not be restarted for it.
pub fn abandon(layout: &Layout) {
    if Record::read(layout).is_some_and(|record| record.is_open() && record.starts == 0)
        && disk::remove(&layout.record()).is_ok()
    {
        record::clean(layout);
    }
}

fn lock(layout: &Layout) -> Result<File, String> {
    let path = layout.folder().join("lock");
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|err| disk::explain(&err, &path))?;
    file.try_lock()
        .map_err(|_| "An update of this agent is already running.".to_owned())?;
    Ok(file)
}

pub(crate) async fn make_ready(
    layout: &Layout,
    offer: &Offer,
    running: &str,
    attempt: &str,
    download: &mut impl Chunks,
) -> Result<(), String> {
    if let Some(free) = disk::free_bytes(layout.folder())
        && free < offer.file.size.saturating_add(SPARE_BYTES)
    {
        return Err(format!(
            "There is not enough free space in {}: {} MB free, {} MB needed.",
            layout.program_folder().display(),
            free / (1024 * 1024),
            (offer.file.size + SPARE_BYTES).div_ceil(1024 * 1024),
        ));
    }
    receive(&layout.part(), &offer.file, download).await?;
    let new = layout.new_program();
    make_runnable(&layout.part())
        .and_then(|()| disk::put_in_place(&layout.part(), &new))
        .map_err(|err| disk::explain(&err, &new))?;
    try_program(&new, &offer.version)?;

    let program = layout.program();
    let old_sha256 = disk::sha256_of(program).map_err(|err| disk::explain(&err, program))?;
    keep_previous(layout, &old_sha256)?;
    let record = Record {
        attempt: attempt.to_owned(),
        program: layout.program_name(),
        from: plain_version(running).to_owned(),
        to: offer.version.clone(),
        old_sha256,
        new_sha256: offer.file.sha256.clone(),
        starts: 0,
        problem: None,
        ended: None,
    };
    // From here on the update step does the rest, also after a power loss.
    record
        .write(layout)
        .map_err(|err| disk::explain(&err, &layout.record()))
}

async fn receive(
    part: &Path,
    expected: &AgentFile,
    download: &mut impl Chunks,
) -> Result<(), String> {
    let explain = |err: std::io::Error| disk::explain(&err, part);
    let mut file = disk::create_private(part).map_err(explain)?;
    let mut hash = Sha256::new();
    let mut size = 0_u64;
    while let Some(chunk) = download.next().await? {
        let chunk = chunk.as_ref();
        size += chunk.len() as u64;
        if size > expected.size {
            return Err("The downloaded agent is larger than the signed one.".to_owned());
        }
        hash.update(chunk);
        file.write_all(chunk).map_err(explain)?;
    }
    if size < expected.size {
        return Err("The download of the agent stopped halfway.".to_owned());
    }
    if HEXLOWER.encode(&hash.finalize()) != expected.sha256 {
        return Err("The downloaded agent is not the signed one.".to_owned());
    }
    file.sync_all().map_err(explain)
}

#[cfg(unix)]
fn make_runnable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_runnable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The running program stays beside the new one. Another name for the same file needs no space.
fn keep_previous(layout: &Layout, sha256: &str) -> Result<(), String> {
    let (program, previous) = (layout.program(), layout.previous());
    let explain = |err: std::io::Error| disk::explain(&err, &previous);
    // Windows does not let a running program go through its other name.
    if cfg!(windows) || fs::hard_link(program, &previous).is_err() {
        disk::copy_program(program, &layout.part()).map_err(explain)?;
        disk::put_in_place(&layout.part(), &previous).map_err(explain)?;
    }
    let kept = disk::sha256_of(&previous).map_err(explain)?;
    (kept == sha256)
        .then_some(())
        .ok_or_else(|| "The agent's program changed during the update. Try again.".to_owned())
}

/// Starts the new program once with `--version`. It then runs on this machine and is the version
/// that the release names.
fn try_program(program: &Path, version: &str) -> Result<(), String> {
    let refused = |why: &str| format!("The new agent does not run on this device: {why}.");
    let deadline = Instant::now() + TRY_LIMIT;
    let mut child = loop {
        match version_command(program).spawn() {
            Ok(child) => break child,
            Err(err) if err.raw_os_error() == Some(TEXT_FILE_BUSY) && Instant::now() < deadline => {
                thread::sleep(TRY_POLL);
            }
            Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                return Err(refused("the system does not allow it"));
            }
            Err(err) => return Err(refused(&err.to_string())),
        }
    };
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(TRY_POLL),
            _ => break None,
        }
    };
    let Some(ended) = ended else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(refused("it did not answer"));
    };
    let mut text = String::new();
    if let Some(out) = child.stdout.take() {
        let _ = out.take(256).read_to_string(&mut text);
    }
    let named = text.trim().rsplit(' ').next().map(plain_version);
    if !ended.success() {
        Err(refused("it stopped with an error"))
    } else if named != Some(version) {
        Err(format!("The new agent does not say that it is {version}."))
    } else {
        Ok(())
    }
}

/// The new program was checked against the signed list before.
#[allow(clippy::disallowed_methods)]
fn version_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    command
}
