//! Interactive container exec sessions (`docker.exec.start`, `input`, `resize`,
//! `close` -> `docker.exec.started`, `data`, `closed`).
//! Ported from Go's `internal/agentcore/docker/{exec.go,exec_start.go,exec_connection.go}`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use data_encoding::BASE64;
use labtether_agent_core::ReplySink;
use labtether_protocol::{
    DockerExecCloseData, DockerExecDataPayload, DockerExecInputData, DockerExecResizeData,
    DockerExecStartData, DockerExecStartedData, MSG_DOCKER_EXEC_CLOSED, MSG_DOCKER_EXEC_DATA,
    MSG_DOCKER_EXEC_STARTED, Message,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

use super::actions::is_valid_container_id;
use super::engine::block_on_once;
use super::transport::EngineEndpoint;

const MAX_EXEC_SESSIONS: usize = 10;
const DEFAULT_SETUP_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const RESIZE_TIMEOUT: Duration = Duration::from_secs(5);
const STDIN_QUEUE_CAPACITY: usize = 256;

struct PendingExec {
    cancel: watch::Sender<bool>,
}

struct ActiveExec {
    exec_id: String,
    stdin_tx: mpsc::Sender<Vec<u8>>,
    cancel: watch::Sender<bool>,
    reason: Mutex<CloseState>,
}

#[derive(Default)]
struct CloseState {
    closing: bool,
    reason: String,
}

impl ActiveExec {
    fn begin_close(&self, reason: &str) {
        let trimmed = reason.trim();
        let mut st = self.reason.lock().unwrap_or_else(|e| e.into_inner());
        st.closing = true;
        if st.reason.is_empty() && !trimmed.is_empty() {
            st.reason = trimmed.to_owned();
        }
    }

    fn is_closing(&self) -> bool {
        self.reason
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closing
    }

    fn set_reason_if_unset(&self, reason: &str) {
        let trimmed = reason.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut st = self.reason.lock().unwrap_or_else(|e| e.into_inner());
        if st.reason.is_empty() {
            st.reason = trimmed.to_owned();
        }
    }

    fn reason_or(&self, fallback: &str) -> String {
        let st = self.reason.lock().unwrap_or_else(|e| e.into_inner());
        if st.reason.trim().is_empty() {
            fallback.to_owned()
        } else {
            st.reason.clone()
        }
    }
}

#[derive(Default)]
struct ExecTable {
    sessions: HashMap<String, Arc<ActiveExec>>,
    pending: HashMap<String, Arc<PendingExec>>,
}

/// Manages interactive hijacked Docker exec sessions.
#[derive(Clone)]
pub(crate) struct DockerExecManager {
    endpoint: EngineEndpoint,
    table: Arc<Mutex<ExecTable>>,
    setup_timeout: Duration,
}

impl DockerExecManager {
    pub fn new(endpoint: EngineEndpoint) -> Self {
        Self {
            endpoint,
            table: Arc::new(Mutex::new(ExecTable::default())),
            setup_timeout: DEFAULT_SETUP_TIMEOUT,
        }
    }

    pub fn handle_start(&self, msg: &Message, sink: &dyn ReplySink) {
        let req: DockerExecStartData = match msg.decode() {
            Ok(req) => req,
            Err(err) => {
                log::warn!("docker-exec: invalid start request: {err}");
                return;
            }
        };
        if req.session_id.is_empty() || req.container_id.is_empty() {
            log::warn!("docker-exec: missing session_id or container_id");
            return;
        }
        if !is_valid_container_id(&req.container_id) {
            log::warn!("docker-exec: invalid container_id {:?}", req.container_id);
            send_exec_closed(sink, &req.session_id, "invalid container ID");
            return;
        }

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let pending = Arc::new(PendingExec { cancel: cancel_tx });
        {
            let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
            if table.sessions.contains_key(&req.session_id)
                || table.pending.contains_key(&req.session_id)
            {
                return;
            }
            if table.sessions.len() + table.pending.len() >= MAX_EXEC_SESSIONS {
                drop(table);
                send_exec_closed(sink, &req.session_id, "max exec sessions reached");
                return;
            }
            table
                .pending
                .insert(req.session_id.clone(), Arc::clone(&pending));
        }

        let endpoint = self.endpoint.clone();
        let table = Arc::clone(&self.table);
        let sink = sink.to_arc();
        let setup_timeout = self.setup_timeout;
        let session_id = req.session_id.clone();

        let _ = std::thread::Builder::new()
            .name(format!(
                "docker-exec-{}",
                &session_id[..session_id.len().min(12)]
            ))
            .spawn(move || {
                run_exec_session(
                    endpoint,
                    table,
                    pending,
                    cancel_rx,
                    sink,
                    req,
                    setup_timeout,
                );
            });
    }

    pub fn handle_input(&self, msg: &Message) {
        let req: DockerExecInputData = match msg.decode() {
            Ok(req) => req,
            Err(_) => return,
        };
        let sess = {
            let table = self.table.lock().unwrap_or_else(|e| e.into_inner());
            table.sessions.get(&req.session_id).cloned()
        };
        let Some(sess) = sess else {
            return;
        };
        let decoded = match BASE64.decode(req.data.as_bytes()) {
            Ok(bytes) => bytes,
            Err(err) => {
                log::warn!(
                    "docker-exec: failed to decode stdin for session {}: {err}",
                    req.session_id
                );
                return;
            }
        };
        if decoded.is_empty() {
            return;
        }
        let _ = sess.stdin_tx.try_send(decoded);
    }

    pub fn handle_resize(&self, msg: &Message) {
        let req: DockerExecResizeData = match msg.decode() {
            Ok(req) => req,
            Err(_) => return,
        };
        if req.cols <= 0 || req.rows <= 0 {
            return;
        }
        let exec_id = {
            let table = self.table.lock().unwrap_or_else(|e| e.into_inner());
            table
                .sessions
                .get(&req.session_id)
                .map(|s| s.exec_id.clone())
        };
        let Some(exec_id) = exec_id else {
            return;
        };
        if let Ok(Err(err)) =
            block_on_once(
                self.endpoint
                    .resize_exec(&exec_id, req.rows, req.cols, RESIZE_TIMEOUT),
            )
        {
            log::warn!(
                "docker-exec: resize failed for session {}: {err}",
                req.session_id
            );
        }
    }

    pub fn handle_close(&self, msg: &Message) {
        let req: DockerExecCloseData = match msg.decode() {
            Ok(req) => req,
            Err(_) => return,
        };
        let (pending, session) = {
            let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
            (
                table.pending.remove(&req.session_id),
                table.sessions.get(&req.session_id).cloned(),
            )
        };
        if let Some(p) = pending {
            let _ = p.cancel.send(true);
        }
        if let Some(sess) = session {
            sess.begin_close("closed by hub");
            let _ = sess.cancel.send(true);
        }
    }

    pub fn close_all(&self) {
        let (pendings, sessions): (Vec<_>, Vec<_>) = {
            let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
            (
                table.pending.drain().map(|(_, p)| p).collect(),
                table.sessions.drain().map(|(_, s)| s).collect(),
            )
        };
        for p in pendings {
            let _ = p.cancel.send(true);
        }
        for s in sessions {
            s.begin_close("agent shutting down");
            let _ = s.cancel.send(true);
        }
    }
}

fn run_exec_session(
    endpoint: EngineEndpoint,
    table: Arc<Mutex<ExecTable>>,
    pending: Arc<PendingExec>,
    mut cancel_rx: watch::Receiver<bool>,
    sink: Arc<dyn ReplySink>,
    req: DockerExecStartData,
    setup_timeout: Duration,
) {
    let remove_pending = || {
        let mut guard = table.lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .pending
            .get(&req.session_id)
            .is_some_and(|cur| Arc::ptr_eq(cur, &pending))
        {
            guard.pending.remove(&req.session_id);
        }
    };

    let send_pending_failure = |reason: String| {
        let is_owner = {
            let guard = table.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .pending
                .get(&req.session_id)
                .is_some_and(|cur| Arc::ptr_eq(cur, &pending))
        };
        if is_owner && !sink.is_closed() {
            send_exec_closed(sink.as_ref(), &req.session_id, &reason);
        }
    };

    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        remove_pending();
        return;
    };

    let cmd = if req.command.is_empty() {
        vec!["/bin/sh".to_owned()]
    } else {
        req.command.clone()
    };

    let setup_res = rt.block_on(async {
        let setup = async {
            let exec_id = endpoint
                .create_exec(&req.container_id, &cmd, req.tty, setup_timeout)
                .await
                .map_err(|e| format!("failed to create exec: {e}"))?;
            let start_body = serde_json::to_vec(&serde_json::json!({
                "Detach": false,
                "Tty": req.tty,
            }))
            .map_err(|e| format!("failed to start exec: {e}"))?;
            let stream = endpoint
                .upgrade_exec(&exec_id, &start_body)
                .await
                .map_err(|e| format!("failed to start exec: {e}"))?;
            Ok::<_, String>((exec_id, stream))
        };
        tokio::select! {
            res = tokio::time::timeout(setup_timeout, setup) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err("Docker exec startup timed out".to_owned()),
                }
            }
            _ = cancel_rx.wait_for(|v| *v) => Err(String::new()),
        }
    });

    let (exec_id, hijacked) = match setup_res {
        Ok(pair) => pair,
        Err(reason) => {
            if !reason.is_empty() {
                log::warn!(
                    "docker-exec: session {} startup failed: {reason}",
                    req.session_id
                );
                send_pending_failure(reason);
            }
            remove_pending();
            return;
        }
    };

    let (stdin_tx, mut stdin_rx) = mpsc::channel::<Vec<u8>>(STDIN_QUEUE_CAPACITY);
    let session = Arc::new(ActiveExec {
        exec_id: exec_id.clone(),
        stdin_tx,
        cancel: pending.cancel.clone(),
        reason: Mutex::new(CloseState::default()),
    });

    {
        let mut guard = table.lock().unwrap_or_else(|e| e.into_inner());
        let still_pending = guard
            .pending
            .get(&req.session_id)
            .is_some_and(|cur| Arc::ptr_eq(cur, &pending));
        if !still_pending || *cancel_rx.borrow() || sink.is_closed() {
            return;
        }
        guard.pending.remove(&req.session_id);
        guard
            .sessions
            .insert(req.session_id.clone(), Arc::clone(&session));
    }

    send_exec_started(sink.as_ref(), &req.session_id);
    if req.cols > 0 && req.rows > 0 {
        let _ = rt.block_on(endpoint.resize_exec(&exec_id, req.rows, req.cols, RESIZE_TIMEOUT));
    }

    // Deliver any initial output bytes buffered immediately after HTTP 101 headers.
    if !hijacked.prefix.is_empty() {
        send_exec_data(sink.as_ref(), &req.session_id, &hijacked.prefix);
    }

    let sess_ref = Arc::clone(&session);
    let sink_ref = Arc::clone(&sink);
    let sid = req.session_id.clone();

    rt.block_on(async move {
        let (mut reader, mut writer) = tokio::io::split(hijacked.io);
        let mut read_buf = [0u8; 4096];
        loop {
            if sink_ref.is_closed() {
                sess_ref.begin_close("connection closed");
                break;
            }
            tokio::select! {
                _ = cancel_rx.wait_for(|v| *v) => break,
                chunk = stdin_rx.recv() => {
                    match chunk {
                        Some(bytes) => {
                            if let Err(err) = writer.write_all(&bytes).await {
                                sess_ref.set_reason_if_unset(&format!("stdin write failed: {err}"));
                                break;
                            }
                            let _ = writer.flush().await;
                        }
                        None => break,
                    }
                }
                read_res = reader.read(&mut read_buf) => {
                    match read_res {
                        Ok(0) => break,
                        Ok(n) => send_exec_data(sink_ref.as_ref(), &sid, &read_buf[..n]),
                        Err(err) => {
                            if !sess_ref.is_closing() {
                                sess_ref.set_reason_if_unset(&format!("stdout read failed: {err}"));
                                log::warn!("docker-exec: output stream ended for session {sid}: {err}");
                            }
                            break;
                        }
                    }
                }
            }
        }
        let _ = writer.shutdown().await;
    });

    let was_current = {
        let mut guard = table.lock().unwrap_or_else(|e| e.into_inner());
        let is_cur = guard
            .sessions
            .get(&req.session_id)
            .is_some_and(|cur| Arc::ptr_eq(cur, &session));
        if is_cur {
            guard.sessions.remove(&req.session_id);
        }
        is_cur
    };
    if was_current && !sink.is_closed() {
        send_exec_closed(
            sink.as_ref(),
            &req.session_id,
            &session.reason_or("exec ended"),
        );
    }
}

fn send_exec_started(sink: &dyn ReplySink, session_id: &str) {
    let payload = DockerExecStartedData {
        session_id: session_id.to_owned(),
    };
    if let Ok(msg) = Message::with_data(MSG_DOCKER_EXEC_STARTED, session_id, &payload) {
        let _ = sink.send(&msg);
    }
}

fn send_exec_data(sink: &dyn ReplySink, session_id: &str, bytes: &[u8]) {
    let payload = DockerExecDataPayload {
        session_id: session_id.to_owned(),
        data: BASE64.encode(bytes),
    };
    if let Ok(msg) = Message::with_data(MSG_DOCKER_EXEC_DATA, session_id, &payload) {
        let _ = sink.send(&msg);
    }
}

fn send_exec_closed(sink: &dyn ReplySink, session_id: &str, reason: &str) {
    let payload = DockerExecCloseData {
        session_id: session_id.to_owned(),
        reason: reason.to_owned(),
    };
    if let Ok(msg) = Message::with_data(MSG_DOCKER_EXEC_CLOSED, session_id, &payload) {
        let _ = sink.send(&msg);
    }
}
