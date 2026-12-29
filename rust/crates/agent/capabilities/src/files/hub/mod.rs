//! The files of this device for a v3 Hub.
//!
//! The same rules as for the older protocol hold: every path is opened beneath the folder that
//! `files_root_mode` allows, and the kernel refuses `..` and links that lead out of it.

mod transfer;
mod words;

#[cfg(all(test, unix))]
mod tests;

use std::fs::File;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use data_encoding::BASE64;
use labtether_agent_config::Settings;
use labtether_agent_core::v3_loop::{FileReplies, V3FileService};
use labtether_agent_platform::scoped_fs::{FileStat, ScopedDir, ScopedRoot};
use labtether_protocol::{
    DeviceFile, DeviceFileKind, FileAnswer, FileFailure, FileFailureCode as Code, FileList,
    FileRequest, MAX_FILE_PART_BYTES, MAX_FILE_PATH_BYTES, MAX_LISTED_FILES,
};

use self::transfer::Transfers;
use self::words::{CHANGE, OPEN, bad_request, copy_failure, exists, io_failure, outside};
use super::FileManager;
use super::copy::{DEFAULT_COPY_LIMITS, copy_path_recursive};
use super::scope::{ScopedPath, join_clean, path_dir, path_within_base_dir};
use super::search::{NameSearch, search_names, validate_glob};

/// Requests besides transfers that run at the same time; more are refused.
const MAX_RUNNING: usize = 8;
const READ_BATCH: usize = 256;
/// Below the connection's limit for one frame, with room for one more long name.
const LIST_PART_BYTES: usize = 128 * 1024;
/// The Hub sends a list in one answer, which its clients do not read past 4 MB.
const MAX_LIST_BYTES: usize = 3 * 1024 * 1024;
const MAX_FOUND: usize = 500;
const MAX_SEARCH_BYTES: usize = 200;
/// Each `*` multiplies the ways in which a name can match.
const MAX_STARS: usize = 4;

/// Answers what a v3 Hub asks about files.
#[derive(Clone)]
pub struct HubFiles {
    manager: FileManager,
    running: Arc<AtomicUsize>,
    transfers: Arc<Transfers>,
}

impl HubFiles {
    pub fn new(settings: &Settings) -> Self {
        let state_dir = Some(settings.state_dir());
        Self::with_manager(FileManager::new(&settings.files_root_mode, state_dir))
    }

    fn with_manager(manager: FileManager) -> Self {
        Self {
            manager,
            running: Arc::default(),
            transfers: Arc::default(),
        }
    }

    /// Opens the folder this device offers and finds `path` in it.
    fn open(&self, path: &str) -> Result<ScopedPath, FileFailure> {
        if path.len() > MAX_FILE_PATH_BYTES {
            return Err(bad_request("The path is too long."));
        }
        if path.contains('\0') {
            return Err(bad_request("The path holds a character that no path has."));
        }
        let scope = self.manager.scope();
        let display = scope.expand(path).map_err(bad_request)?;
        if scope.root_for(&display).is_none() {
            return Err(outside(&display, &scope.base));
        }
        scope
            .open(path)
            .map_err(|text| FileFailure::new(Code::Failed, format!("{display}: {text}.")))
    }

    fn carry_out(
        &self,
        request: FileRequest,
        part: &dyn Fn(FileAnswer) -> bool,
        gone: &dyn Fn() -> bool,
    ) -> Result<FileAnswer, FileFailure> {
        match request {
            FileRequest::List { path, show_hidden } => {
                list(&self.open(&path)?, show_hidden, part).map(FileAnswer::Files)
            }
            FileRequest::Search {
                path,
                text,
                show_hidden,
            } => search(&self.open(&path)?, &text, show_hidden, part).map(FileAnswer::Files),
            FileRequest::Peek { path, length } => peek(&self.open(&path)?, length),
            FileRequest::MakeFolder { path } => make_folder(&self.open(&path)?),
            FileRequest::Rename { from, to } => rename(&self.open(&from)?, &self.open(&to)?),
            FileRequest::Copy { from, to } => copy(&self.open(&from)?, &self.open(&to)?, gone),
            FileRequest::Delete { path } => delete(&self.open(&path)?),
            _ => Err(bad_request("This request belongs to a transfer.")),
        }
    }
}

impl V3FileService for HubFiles {
    fn handle(&self, request_id: String, request: FileRequest, replies: &FileReplies) {
        if let FileRequest::OpenRead { transfer, .. }
        | FileRequest::Read { transfer, .. }
        | FileRequest::OpenWrite { transfer, .. }
        | FileRequest::Write { transfer, .. }
        | FileRequest::Finish { transfer, .. }
        | FileRequest::Close { transfer } = &request
        {
            let id = transfer.clone();
            self.transfers
                .handle(self, &id, request_id, request, replies);
            return;
        }
        if self.running.fetch_add(1, Ordering::Relaxed) >= MAX_RUNNING {
            self.running.fetch_sub(1, Ordering::Relaxed);
            let message = "This device is busy with other files.";
            return replies.refuse(request_id, FileFailure::new(Code::Busy, message));
        }
        let (files, replies) = (self.clone(), replies.clone());
        tokio::task::spawn_blocking(move || {
            let part = |answer| replies.send_part(&request_id, answer);
            let answer = files
                .carry_out(request, &part, &|| replies.is_closed())
                .unwrap_or_else(FileAnswer::Failed);
            files.running.fetch_sub(1, Ordering::Relaxed);
            replies.send(&request_id, answer);
        });
    }

    fn disconnected(&self) {
        self.transfers.close_all();
    }

    fn is_busy(&self) -> bool {
        self.running.load(Ordering::Relaxed) > 0 || self.transfers.are_open()
    }
}

/// Collects files and sends them in parts that fit one frame.
struct Parts<'a> {
    list: FileList,
    bytes: usize,
    sent_bytes: usize,
    send: &'a dyn Fn(FileAnswer) -> bool,
}

impl<'a> Parts<'a> {
    fn new(target: &ScopedPath, send: &'a dyn Fn(FileAnswer) -> bool) -> Self {
        Self {
            list: FileList {
                path: target.display.clone(),
                root: target.base.clone(),
                ..FileList::default()
            },
            bytes: 0,
            sent_bytes: 0,
            send,
        }
    }

    /// Returns `false` when the list is as long as it may be.
    fn add(&mut self, file: DeviceFile) -> bool {
        let bytes = serde_json::to_string(&file).map_or(0, |text| text.len() + 1);
        if self.sent_bytes + self.bytes + bytes > MAX_LIST_BYTES {
            self.list.truncated = true;
            return false;
        }
        self.bytes += bytes;
        self.list.files.push(file);
        if self.bytes < LIST_PART_BYTES {
            return true;
        }
        let files = std::mem::take(&mut self.list.files);
        self.sent_bytes += std::mem::take(&mut self.bytes);
        let part = FileList {
            files,
            ..self.list.clone()
        };
        (self.send)(FileAnswer::Files(part))
    }
}

fn list(
    folder: &ScopedPath,
    show_hidden: bool,
    send: &dyn Fn(FileAnswer) -> bool,
) -> Result<FileList, FileFailure> {
    let failed = |err| io_failure(&err, OPEN, &folder.display, &folder.base);
    let mut dir: ScopedDir = folder.root.open_dir(&folder.rel).map_err(failed)?;
    let mut parts = Parts::new(folder, send);
    let mut count = 0;
    loop {
        let batch = dir.read_batch(READ_BATCH).map_err(failed)?;
        if batch.is_empty() {
            return Ok(parts.list);
        }
        for entry in batch {
            if !show_hidden && entry.name.starts_with('.') {
                continue;
            }
            // It may be gone since the folder was read.
            let Ok(info) = dir.lstat_entry(&entry.raw_name) else {
                continue;
            };
            if count == MAX_LISTED_FILES {
                parts.list.truncated = true;
                return Ok(parts.list);
            }
            count += 1;
            let rel = join_clean(&folder.rel, &entry.name);
            let file = device_file(entry.name, &info, &folder.root, &rel);
            if !parts.add(file) {
                return Ok(parts.list);
            }
        }
    }
}

fn search(
    folder: &ScopedPath,
    text: &str,
    show_hidden: bool,
    send: &dyn Fn(FileAnswer) -> bool,
) -> Result<FileList, FileFailure> {
    let text = text.trim().to_lowercase();
    if text.is_empty() || text.len() > MAX_SEARCH_BYTES {
        return Err(bad_request("Enter part of a name."));
    }
    let pattern = if text.contains(['*', '?']) {
        text
    } else {
        let literal = text.replace('\\', r"\\").replace('[', r"\[");
        format!("*{literal}*")
    };
    if pattern.matches('*').count() > MAX_STARS {
        return Err(bad_request("A search takes at most four *."));
    }
    validate_glob(&pattern).map_err(|_| bad_request("The search has a [ without its ]."))?;
    let root = &folder.root;
    // A folder that cannot be read has its own reason; one below it is only left out.
    root.open_dir(&folder.rel)
        .map_err(|err| io_failure(&err, OPEN, &folder.display, &folder.base))?;
    let search = NameSearch {
        pattern: &pattern,
        ignore_case: true,
        show_hidden,
        max_results: MAX_FOUND,
    };
    let (found, truncated) = search_names(root, &folder.rel, &search);
    let mut parts = Parts::new(folder, send);
    parts.list.truncated = truncated;
    for found in found {
        let mut file = device_file(found.name, &found.info, root, &found.rel);
        file.path = join_clean(&folder.base, &found.rel);
        if !parts.add(file) {
            break;
        }
    }
    Ok(parts.list)
}

fn device_file(name: String, info: &FileStat, root: &ScopedRoot, rel: &str) -> DeviceFile {
    let kind = if info.is_dir() {
        DeviceFileKind::Folder
    } else if info.is_regular() {
        DeviceFileKind::File
    } else if !info.is_symlink() {
        DeviceFileKind::Special
    } else if root.stat(rel).is_ok_and(|target| target.is_dir()) {
        DeviceFileKind::FolderLink
    } else {
        DeviceFileKind::Link
    };
    DeviceFile {
        name,
        path: String::new(),
        kind,
        size: u64::try_from(info.size).unwrap_or(0),
        modified: info.mtime_sec,
    }
}

/// Opens a file for reading. Anything that is not a file is refused before it can block.
fn regular_file(target: &ScopedPath) -> Result<(File, FileStat), FileFailure> {
    let path = &target.display;
    let failed = |err| io_failure(&err, OPEN, path, &target.base);
    let file = target
        .root
        .open_file_read_nonblock(&target.rel)
        .map_err(failed)?;
    let info = FileStat::from_file(&file).map_err(failed)?;
    if info.is_regular() {
        return Ok((file, info));
    }
    let what = if info.is_dir() {
        "is a folder"
    } else {
        "is not a file"
    };
    let message = format!("{path} {what}.");
    Err(FileFailure::new(Code::WrongKind, message))
}

fn peek(target: &ScopedPath, length: usize) -> Result<FileAnswer, FileFailure> {
    let (file, info) = regular_file(target)?;
    let mut start = Vec::new();
    file.take(length.min(MAX_FILE_PART_BYTES) as u64)
        .read_to_end(&mut start)
        .map_err(|err| io_failure(&err, OPEN, &target.display, &target.base))?;
    Ok(FileAnswer::Peeked {
        // Files in /proc say that they are empty.
        size: u64::try_from(info.size)
            .unwrap_or(0)
            .max(start.len() as u64),
        modified: info.mtime_sec,
        data: BASE64.encode(&start),
    })
}

/// The folder that `target` is to be made in.
fn parent_of(target: &ScopedPath) -> Result<FileStat, FileFailure> {
    if target.rel == "." {
        return Err(exists(&target.display));
    }
    let parent = path_dir(&target.display);
    let info = target
        .root
        .stat(&path_dir(&target.rel))
        .map_err(|err| io_failure(&err, CHANGE, &parent, &target.base))?;
    if info.is_dir() {
        Ok(info)
    } else {
        let message = format!("{parent} is not a folder.");
        Err(FileFailure::new(Code::WrongKind, message))
    }
}

/// Refuses the folder this device offers itself, and what is not there.
fn must_exist(target: &ScopedPath) -> Result<(), FileFailure> {
    if target.rel == "." {
        let message = format!("{} itself cannot be changed.", target.display);
        return Err(FileFailure::new(Code::NotAllowed, message));
    }
    target
        .root
        .lstat(&target.rel)
        .map(|_| ())
        .map_err(|err| io_failure(&err, CHANGE, &target.display, &target.base))
}

fn make_folder(target: &ScopedPath) -> Result<FileAnswer, FileFailure> {
    let parent = parent_of(target)?;
    log::info!("the Hub makes the folder {}", target.display);
    let root = &target.root;
    root.mkdir(&target.rel, 0o755)
        .map_err(|err| io_failure(&err, CHANGE, &target.display, &target.base))?;
    // An agent that is not root cannot give folders away; then they stay its own.
    let _ = root.give_to(&target.rel, parent.uid, parent.gid);
    Ok(FileAnswer::Done)
}

fn rename(from: &ScopedPath, to: &ScopedPath) -> Result<FileAnswer, FileFailure> {
    must_exist(from)?;
    parent_of(to)?;
    if from.rel != to.rel && path_within_base_dir(&from.rel, &to.rel) {
        return Err(bad_request("A folder cannot be moved into itself."));
    }
    log::info!("the Hub renames {} to {}", from.display, to.display);
    match from.root.rename_new(&from.rel, &to.rel) {
        Ok(()) => Ok(FileAnswer::Done),
        // Both folders were found above, so this is not a link that leads out.
        Err(err) if err.kind() == std::io::ErrorKind::CrossesDevices => Err(FileFailure::new(
            Code::Failed,
            format!(
                "{} and {} are on different file systems. It can be copied, not moved.",
                from.display, to.display
            ),
        )),
        Err(err) => Err(io_failure(&err, CHANGE, &to.display, &to.base)),
    }
}

fn copy(
    from: &ScopedPath,
    to: &ScopedPath,
    gone: &dyn Fn() -> bool,
) -> Result<FileAnswer, FileFailure> {
    must_exist(from)?;
    parent_of(to)?;
    if to.root.lstat(&to.rel).is_ok() {
        return Err(exists(&to.display));
    }
    log::info!("the Hub copies {} to {}", from.display, to.display);
    copy_path_recursive(&from.root, &from.rel, &to.rel, DEFAULT_COPY_LIMITS, gone)
        .map(|()| FileAnswer::Done)
        .map_err(|text| copy_failure(&text, &from.display))
}

fn delete(target: &ScopedPath) -> Result<FileAnswer, FileFailure> {
    must_exist(target)?;
    log::info!("the Hub deletes {}", target.display);
    target
        .root
        .remove_all(&target.rel)
        .map(|()| FileAnswer::Done)
        .map_err(|err| io_failure(&err, CHANGE, &target.display, &target.base))
}
