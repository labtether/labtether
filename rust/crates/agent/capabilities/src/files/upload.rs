//! Chunked `file.write` execution and atomic temp-file commit for Linux.
//! Ported from Go's `internal/agentcore/files/upload.go`.

use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use data_encoding::BASE64;
use labtether_agent_core::{ReplySink, fsutil};
use labtether_agent_platform::scoped_fs::ScopedRoot;
use labtether_protocol::{FileWriteData, Message};

use super::FileManager;
use super::records::UPLOAD_TEMP_PREFIX;
use super::scope::{ScopedPath, join_clean, path_dir};
use super::upload_queue::{
    MAX_FILE_WRITE_REQUEST_ID_LEN, PendingWrite, PendingWriteState, cleanup_state_inner,
    remove_pending_inner, send_file_written, spawn_idle_reaper, upload_request_id,
};

pub const FILE_CHUNK_SIZE: usize = 64 * 1024;
pub const MAX_FILE_SIZE: i64 = 512 * 1024 * 1024;
pub const MAX_WRITE_PENDING: usize = 64;

impl FileManager {
    /// Handles one ordered `file.write` message on the dedicated writer thread.
    pub fn handle_write(&self, msg: &Message, sink: &dyn ReplySink) {
        let req_id_hint = upload_request_id(msg);
        if self.is_failed_upload(&req_id_hint) {
            self.abort_write(&req_id_hint);
            return;
        }
        let req: FileWriteData = match msg.decode() {
            Ok(req) => req,
            Err(err) => {
                log::warn!("file: invalid write request: {err}");
                return;
            }
        };
        let done = req.done;
        let request_id = req.request_id.clone();
        match self.write_chunk(req, || sink.is_closed()) {
            Ok(written) => {
                if done {
                    send_file_written(sink, &request_id, written, "");
                }
            }
            Err((written, err)) => {
                send_file_written(sink, &request_id, written, &err);
            }
        }
    }

    /// Processes a single upload chunk, returning bytes written so far.
    pub fn write_chunk(
        &self,
        mut req: FileWriteData,
        is_cancelled: impl Fn() -> bool,
    ) -> Result<i64, (i64, String)> {
        let epoch = self.current_epoch();
        if is_cancelled() {
            return Err((0, "upload canceled".to_owned()));
        }
        req.request_id = req.request_id.trim().to_owned();
        if req.request_id.is_empty() {
            return Err((0, "request_id is required".to_owned()));
        }
        if req.request_id.len() > MAX_FILE_WRITE_REQUEST_ID_LEN {
            return Err((
                0,
                format!("request_id exceeds {MAX_FILE_WRITE_REQUEST_ID_LEN} byte limit"),
            ));
        }
        if req.offset < 0 {
            let written = self.abort_pending_write(epoch, &req.request_id, &is_cancelled);
            return Err((written, "upload chunk offset cannot be negative".to_owned()));
        }
        let max_encoded = BASE64.encode_len(FILE_CHUNK_SIZE);
        if req.data.len() > max_encoded {
            let written = self.abort_pending_write(epoch, &req.request_id, &is_cancelled);
            return Err((
                written,
                format!("upload chunk exceeds {FILE_CHUNK_SIZE} byte limit"),
            ));
        }
        let decoded = match decode_chunk_base64(&req.data) {
            Ok(bytes) => bytes,
            Err(()) => {
                let written = self.abort_pending_write(epoch, &req.request_id, &is_cancelled);
                return Err((written, "invalid base64 data".to_owned()));
            }
        };
        if decoded.len() > FILE_CHUNK_SIZE {
            let written = self.abort_pending_write(epoch, &req.request_id, &is_cancelled);
            return Err((
                written,
                format!("upload chunk exceeds {FILE_CHUNK_SIZE} byte limit"),
            ));
        }
        if decoded.is_empty() && !req.done {
            let written = self.abort_pending_write(epoch, &req.request_id, &is_cancelled);
            return Err((written, "empty upload chunk must be final".to_owned()));
        }

        self.cleanup_expired_pending_writes(Instant::now());

        let target = match self.open_scoped_path(&req.path) {
            Ok(target) => target,
            Err(err) => {
                let written = self.abort_pending_write(epoch, &req.request_id, &is_cancelled);
                return Err((written, err));
            }
        };

        let pw = self.get_or_create_writer(epoch, &req.request_id, target, &is_cancelled)?;
        self.apply_chunk(epoch, &req, &decoded, &pw, &is_cancelled)
    }

    /// Aborts an unfinished upload and removes its temporary file.
    pub fn abort_write(&self, request_id: &str) {
        let epoch = self.current_epoch();
        let _ = self.abort_pending_write(epoch, request_id.trim(), &|| false);
    }

    fn get_or_create_writer(
        &self,
        epoch: u64,
        request_id: &str,
        target: ScopedPath,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Arc<PendingWrite>, (i64, String)> {
        let mut table = self.inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(err) = owner_error(table.write_epoch, epoch, is_cancelled) {
            return Err((0, err));
        }
        if let Some(existing) = table.writers.get(request_id).cloned() {
            drop(table);
            let same_path = existing
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .path
                == target.display;
            if !same_path {
                let mut state = existing.inner.lock().unwrap_or_else(|e| e.into_inner());
                cleanup_state_inner(&self.inner, request_id, &existing, &mut state);
                return Err((0, "upload request_id path mismatch".to_owned()));
            }
            return Ok(existing);
        }
        if table.writers.len() >= MAX_WRITE_PENDING {
            return Err((
                0,
                "too many concurrent uploads (64 max); wait for current uploads to finish"
                    .to_owned(),
            ));
        }
        let dir_rel = path_dir(&target.rel);
        if let Err(err) = target.root.mkdir_if_missing(&dir_rel, 0o750) {
            return Err((0, err.to_string()));
        }
        let (tmp_file, tmp_rel_path) = match create_temp_in_root(&target.root, &dir_rel) {
            Ok(pair) => pair,
            Err(err) => return Err((0, err.to_string())),
        };
        let tmp_path = join_clean(&target.base, &tmp_rel_path);
        self.inner.records.record(&tmp_path);
        let pw = Arc::new(PendingWrite {
            inner: Mutex::new(PendingWriteState {
                file: Some(tmp_file),
                root: Some(target.root),
                path: target.display,
                rel_path: target.rel,
                tmp_path,
                tmp_rel_path,
                written: 0,
                closed: false,
                last_activity: Instant::now(),
            }),
        });
        table.writers.insert(request_id.to_owned(), Arc::clone(&pw));
        let should_spawn = !table.reaper_running;
        if should_spawn {
            table.reaper_running = true;
        }
        self.inner.uploads_changed.notify_all();
        drop(table);
        if should_spawn {
            spawn_idle_reaper(Arc::downgrade(&self.inner));
        }
        Ok(pw)
    }

    fn apply_chunk(
        &self,
        epoch: u64,
        req: &FileWriteData,
        decoded: &[u8],
        pw: &Arc<PendingWrite>,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<i64, (i64, String)> {
        let mut state = pw.inner.lock().unwrap_or_else(|e| e.into_inner());
        let owner_err = {
            let table = self.inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
            owner_error(table.write_epoch, epoch, is_cancelled)
        };
        if let Err(err) = owner_err {
            let written = state.written;
            cleanup_state_inner(&self.inner, &req.request_id, pw, &mut state);
            return Err((written, err));
        }
        if state.closed {
            return Err((state.written, "upload is already closed".to_owned()));
        }
        if req.offset != state.written {
            let written = state.written;
            cleanup_state_inner(&self.inner, &req.request_id, pw, &mut state);
            return Err((written, "upload chunk offset mismatch".to_owned()));
        }
        if state.written.saturating_add(decoded.len() as i64) > MAX_FILE_SIZE {
            let written = state.written;
            cleanup_state_inner(&self.inner, &req.request_id, pw, &mut state);
            return Err((written, "file exceeds 512 MB limit".to_owned()));
        }

        if !decoded.is_empty() {
            let write_res = match state.file.as_mut() {
                Some(file) => file.write_all(decoded),
                None => Err(std::io::Error::other("upload file handle is closed")),
            };
            if let Err(err) = write_res {
                let written = state.written;
                cleanup_state_inner(&self.inner, &req.request_id, pw, &mut state);
                return Err((written, err.to_string()));
            }
            state.written += decoded.len() as i64;
        }
        state.last_activity = Instant::now();

        if req.done {
            if let Some(file) = state.file.as_ref()
                && let Err(err) = file.sync_all()
            {
                let written = state.written;
                cleanup_state_inner(&self.inner, &req.request_id, pw, &mut state);
                return Err((written, err.to_string()));
            }
            state.file = None;

            let commit_err = {
                let table = self.inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
                match owner_error(table.write_epoch, epoch, is_cancelled) {
                    Err(err) => Some(err),
                    Ok(()) => match state.root.as_ref() {
                        Some(root) => root
                            .rename(&state.tmp_rel_path, &state.rel_path)
                            .err()
                            .map(|err| err.to_string()),
                        None => Some("pending upload is missing its file root".to_owned()),
                    },
                }
            };
            if let Some(err) = commit_err {
                let written = state.written;
                cleanup_state_inner(&self.inner, &req.request_id, pw, &mut state);
                return Err((written, err));
            }
            self.inner.records.forget(&state.tmp_path);
            state.closed = true;
            state.root = None;
            remove_pending_inner(&self.inner, &req.request_id, pw);
        }
        Ok(state.written)
    }

    fn abort_pending_write(
        &self,
        epoch: u64,
        request_id: &str,
        is_cancelled: &dyn Fn() -> bool,
    ) -> i64 {
        let pw = {
            let table = self.inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
            if owner_error(table.write_epoch, epoch, is_cancelled).is_err() {
                return 0;
            }
            table.writers.get(request_id).cloned()
        };
        let Some(pw) = pw else {
            return 0;
        };
        let mut state = pw.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ok = {
            let table = self.inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
            owner_error(table.write_epoch, epoch, is_cancelled).is_ok()
        };
        let written = state.written;
        if ok {
            cleanup_state_inner(&self.inner, request_id, &pw, &mut state);
        }
        written
    }
}

pub(super) fn create_temp_in_root(root: &ScopedRoot, dir_rel: &str) -> io::Result<(File, String)> {
    for _ in 0..100 {
        let hex = fsutil::random_hex_16()?;
        let name = format!("{UPLOAD_TEMP_PREFIX}{hex}");
        let rel = join_clean(dir_rel, &name);
        match root.open_file_create_excl(&rel, 0o600) {
            Ok(file) => return Ok((file, rel)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other(
        "could not allocate a unique upload temporary file",
    ))
}

fn owner_error(
    current_epoch: u64,
    epoch: u64,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    if is_cancelled() || current_epoch != epoch {
        return Err("upload canceled".to_owned());
    }
    Ok(())
}

fn decode_chunk_base64(input: &str) -> Result<Vec<u8>, ()> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    if input.bytes().any(|b| b == b'\r' || b == b'\n') {
        let stripped: Vec<u8> = input
            .bytes()
            .filter(|&b| b != b'\r' && b != b'\n')
            .collect();
        BASE64.decode(&stripped).map_err(|_| ())
    } else {
        BASE64.decode(input.as_bytes()).map_err(|_| ())
    }
}
