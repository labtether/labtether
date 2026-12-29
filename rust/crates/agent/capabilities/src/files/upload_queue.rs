//! Ordered `file.write` queue protection, idle-upload reaper, and wire reply
//! helpers for Linux uploads.
//! Ported from Go's `internal/agentcore/command_file_transfer.go` and the
//! lifecycle/cleanup halves of `internal/agentcore/files/upload.go`.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::ErrorKind;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use labtether_agent_core::ReplySink;
use labtether_agent_platform::scoped_fs::ScopedRoot;
use labtether_protocol::{FileWrittenData, MSG_FILE_WRITTEN, Message};
use serde::Deserialize;

use super::{FileManager, FileManagerInner};

pub const MAX_FILE_WRITE_QUEUED_MESSAGE_SIZE: usize = 128 * 1024;
pub const MAX_FILE_WRITE_REQUEST_ID_LEN: usize = 256;
pub const PENDING_WRITE_IDLE_TTL: Duration = Duration::from_secs(5 * 60);
pub const FILE_WRITE_QUEUE_CAPACITY: usize = 64;
pub const FILE_WRITE_QUEUE_WAIT: Duration = Duration::from_secs(8);
const MAX_FAILED_UPLOAD_IDS: usize = 128;

pub(crate) struct UploadTable {
    pub writers: HashMap<String, Arc<PendingWrite>>,
    pub write_epoch: u64,
    pub reaper_running: bool,
    pub failed_ids: HashSet<String>,
    pub idle_ttl: Duration,
}

impl Default for UploadTable {
    fn default() -> Self {
        Self {
            writers: HashMap::new(),
            write_epoch: 0,
            reaper_running: false,
            failed_ids: HashSet::new(),
            idle_ttl: PENDING_WRITE_IDLE_TTL,
        }
    }
}

pub(crate) struct PendingWrite {
    pub inner: Mutex<PendingWriteState>,
}

pub(crate) struct PendingWriteState {
    pub file: Option<File>,
    pub root: Option<ScopedRoot>,
    pub path: String,
    pub rel_path: String,
    pub tmp_path: String,
    pub tmp_rel_path: String,
    pub written: i64,
    pub closed: bool,
    pub last_activity: Instant,
}

impl FileManager {
    /// Runs on the socket read loop before queuing a `file.write` message.
    /// Rejects oversized messages and drops chunks belonging to an upload that
    /// previously timed out waiting for the ordered writer.
    pub fn before_enqueue_write(&self, msg: &Message, sink: &dyn ReplySink) -> bool {
        let data_len = msg.data.as_deref().map_or(0, |raw| raw.get().len());
        let message_size = msg.r#type.len() + msg.id.len() + data_len;
        if message_size > MAX_FILE_WRITE_QUEUED_MESSAGE_SIZE {
            let request_id = bounded_upload_request_id(&msg.id);
            log::warn!(
                "file: rejected file.write message for request {request_id:?}: {message_size} bytes exceeds {MAX_FILE_WRITE_QUEUED_MESSAGE_SIZE} byte limit"
            );
            send_file_written_nonblocking(
                sink,
                &request_id,
                0,
                &format!(
                    "file.write message exceeds {MAX_FILE_WRITE_QUEUED_MESSAGE_SIZE} byte limit"
                ),
            );
            return false;
        }
        let req_id = upload_request_id(msg);
        !self.is_failed_upload(&req_id)
    }

    /// Runs on the socket read loop when the ordered `file.write` queue stays
    /// full past `FILE_WRITE_QUEUE_WAIT`.
    pub fn on_write_overflow(&self, msg: &Message, sink: &dyn ReplySink) {
        let req_id = upload_request_id(msg);
        self.mark_failed_upload(&req_id);
        let bounded = bounded_upload_request_id(&req_id);
        let wait_secs = FILE_WRITE_QUEUE_WAIT.as_secs();
        log::warn!(
            "file: upload {bounded:?} failed: the file writer took no data for {wait_secs}s"
        );
        send_file_written_nonblocking(
            sink,
            &bounded,
            0,
            &format!(
                "upload failed: writing the file on this device made no progress for {wait_secs}s"
            ),
        );
    }

    /// Shuts down all pending uploads and removes their temporary files.
    pub fn close_all(&self) {
        let pending: Vec<(String, Arc<PendingWrite>)> = {
            let mut table = self.inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
            table.write_epoch = table.write_epoch.wrapping_add(1);
            table.failed_ids.clear();
            let drained = table.writers.drain().collect();
            self.inner.uploads_changed.notify_all();
            drained
        };
        for (id, pw) in pending {
            let mut state = pw.inner.lock().unwrap_or_else(|e| e.into_inner());
            cleanup_state_inner(&self.inner, &id, &pw, &mut state);
        }
    }

    /// Returns whether `request_id` currently has an in-progress upload.
    #[cfg(all(test, unix))]
    pub fn has_pending_write(&self, request_id: &str) -> bool {
        let table = self.inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
        table.writers.contains_key(request_id)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn set_idle_ttl(&self, ttl: Duration) {
        let mut table = self.inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
        table.idle_ttl = ttl;
        self.inner.uploads_changed.notify_all();
    }

    pub(crate) fn cleanup_expired_pending_writes(&self, now: Instant) -> usize {
        cleanup_expired_inner(&self.inner, now).0
    }

    pub(crate) fn current_epoch(&self) -> u64 {
        self.inner
            .uploads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write_epoch
    }

    pub(crate) fn is_failed_upload(&self, request_id: &str) -> bool {
        if request_id.is_empty() {
            return false;
        }
        self.inner
            .uploads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .failed_ids
            .contains(request_id)
    }

    pub(crate) fn mark_failed_upload(&self, request_id: &str) {
        if request_id.is_empty() {
            return;
        }
        let mut table = self.inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
        if table.failed_ids.len() >= MAX_FAILED_UPLOAD_IDS {
            table.failed_ids.clear();
        }
        table.failed_ids.insert(request_id.to_owned());
    }
}

pub(crate) fn cleanup_state_inner(
    inner: &FileManagerInner,
    request_id: &str,
    pw: &Arc<PendingWrite>,
    state: &mut PendingWriteState,
) {
    if state.closed {
        remove_pending_inner(inner, request_id, pw);
        return;
    }
    state.closed = true;
    state.file = None;
    if let Some(root) = state.root.take() {
        match root.remove(&state.tmp_rel_path) {
            Ok(()) => inner.records.forget(&state.tmp_path),
            Err(err) if err.kind() == ErrorKind::NotFound => inner.records.forget(&state.tmp_path),
            Err(err) => {
                log::warn!("file: failed to remove temp upload for {request_id}: {err}");
            }
        }
    }
    remove_pending_inner(inner, request_id, pw);
}

pub(crate) fn remove_pending_inner(
    inner: &FileManagerInner,
    request_id: &str,
    pw: &Arc<PendingWrite>,
) {
    let mut table = inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
    if table
        .writers
        .get(request_id)
        .is_some_and(|current| Arc::ptr_eq(current, pw))
    {
        table.writers.remove(request_id);
        inner.uploads_changed.notify_all();
    }
}

pub(crate) fn cleanup_expired_inner(
    inner: &FileManagerInner,
    now: Instant,
) -> (usize, Option<Duration>) {
    let (ttl, pending): (Duration, Vec<(String, Arc<PendingWrite>)>) = {
        let table = inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
        (
            table.idle_ttl,
            table
                .writers
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect(),
        )
    };
    let mut expired = 0usize;
    let mut next_wait: Option<Duration> = None;
    for (id, pw) in pending {
        let mut state = pw.inner.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            continue;
        }
        let idle_for = now.saturating_duration_since(state.last_activity);
        if idle_for >= ttl {
            let written = state.written;
            cleanup_state_inner(inner, &id, &pw, &mut state);
            log::info!(
                "file: expired idle upload request_id={id} bytes_written={written} idle={idle_for:?}"
            );
            expired += 1;
        } else {
            let remaining = ttl.saturating_sub(idle_for);
            next_wait = Some(next_wait.map_or(remaining, |cur| cur.min(remaining)));
        }
    }
    (expired, next_wait)
}

pub(crate) fn spawn_idle_reaper(weak: Weak<FileManagerInner>) {
    let _ = std::thread::Builder::new()
        .name("file-upload-reaper".to_owned())
        .spawn(move || {
            loop {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let (_, next_wait) = cleanup_expired_inner(&inner, Instant::now());
                let mut table = inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
                if table.writers.is_empty() {
                    table.reaper_running = false;
                    return;
                }
                let wait = next_wait
                    .unwrap_or(table.idle_ttl)
                    .max(Duration::from_millis(10));
                let _ = inner
                    .uploads_changed
                    .wait_timeout(table, wait)
                    .unwrap_or_else(|e| e.into_inner());
            }
        });
}

pub(crate) fn upload_request_id(msg: &Message) -> String {
    let trimmed = msg.id.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    #[derive(Deserialize)]
    struct IdOnly {
        #[serde(default)]
        request_id: String,
    }
    msg.decode::<IdOnly>()
        .map(|body| body.request_id.trim().to_owned())
        .unwrap_or_default()
}

pub(crate) fn bounded_upload_request_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= MAX_FILE_WRITE_REQUEST_ID_LEN {
        return trimmed.to_owned();
    }
    let mut end = MAX_FILE_WRITE_REQUEST_ID_LEN;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_owned()
}

fn build_file_written(request_id: &str, bytes_written: i64, error: &str) -> Option<Message> {
    let payload = FileWrittenData {
        request_id: request_id.to_owned(),
        bytes_written,
        error: error.to_owned(),
    };
    Message::with_data(MSG_FILE_WRITTEN, request_id, &payload).ok()
}

pub(crate) fn send_file_written(
    sink: &dyn ReplySink,
    request_id: &str,
    bytes_written: i64,
    error: &str,
) {
    if let Some(msg) = build_file_written(request_id, bytes_written, error) {
        let _ = sink.send(&msg);
    }
}

pub(crate) fn send_file_written_nonblocking(
    sink: &dyn ReplySink,
    request_id: &str,
    bytes_written: i64,
    error: &str,
) {
    if let Some(msg) = build_file_written(request_id, bytes_written, error) {
        let _ = sink.try_send(&msg);
    }
}
