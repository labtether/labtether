//! The end of a transfer on this computer, read and written off the thread that sends it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tokio::task::spawn_blocking;

use super::transfer::{TransferError, hex};

/// The path of a file on this computer.
pub type LocalFile = PathBuf;

/// The name without its folder.
pub fn local_name(file: &LocalFile) -> String {
    let name = file.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn local(doing: &str, path: &Path, err: &io::Error) -> TransferError {
    let text = err.to_string();
    let text = text.split(" (os error").next().unwrap_or(&text);
    TransferError::Local(format!("Could not {doing} {}: {text}.", path.display()))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, TransferError> + Send + 'static,
) -> Result<T, TransferError> {
    let ended = |_| TransferError::Local("The file could not be read or written.".to_owned());
    spawn_blocking(work).await.map_err(ended)?
}

/// A file that goes to a device, part by part.
pub(super) struct Source {
    file: File,
    path: PathBuf,
    hash: Sha256,
}

impl Source {
    /// Returns the size along with it.
    pub(super) async fn open(path: &LocalFile) -> Result<(Self, u64), TransferError> {
        let path = path.to_owned();
        blocking(move || {
            let failed = |err| local("read", &path, &err);
            let file = File::open(&path).map_err(failed)?;
            let info = file.metadata().map_err(failed)?;
            if !info.is_file() {
                let message = format!("{} is not a file.", path.display());
                return Err(TransferError::Local(message));
            }
            let hash = Sha256::new();
            Ok((Self { file, path, hash }, info.len()))
        })
        .await
    }

    /// The next `bytes` bytes.
    pub(super) async fn read(mut self, bytes: usize) -> Result<(Self, Vec<u8>), TransferError> {
        blocking(move || {
            let mut part = vec![0; bytes];
            self.file
                .read_exact(&mut part)
                .map_err(|err| local("read", &self.path, &err))?;
            self.hash.update(&part);
            Ok((self, part))
        })
        .await
    }

    /// Of all that was read.
    pub(super) fn checksum(self) -> String {
        hex(self.hash)
    }
}

/// A file that comes from a device. It is written beside its place and removed unless it gets
/// its name.
pub(super) struct Target {
    unfinished: Unfinished,
    path: PathBuf,
    hash: Sha256,
}

impl Target {
    pub(super) async fn create(path: &LocalFile) -> Result<Self, TransferError> {
        let path = path.to_owned();
        blocking(move || {
            let unfinished =
                Unfinished::beside(&path).map_err(|err| local("write", &path, &err))?;
            let hash = Sha256::new();
            Ok(Self {
                unfinished,
                path,
                hash,
            })
        })
        .await
    }

    pub(super) async fn write(mut self, part: Vec<u8>) -> Result<Self, TransferError> {
        blocking(move || {
            self.hash.update(&part);
            self.unfinished
                .write(&part)
                .map_err(|err| local("write", &self.path, &err))?;
            Ok(self)
        })
        .await
    }

    /// Of all that was written.
    pub(super) fn checksum(&self) -> String {
        hex(self.hash.clone())
    }

    /// The file is whole and gets its name. It replaces one that has it.
    pub(super) async fn keep(self) -> Result<(), TransferError> {
        blocking(move || {
            self.unfinished
                .keep_as(&self.path)
                .map_err(|err| local("write", &self.path, &err))
        })
        .await
    }
}

struct Unfinished {
    file: Option<File>,
    path: PathBuf,
}

impl Unfinished {
    fn beside(target: &Path) -> io::Result<Self> {
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        for number in 0..100 {
            let path = target.with_file_name(format!("{name}.{number}.part"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    let file = Some(file);
                    return Ok(Self { file, path });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    }

    fn write(&mut self, part: &[u8]) -> io::Result<()> {
        match &mut self.file {
            Some(file) => file.write_all(part),
            None => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
        }
    }

    fn keep_as(mut self, target: &Path) -> io::Result<()> {
        if let Some(file) = self.file.take() {
            file.sync_all()?;
        }
        fs::rename(&self.path, target)
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        // Windows does not remove a file that is open.
        self.file = None;
        let _ = fs::remove_file(&self.path);
    }
}
