//! Files on their way to or from the Hub, one thread for each.
//!
//! An upload is written beside its target under a temporary name. It takes the target's name
//! only when all of it is there and its checksum is the one the Hub sent; in every other case
//! the temporary file is removed.

use std::collections::HashMap;
use std::fs::File;
#[cfg(unix)]
use std::fs::Permissions;
use std::io::{ErrorKind, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, fchown};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use labtether_agent_core::v3_loop::FileReplies;
use labtether_agent_platform::scoped_fs::{FileStat, ScopedRoot};
use labtether_protocol::{
    FileAnswer, FileFailure, FileFailureCode as Code, FileRequest, MAX_FILE_PART_BYTES,
    MAX_FILE_TRANSFER_IDLE_SECS, MAX_FILE_TRANSFERS,
};
use sha2::{Digest, Sha256};

use super::words::{self, bad_request, io_failure};
use super::{HubFiles, regular_file};
use crate::files::FileManager;
use crate::files::scope::{ScopedPath, join_clean, path_dir};
use crate::files::upload::{MAX_FILE_SIZE, create_temp_in_root};

/// Requests of one transfer that wait for its disk.
const WAITING_REQUESTS: usize = 32;
const MAX_ID_BYTES: usize = 64;

struct Job {
    request_id: String,
    request: FileRequest,
    replies: FileReplies,
}

type Table = HashMap<String, SyncSender<Job>>;

#[derive(Default)]
pub(super) struct Transfers {
    open: Arc<Mutex<Table>>,
}

impl Transfers {
    /// Hands a request to the thread of its transfer, which answers it.
    pub(super) fn handle(
        &self,
        files: &HubFiles,
        id: &str,
        request_id: String,
        request: FileRequest,
        replies: &FileReplies,
    ) {
        let opens = matches!(
            request,
            FileRequest::OpenRead { .. } | FileRequest::OpenWrite { .. }
        );
        let mut open = lock(&self.open);
        if opens && let Err(failure) = self.start(&mut open, files, id) {
            return replies.refuse(request_id, failure);
        }
        let Some(jobs) = open.get(id) else {
            return replies.refuse(request_id, ended());
        };
        let job = Job {
            request_id,
            request,
            replies: replies.clone(),
        };
        let (job, failure) = match jobs.try_send(job) {
            Ok(()) => return,
            Err(TrySendError::Full(job)) => (
                job,
                FileFailure::new(Code::Busy, "The disk of this device is too slow."),
            ),
            Err(TrySendError::Disconnected(job)) => (job, ended()),
        };
        replies.refuse(job.request_id, failure);
    }

    /// Ends every transfer. Each thread removes what it left unfinished.
    pub(super) fn close_all(&self) {
        lock(&self.open).clear();
    }

    pub(super) fn are_open(&self) -> bool {
        !lock(&self.open).is_empty()
    }

    fn start(&self, open: &mut Table, files: &HubFiles, id: &str) -> Result<(), FileFailure> {
        if id.is_empty() || id.len() > MAX_ID_BYTES || open.contains_key(id) {
            return Err(bad_request("This transfer cannot be opened."));
        }
        let busy = || {
            FileFailure::new(
                Code::Busy,
                format!("This device already sends or receives {MAX_FILE_TRANSFERS} files."),
            )
        };
        if open.len() >= MAX_FILE_TRANSFERS {
            return Err(busy());
        }
        let (sender, jobs) = sync_channel(WAITING_REQUESTS);
        let worker = Worker {
            id: id.to_owned(),
            files: files.clone(),
            open: Arc::clone(&self.open),
            state: State::New,
        };
        std::thread::Builder::new()
            .name("file-transfer".to_owned())
            .spawn(move || worker.run(&jobs))
            .map_err(|_| busy())?;
        open.insert(id.to_owned(), sender);
        Ok(())
    }
}

fn lock(open: &Mutex<Table>) -> MutexGuard<'_, Table> {
    open.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ended() -> FileFailure {
    FileFailure::new(Code::Changed, "This transfer has ended.")
}

struct Worker {
    id: String,
    files: HubFiles,
    open: Arc<Mutex<Table>>,
    state: State,
}

enum State {
    New,
    Reading(Reading),
    Writing(Box<Writing>),
    /// Every later request gets the same answer until the Hub closes the transfer.
    Failed(FileFailure),
}

impl Worker {
    fn run(mut self, jobs: &Receiver<Job>) {
        while let Some(job) = self.next(jobs) {
            if job.replies.is_closed() {
                break;
            }
            let last = matches!(
                job.request,
                FileRequest::Finish { .. } | FileRequest::Close { .. }
            );
            let answer = self.carry_out(job.request);
            if last {
                self.state = State::New;
                lock(&self.open).remove(&self.id);
            }
            if !job.replies.send(&job.request_id, answer) || last {
                break;
            }
        }
    }

    /// The next request, or `None` when the connection is gone or nothing came for a while.
    fn next(&self, jobs: &Receiver<Job>) -> Option<Job> {
        match jobs.recv_timeout(Duration::from_secs(MAX_FILE_TRANSFER_IDLE_SECS)) {
            Ok(job) => Some(job),
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => {
                let mut open = lock(&self.open);
                let late = jobs.try_recv().ok();
                if late.is_none() {
                    log::info!("file transfer {} ended: no request came", self.id);
                    open.remove(&self.id);
                }
                late
            }
        }
    }

    fn carry_out(&mut self, request: FileRequest) -> FileAnswer {
        let done = match (&mut self.state, request) {
            (State::Failed(failure), _) => Err(failure.clone()),
            (State::New, FileRequest::OpenRead { path, .. }) => {
                self.files.open(&path).and_then(|target| {
                    let reading = Reading::open(&target)?;
                    let opened = reading.opened();
                    self.state = State::Reading(reading);
                    Ok(opened)
                })
            }
            (
                State::New,
                FileRequest::OpenWrite {
                    path,
                    size,
                    overwrite,
                    ..
                },
            ) => self.files.open(&path).and_then(|target| {
                log::info!("the Hub sends {} ({size} bytes)", target.display);
                let manager = self.files.manager.clone();
                let writing = Writing::open(manager, target, size, overwrite)?;
                self.state = State::Writing(Box::new(writing));
                Ok(FileAnswer::Done)
            }),
            (State::Reading(reading), FileRequest::Read { offset, length, .. }) => {
                reading.read(offset, length)
            }
            (State::Reading(reading), FileRequest::Finish { .. }) => reading.finish(),
            (State::Writing(writing), FileRequest::Write { offset, data, .. }) => {
                writing.write(offset, &data)
            }
            (State::Writing(writing), FileRequest::Finish { sha256, .. }) => {
                writing.finish(sha256.as_deref())
            }
            (_, FileRequest::Close { .. }) => Ok(FileAnswer::Done),
            _ => Err(bad_request("This transfer does not do that.")),
        };
        done.unwrap_or_else(|failure| {
            // Dropping what was there removes an unfinished upload at once.
            self.state = State::Failed(failure.clone());
            FileAnswer::Failed(failure)
        })
    }
}

/// A file on its way to the Hub. It is as long as it was when it was opened, so a log that
/// grows meanwhile is sent up to there.
struct Reading {
    file: File,
    path: String,
    base: String,
    size: u64,
    modified: i64,
    position: u64,
    hash: Sha256,
}

impl Reading {
    fn open(target: &ScopedPath) -> Result<Self, FileFailure> {
        let (file, info) = regular_file(target)?;
        if info.size > MAX_FILE_SIZE {
            return Err(too_large(&target.display));
        }
        Ok(Self {
            file,
            path: target.display.clone(),
            base: target.base.clone(),
            size: info.size.cast_unsigned(),
            modified: info.mtime_sec,
            position: 0,
            hash: Sha256::new(),
        })
    }

    fn opened(&self) -> FileAnswer {
        FileAnswer::Opened {
            size: self.size,
            modified: self.modified,
        }
    }

    fn read(&mut self, offset: u64, length: usize) -> Result<FileAnswer, FileFailure> {
        if offset != self.position {
            return Err(out_of_order());
        }
        let left = usize::try_from(self.size - self.position).unwrap_or(usize::MAX);
        let mut part = vec![0; length.min(MAX_FILE_PART_BYTES).min(left)];
        self.file
            .read_exact(&mut part)
            .map_err(|err| match err.kind() {
                ErrorKind::UnexpectedEof => FileFailure::new(
                    Code::Changed,
                    format!("{} became shorter while it was read.", self.path),
                ),
                _ => io_failure(&err, words::OPEN, &self.path, &self.base),
            })?;
        self.position += part.len() as u64;
        self.hash.update(&part);
        Ok(FileAnswer::Data {
            data: BASE64.encode(&part),
        })
    }

    fn finish(&mut self) -> Result<FileAnswer, FileFailure> {
        if self.position != self.size {
            return Err(out_of_order());
        }
        Ok(FileAnswer::Finished {
            size: self.size,
            sha256: HEXLOWER.encode(&self.hash.finalize_reset()),
        })
    }
}

/// Who a finished file belongs to and what others may do with it.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone, Copy)]
struct Owner {
    uid: u32,
    gid: u32,
    mode: u32,
}

/// A file on its way from the Hub.
struct Writing {
    manager: FileManager,
    root: ScopedRoot,
    file: Option<File>,
    path: String,
    base: String,
    rel: String,
    temp_path: String,
    temp_rel: String,
    #[cfg_attr(not(unix), allow(dead_code))]
    owner: Owner,
    size: u64,
    written: u64,
    overwrite: bool,
    hash: Sha256,
    in_place: bool,
}

impl Writing {
    fn open(
        manager: FileManager,
        target: ScopedPath,
        size: u64,
        overwrite: bool,
    ) -> Result<Self, FileFailure> {
        let ScopedPath {
            root,
            base,
            rel,
            display: path,
        } = target;
        if size > MAX_FILE_SIZE.cast_unsigned() {
            return Err(too_large(&path));
        }
        if rel == "." {
            return Err(words::exists(&path));
        }
        let folder_rel = path_dir(&rel);
        let failed = |err, at: &str| io_failure(&err, words::CHANGE, at, &base);
        let folder = root
            .stat(&folder_rel)
            .map_err(|err| failed(err, &path_dir(&path)))?;
        let owner = match root.lstat(&rel) {
            Ok(old) if old.is_regular() && overwrite => owner_of(&old, old.perm()),
            Ok(_) => return Err(words::exists(&path)),
            // A new file is never open to more people than its folder.
            Err(err) if err.kind() == ErrorKind::NotFound => {
                owner_of(&folder, (folder.perm() & 0o644) | 0o600)
            }
            Err(err) => return Err(failed(err, &path)),
        };
        let (file, temp_rel) =
            create_temp_in_root(&root, &folder_rel).map_err(|err| failed(err, &path))?;
        let temp_path = join_clean(&base, &temp_rel);
        manager.inner.records.record(&temp_path);
        Ok(Self {
            manager,
            root,
            file: Some(file),
            path,
            base,
            rel,
            temp_path,
            temp_rel,
            owner,
            size,
            written: 0,
            overwrite,
            hash: Sha256::new(),
            in_place: false,
        })
    }

    fn write(&mut self, offset: u64, data: &str) -> Result<FileAnswer, FileFailure> {
        let part = BASE64
            .decode(data.as_bytes())
            .map_err(|_| bad_request("A part of the file could not be read."))?;
        let after = offset + part.len() as u64;
        if offset != self.written || part.len() > MAX_FILE_PART_BYTES || after > self.size {
            return Err(out_of_order());
        }
        let Some(file) = self.file.as_mut() else {
            return Err(ended());
        };
        file.write_all(&part).map_err(|err| self.failure(&err))?;
        self.hash.update(&part);
        self.written = after;
        Ok(FileAnswer::Done)
    }

    fn finish(&mut self, sha256: Option<&str>) -> Result<FileAnswer, FileFailure> {
        let found = HEXLOWER.encode(&self.hash.finalize_reset());
        if self.written != self.size || sha256 != Some(found.as_str()) {
            return Err(FileFailure::new(
                Code::Changed,
                format!("{} did not arrive whole and was not saved.", self.path),
            ));
        }
        let Some(file) = self.file.take() else {
            return Err(ended());
        };
        #[cfg(unix)]
        {
            // An agent that is not root cannot give files away; then they stay its own.
            let _ = fchown(&file, Some(self.owner.uid), Some(self.owner.gid));
            file.set_permissions(Permissions::from_mode(self.owner.mode))
                .map_err(|err| self.failure(&err))?;
        }
        file.sync_all().map_err(|err| self.failure(&err))?;
        // Close the handle before renaming so Windows does not fail with sharing violation.
        drop(file);
        let renamed = if self.overwrite {
            self.root.rename(&self.temp_rel, &self.rel)
        } else {
            self.root.rename_new(&self.temp_rel, &self.rel)
        };
        renamed.map_err(|err| self.failure(&err))?;
        self.in_place = true;
        self.manager.inner.records.forget(&self.temp_path);
        Ok(FileAnswer::Finished {
            size: self.size,
            sha256: found,
        })
    }

    fn failure(&self, err: &std::io::Error) -> FileFailure {
        io_failure(err, words::CHANGE, &self.path, &self.base)
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        self.file.take();
        if self.in_place {
            return;
        }
        match self.root.remove(&self.temp_rel) {
            Err(err) if err.kind() != ErrorKind::NotFound => {
                log::warn!("cannot remove the unfinished {}: {err}", self.temp_path);
            }
            _ => self.manager.inner.records.forget(&self.temp_path),
        }
    }
}

fn owner_of(info: &FileStat, mode: u32) -> Owner {
    Owner {
        uid: info.uid,
        gid: info.gid,
        mode,
    }
}

fn out_of_order() -> FileFailure {
    bad_request("The parts of the file came in the wrong order.")
}

fn too_large(path: &str) -> FileFailure {
    let limit = MAX_FILE_SIZE / (1024 * 1024);
    FileFailure::new(
        Code::TooLarge,
        format!("{path} is too large. The limit is {limit} MB."),
    )
}
