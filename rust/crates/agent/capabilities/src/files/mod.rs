//! Linux file manager capability (`file.list`, `file.read`, `file.write`,
//! `file.mkdir`, `file.delete`, `file.rename`, `file.copy`, `file.search`).
//!
//! Ported from Go's `internal/agentcore/files`. Uses kernel-enforced
//! `ScopedRoot` (`openat2(..., RESOLVE_BENEATH)`) so symlinks or `..` segments
//! cannot escape the configured root scope (`home` or `full`).

mod copy;
pub(crate) mod hub;
mod read;
mod records;
mod scope;
mod search;
mod upload;
mod upload_queue;

#[cfg(all(test, unix))]
mod tests;

use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, RwLock};

use labtether_agent_config::Settings;
use labtether_agent_core::{Features, ReplySink};
use labtether_agent_platform::gotime;
use labtether_agent_platform::scoped_fs::ScopedDir;
use labtether_protocol::{
    FileDeleteData, FileEntry, FileListData, FileListedData, FileMkdirData, FileRenameData,
    FileResultData, FileSearchData, MSG_FILE_COPY, MSG_FILE_DELETE, MSG_FILE_LIST, MSG_FILE_LISTED,
    MSG_FILE_MKDIR, MSG_FILE_READ, MSG_FILE_RENAME, MSG_FILE_RESULT, MSG_FILE_SEARCH,
    MSG_FILE_SEARCH_RESULT, MSG_FILE_WRITE, Message,
};

use self::records::UploadRecords;
use self::scope::{
    FileScope, ScopedPath, resolve_agent_file_home_dir, resolve_file_base_dir_with_home,
};
use self::upload_queue::{FILE_WRITE_QUEUE_CAPACITY, FILE_WRITE_QUEUE_WAIT, UploadTable};

pub(crate) fn clean_path_for_docker(path: &str) -> String {
    scope::clean_path(path)
}

const MAX_FILE_LIST_ENTRIES: usize = 5_000;
const MAX_FILE_LIST_SCANNED: usize = 20_000;
const MAX_FILE_LIST_READ_BATCH: usize = 256;
const MAX_FILE_LIST_RESPONSE_SIZE: usize = 4 * 1024 * 1024;
const MAX_FILE_LIST_REQUEST_ID_LEN: usize = 256;
const ERR_FILE_LIST_LIMIT: &str = "directory listing exceeds safe limits";

struct ScopeState {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    root_mode: String,
    scope: FileScope,
}

pub(crate) struct FileManagerInner {
    scope: RwLock<ScopeState>,
    uploads: Mutex<UploadTable>,
    uploads_changed: Condvar,
    records: UploadRecords,
}

/// Manages scoped filesystem operations and chunked transfers on Linux.
#[derive(Clone)]
pub struct FileManager {
    pub(crate) inner: Arc<FileManagerInner>,
}

impl FileManager {
    /// Creates a new `FileManager` for `file_root_mode` (`"home"` or `"full"`)
    /// and `state_dir`. Recorded leftover upload temp files from an earlier
    /// run are removed asynchronously on startup.
    pub fn new(file_root_mode: &str, state_dir: Option<&Path>) -> Self {
        let mode = file_root_mode.trim().to_ascii_lowercase();
        let scope = FileScope::new(&mode);
        let records = UploadRecords::new(state_dir);
        let ids = records.list_ids();
        let manager = Self {
            inner: Arc::new(FileManagerInner {
                scope: RwLock::new(ScopeState {
                    root_mode: mode,
                    scope: scope.clone(),
                }),
                uploads: Mutex::new(UploadTable::default()),
                uploads_changed: Condvar::new(),
                records,
            }),
        };
        if !ids.is_empty() {
            let cleanup = manager.clone();
            let _ = std::thread::Builder::new()
                .name("file-upload-cleanup".to_owned())
                .spawn(move || {
                    cleanup
                        .inner
                        .records
                        .remove_recorded_leftovers(&scope, &ids);
                });
        }
        manager
    }

    /// Creates a `FileManager` pinned to an explicit `(base, home)` directory
    /// for isolated tests.
    #[cfg(all(test, unix))]
    pub(crate) fn with_scope(base: &Path, home: &Path, state_dir: Option<&Path>) -> Self {
        let scope = FileScope {
            base: scope::clean_path(&base.to_string_lossy()),
            home: scope::clean_path(&home.to_string_lossy()),
        };
        let records = UploadRecords::new(state_dir);
        Self {
            inner: Arc::new(FileManagerInner {
                scope: RwLock::new(ScopeState {
                    root_mode: "home".to_owned(),
                    scope,
                }),
                uploads: Mutex::new(UploadTable::default()),
                uploads_changed: Condvar::new(),
                records,
            }),
        }
    }

    /// Switches between `"home"` and `"full"` access while the agent runs,
    /// aborting any in-progress uploads so none commits outside the new scope.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn set_root_mode(&self, file_root_mode: &str) {
        let mode = file_root_mode.trim().to_ascii_lowercase();
        let home = resolve_agent_file_home_dir();
        let base = resolve_file_base_dir_with_home(&mode, &home);
        {
            let mut guard = self.inner.scope.write().unwrap_or_else(|e| e.into_inner());
            if guard.root_mode == mode {
                return;
            }
            guard.root_mode = mode.clone();
            guard.scope = FileScope {
                base: base.clone(),
                home,
            };
        }
        self.close_all();
        log::info!("file: access scope is now {mode} ({base})");
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn root_mode(&self) -> String {
        self.inner
            .scope
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .root_mode
            .clone()
    }

    pub(crate) fn scope(&self) -> FileScope {
        self.inner
            .scope
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .scope
            .clone()
    }

    pub(crate) fn open_scoped_path(&self, raw_path: &str) -> Result<ScopedPath, String> {
        self.scope().open(raw_path)
    }

    pub fn handle_list(&self, req: FileListData) -> FileListedData {
        let target = match self.open_scoped_path(&req.path) {
            Ok(target) => target,
            Err(err) => return bounded_listed_reply(req.request_id, req.path, Vec::new(), err),
        };
        let mut dir = match target.root.open_dir(&target.rel) {
            Ok(dir) => dir,
            Err(err) => {
                return bounded_listed_reply(
                    req.request_id,
                    target.display,
                    Vec::new(),
                    err.to_string(),
                );
            }
        };
        match read_bounded_file_entries(&mut dir, req.show_hidden, &req.request_id, &target.display)
        {
            Ok(entries) => {
                bounded_listed_reply(req.request_id, target.display, entries, String::new())
            }
            Err(err) => bounded_listed_reply(req.request_id, target.display, Vec::new(), err),
        }
    }

    pub fn handle_mkdir(&self, req: FileMkdirData) -> FileResultData {
        let target = match self.open_scoped_path(&req.path) {
            Ok(target) => target,
            Err(err) => return file_result(req.request_id, false, err),
        };
        match target.root.mkdir_all(&target.rel, 0o750) {
            Ok(()) => file_result(req.request_id, true, String::new()),
            Err(err) => file_result(req.request_id, false, err.to_string()),
        }
    }

    pub fn handle_delete(&self, req: FileDeleteData) -> FileResultData {
        let target = match self.open_scoped_path(&req.path) {
            Ok(target) => target,
            Err(err) => return file_result(req.request_id, false, err),
        };
        if target.rel == "." {
            return file_result(
                req.request_id,
                false,
                "cannot delete base directory".to_owned(),
            );
        }
        if let Err(err) = target.root.lstat(&target.rel) {
            return file_result(req.request_id, false, err.to_string());
        }
        match target.root.remove_all(&target.rel) {
            Ok(()) => file_result(req.request_id, true, String::new()),
            Err(err) => file_result(req.request_id, false, err.to_string()),
        }
    }

    pub fn handle_rename(&self, req: FileRenameData) -> FileResultData {
        let source = match self.open_scoped_path(&req.old_path) {
            Ok(target) => target,
            Err(err) => return file_result(req.request_id, false, err),
        };
        let destination = match self.open_scoped_path(&req.new_path) {
            Ok(target) => target,
            Err(err) => return file_result(req.request_id, false, err),
        };
        if source.rel == "." {
            return file_result(
                req.request_id,
                false,
                "cannot rename base directory".to_owned(),
            );
        }
        if let Err(err) = source.root.lstat(&source.rel) {
            return file_result(req.request_id, false, err.to_string());
        }
        match destination.root.lstat(&destination.rel) {
            Ok(_) => {
                return file_result(
                    req.request_id,
                    false,
                    "destination already exists".to_owned(),
                );
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return file_result(req.request_id, false, err.to_string()),
        }
        match source.root.rename(&source.rel, &destination.rel) {
            Ok(()) => file_result(req.request_id, true, String::new()),
            Err(err) => file_result(req.request_id, false, err.to_string()),
        }
    }

    pub(crate) fn send_file_result(
        &self,
        sink: &dyn ReplySink,
        request_id: &str,
        ok: bool,
        error: &str,
    ) {
        let payload = file_result(request_id.to_owned(), ok, error.to_owned());
        if let Ok(msg) = Message::with_data(MSG_FILE_RESULT, request_id, &payload) {
            let _ = sink.send(&msg);
        }
    }
}

/// Registers all 8 file manager handlers and disconnect cleanup on `features`,
/// returning the live [`FileManager`] handle so runtime settings can update
/// `files_root_mode` without restarting.
pub fn register(features: &mut Features, settings: &Settings) -> FileManager {
    let manager = FileManager::new(&settings.files_root_mode, Some(settings.state_dir()));

    let list_mgr = manager.clone();
    features.on_request(
        MSG_FILE_LIST,
        MSG_FILE_LISTED,
        |req: &FileListData| &req.request_id,
        move |req| list_mgr.handle_list(req),
    );

    let read_mgr = manager.clone();
    features.on_stream_message(MSG_FILE_READ, move |msg, _ctx, sink| {
        read_mgr.handle_read(msg, sink);
    });

    let write_mgr = manager.clone();
    let filter_mgr = manager.clone();
    let overflow_mgr = manager.clone();
    features.on_ordered_message(
        MSG_FILE_WRITE,
        FILE_WRITE_QUEUE_CAPACITY,
        FILE_WRITE_QUEUE_WAIT,
        move |msg, _ctx, sink| {
            write_mgr.handle_write(msg, sink);
        },
        Some(Arc::new(move |msg, sink| {
            filter_mgr.before_enqueue_write(msg, sink)
        })),
        Some(Arc::new(move |msg, sink| {
            overflow_mgr.on_write_overflow(msg, sink);
        })),
    );

    let mkdir_mgr = manager.clone();
    features.on_request(
        MSG_FILE_MKDIR,
        MSG_FILE_RESULT,
        |req: &FileMkdirData| &req.request_id,
        move |req| mkdir_mgr.handle_mkdir(req),
    );

    let delete_mgr = manager.clone();
    features.on_request(
        MSG_FILE_DELETE,
        MSG_FILE_RESULT,
        |req: &FileDeleteData| &req.request_id,
        move |req| delete_mgr.handle_delete(req),
    );

    let rename_mgr = manager.clone();
    features.on_request(
        MSG_FILE_RENAME,
        MSG_FILE_RESULT,
        |req: &FileRenameData| &req.request_id,
        move |req| rename_mgr.handle_rename(req),
    );

    let copy_mgr = manager.clone();
    features.on_stream_message(MSG_FILE_COPY, move |msg, _ctx, sink| {
        copy_mgr.handle_copy(msg, sink);
    });

    let search_mgr = manager.clone();
    features.on_request(
        MSG_FILE_SEARCH,
        MSG_FILE_SEARCH_RESULT,
        |req: &FileSearchData| &req.request_id,
        move |req| search_mgr.handle_search(req),
    );

    let disconnect_mgr = manager.clone();
    features.on_disconnect(move || {
        disconnect_mgr.close_all();
    });

    manager
}

fn read_bounded_file_entries(
    dir: &mut ScopedDir,
    show_hidden: bool,
    request_id: &str,
    display_path: &str,
) -> Result<Vec<FileEntry>, String> {
    let empty_payload = serde_json::to_vec(&FileListedData {
        request_id: request_id.to_owned(),
        path: display_path.to_owned(),
        entries: Vec::new(),
        error: String::new(),
    })
    .map_err(|err| err.to_string())?;
    if empty_payload.len() > MAX_FILE_LIST_RESPONSE_SIZE {
        return Err(format!(
            "{ERR_FILE_LIST_LIMIT}: response metadata exceeds {MAX_FILE_LIST_RESPONSE_SIZE} bytes"
        ));
    }

    let mut entries = Vec::with_capacity(MAX_FILE_LIST_READ_BATCH);
    let mut serialized_size = empty_payload.len();
    let mut scanned = 0usize;

    loop {
        let batch = dir
            .read_batch(MAX_FILE_LIST_READ_BATCH)
            .map_err(|err| err.to_string())?;
        if batch.is_empty() {
            return Ok(entries);
        }
        for entry in batch {
            scanned += 1;
            if scanned > MAX_FILE_LIST_SCANNED {
                return Err(format!(
                    "{ERR_FILE_LIST_LIMIT}: more than {MAX_FILE_LIST_SCANNED} directory entries"
                ));
            }
            if !show_hidden && entry.name.starts_with('.') {
                continue;
            }
            let Ok(info) = dir.lstat_entry(&entry.raw_name) else {
                continue;
            };
            if entries.len() >= MAX_FILE_LIST_ENTRIES {
                return Err(format!(
                    "{ERR_FILE_LIST_LIMIT}: more than {MAX_FILE_LIST_ENTRIES} visible entries"
                ));
            }
            let file_entry = FileEntry {
                name: entry.name,
                path: String::new(),
                size: info.size,
                mode: info.go_mode_string(),
                mod_time: gotime::rfc3339(info.mtime_sec, 0),
                is_dir: info.is_dir(),
            };
            let encoded = serde_json::to_vec(&file_entry).map_err(|err| err.to_string())?;
            let next_size = if entries.is_empty() {
                serialized_size + encoded.len()
            } else {
                serialized_size + 1 + encoded.len()
            };
            if next_size > MAX_FILE_LIST_RESPONSE_SIZE {
                return Err(format!(
                    "{ERR_FILE_LIST_LIMIT}: serialized response exceeds {MAX_FILE_LIST_RESPONSE_SIZE} bytes"
                ));
            }
            entries.push(file_entry);
            serialized_size = next_size;
        }
    }
}

fn bounded_listed_reply(
    mut request_id: String,
    path: String,
    entries: Vec<FileEntry>,
    error: String,
) -> FileListedData {
    let reply = FileListedData {
        request_id: request_id.clone(),
        path,
        entries,
        error,
    };
    if let Ok(encoded) = serde_json::to_vec(&reply)
        && encoded.len() <= MAX_FILE_LIST_RESPONSE_SIZE
    {
        return reply;
    }
    if request_id.len() > MAX_FILE_LIST_REQUEST_ID_LEN {
        let mut end = MAX_FILE_LIST_REQUEST_ID_LEN;
        while end > 0 && !request_id.is_char_boundary(end) {
            end -= 1;
        }
        request_id.truncate(end);
    }
    FileListedData {
        request_id,
        path: String::new(),
        entries: Vec::new(),
        error: format!(
            "{ERR_FILE_LIST_LIMIT}: serialized response exceeds {MAX_FILE_LIST_RESPONSE_SIZE} bytes"
        ),
    }
}

fn file_result(request_id: String, ok: bool, error: String) -> FileResultData {
    FileResultData {
        request_id,
        ok,
        error,
    }
}
