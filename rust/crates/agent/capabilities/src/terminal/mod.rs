//! Linux interactive terminal capability (`terminal.probe`, `terminal.start`,
//! `terminal.data`, `terminal.resize`, `terminal.close`, `terminal.tmux_kill`),
//! supporting plain PTY shells, tmux >= 3.2 control mode with scroll-back
//! redraw and flood skipping, and tmux PTY attach fallback.
//!
//! Ported from Go's `internal/agentcore/remoteaccess/terminal*.go` and
//! `tmux_control_*.go`. Advertises `capabilities=["terminal"]` and
//! `terminal_reports_tmux_detach=true`.

mod hub_link;
mod serial;
mod session;
mod shell_end;
mod stream_input;
#[cfg(unix)]
mod tmux_client;
mod tmux_kill;
#[cfg(unix)]
mod tmux_output;
#[cfg(unix)]
mod tmux_protocol;
#[cfg(unix)]
mod tmux_queries;
#[cfg(unix)]
mod tmux_seed;
#[cfg(unix)]
mod tmux_start;
#[cfg(unix)]
mod tmux_terminal;

#[cfg(all(test, unix))]
mod tests;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread;
use std::time::Duration;

use data_encoding::BASE64;
use labtether_agent_config::Settings;
use labtether_agent_core::{Features, ReplySink};
use labtether_agent_security::CommandPolicy;
use labtether_protocol::{
    MSG_TERMINAL_CLOSE, MSG_TERMINAL_DATA, MSG_TERMINAL_PROBE, MSG_TERMINAL_RESIZE,
    MSG_TERMINAL_START, MSG_TERMINAL_TMUX_KILL, Message, TerminalCloseData, TerminalDataPayload,
    TerminalResizeData, TerminalStartData,
};

use crate::Commands;

pub use self::hub_link::HubTerminals;

use self::session::{
    TERMINAL_REPORTS_TMUX_DETACH_META, TERMINAL_SHELL_EXITED_REASON, TerminalSession, clamp_u16,
    handle_terminal_probe, send_terminal_closed, send_terminal_started, spawn_exit_watcher,
    start_backend, stream_output, try_send_terminal_closed,
};
use self::stream_input::StreamInputWriter;
use self::tmux_kill::{handle_terminal_tmux_kill, tmux_client_close_reason};

/// Maximum simultaneous terminal sessions (active + pending start).
pub const MAX_TERMINAL_SESSIONS: usize = 10;

struct ManagerState {
    sessions: HashMap<String, Arc<TerminalSession>>,
    pending: HashMap<String, Arc<AtomicBool>>,
}

struct ManagerInner {
    policy: Arc<CommandPolicy>,
    tmux_env: Vec<(String, String)>,
    state: Mutex<ManagerState>,
}

/// Manages active and pending interactive terminal sessions on Linux.
#[derive(Clone)]
pub struct TerminalManager {
    inner: Arc<ManagerInner>,
}

impl TerminalManager {
    pub fn new(policy: Arc<CommandPolicy>) -> Self {
        Self::with_tmux_env(policy, Vec::new())
    }

    pub(crate) fn with_tmux_env(
        policy: Arc<CommandPolicy>,
        tmux_env: Vec<(String, String)>,
    ) -> Self {
        Self {
            inner: Arc::new(ManagerInner {
                policy,
                tmux_env,
                state: Mutex::new(ManagerState {
                    sessions: HashMap::new(),
                    pending: HashMap::new(),
                }),
            }),
        }
    }

    /// Reserves a pending session slot synchronously in WebSocket receipt order.
    /// Returns `Some((req, cancel_flag))` when the caller should launch the
    /// session, or `None` if duplicate/invalid/over limit (emitting a close
    /// message via `try_send` when at capacity).
    pub fn reserve_start(
        &self,
        message: &Message,
        sink: &dyn ReplySink,
    ) -> Option<(TerminalStartData, Arc<AtomicBool>)> {
        let req: TerminalStartData = match message.decode() {
            Ok(req) => req,
            Err(err) => {
                log::warn!("terminal: invalid start request: {err}");
                return None;
            }
        };
        if req.session_id.is_empty() {
            log::warn!("terminal: start request missing session_id");
            return None;
        }
        let mut st = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if st.sessions.contains_key(&req.session_id) || st.pending.contains_key(&req.session_id) {
            return None;
        }
        if st.sessions.len() + st.pending.len() >= MAX_TERMINAL_SESSIONS {
            drop(st);
            try_send_terminal_closed(sink, &req.session_id, "max terminal sessions reached");
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        st.pending
            .insert(req.session_id.clone(), Arc::clone(&cancel));
        Some((req, cancel))
    }

    /// Starts a previously reserved terminal session on a background thread.
    pub fn launch_reserved(
        &self,
        req: TerminalStartData,
        cancel: Arc<AtomicBool>,
        sink: Arc<dyn ReplySink>,
    ) {
        let mgr = self.clone();
        let _ = thread::Builder::new()
            .name("terminal-start".to_owned())
            .spawn(move || mgr.run_start(req, cancel, sink));
    }

    fn run_start(&self, req: TerminalStartData, cancel: Arc<AtomicBool>, sink: Arc<dyn ReplySink>) {
        if cancel.load(Ordering::Acquire) || sink.is_closed() {
            self.clear_pending(&req.session_id, &cancel);
            return;
        }
        let started = match start_backend(&self.inner.policy, &req, &self.inner.tmux_env, &cancel) {
            Ok(started) => started,
            Err(reason) => {
                let still_current = self.clear_pending(&req.session_id, &cancel);
                if still_current && !cancel.load(Ordering::Acquire) && !sink.is_closed() {
                    log::warn!("terminal: start failed for {}: {reason}", req.session_id);
                    send_terminal_closed(sink.as_ref(), &req.session_id, &reason);
                }
                return;
            }
        };

        // Weak: the session owns the writer that calls this.
        let term_slot: Arc<Mutex<Weak<TerminalSession>>> = Arc::default();
        let fail_slot = Arc::clone(&term_slot);
        let input_writer = StreamInputWriter::new(
            started.writer,
            Some(Arc::new(move |_| {
                if let Some(sess) = fail_slot
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .upgrade()
                {
                    sess.terminate();
                }
            })),
        );
        let session = TerminalSession::new(req.session_id.clone(), input_writer, started.backend);
        *term_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::downgrade(&session);

        // Promote from pending -> active only if not cancelled or superseded.
        let promoted = {
            let mut st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let still_mine = st
                .pending
                .get(&req.session_id)
                .is_some_and(|entry| Arc::ptr_eq(entry, &cancel));
            if still_mine && !cancel.load(Ordering::Acquire) && !sink.is_closed() {
                st.pending.remove(&req.session_id);
                st.sessions
                    .insert(req.session_id.clone(), Arc::clone(&session));
                true
            } else {
                if still_mine {
                    st.pending.remove(&req.session_id);
                }
                false
            }
        };
        if !promoted {
            session.terminate();
            (started.waiter)();
            return;
        }

        send_terminal_started(sink.as_ref(), &req.session_id, started.tmux_attached);

        // Said once, by whichever comes first: the end of the output, or the
        // shell when a background program keeps the output open.
        let finish = {
            let mgr = self.clone();
            let session = Arc::clone(&session);
            let sink = Arc::clone(&sink);
            let tmux_path = started.attached_tmux_path;
            let tmux_session = req.tmux_session;
            Arc::new(move || {
                if !mgr.cleanup_session(&session) {
                    return;
                }
                let fallback = match tmux_path.as_deref() {
                    Some(path) => tmux_client_close_reason(
                        &mgr.inner.policy,
                        path,
                        &tmux_session,
                        &mgr.inner.tmux_env,
                    ),
                    None => TERMINAL_SHELL_EXITED_REASON,
                };
                let reason = session.input_writer.reason(fallback);
                send_terminal_closed(sink.as_ref(), &session.session_id, &reason);
            })
        };

        let output_done = Arc::new((Mutex::new(false), Condvar::new()));
        let abandoned = Arc::clone(&finish);
        spawn_exit_watcher(
            started.waiter,
            Arc::clone(&session),
            Arc::clone(&output_done),
            started.drain_timeout,
            move || abandoned(),
        );

        let chunk = started.output_chunk;
        let reader = started.reader;
        let _ = thread::Builder::new()
            .name("terminal-output".to_owned())
            .spawn(move || {
                stream_output(&sink, &session.session_id, reader, chunk);
                {
                    let (lock, cond) = &*output_done;
                    let mut done = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    *done = true;
                    cond.notify_all();
                }
                finish();
            });
    }

    fn clear_pending(&self, session_id: &str, cancel: &Arc<AtomicBool>) -> bool {
        let mut st = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let is_mine = st
            .pending
            .get(session_id)
            .is_some_and(|entry| Arc::ptr_eq(entry, cancel));
        if is_mine {
            st.pending.remove(session_id);
        }
        is_mine
    }

    fn cleanup_session(&self, session: &Arc<TerminalSession>) -> bool {
        let removed = {
            let mut st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let is_mine = st
                .sessions
                .get(&session.session_id)
                .is_some_and(|entry| Arc::ptr_eq(entry, session));
            if is_mine {
                st.sessions.remove(&session.session_id);
            }
            is_mine
        };
        session.close();
        removed
    }

    /// Writes base64-encoded input bytes to an active session's ordered queue.
    pub fn handle_data(&self, message: &Message) {
        let Ok(payload) = message.decode::<TerminalDataPayload>() else {
            return;
        };
        let sess = {
            let st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            st.sessions.get(&payload.session_id).cloned()
        };
        let Some(sess) = sess else {
            return;
        };
        let Ok(decoded) = BASE64.decode(payload.data.as_bytes()) else {
            return;
        };
        let _ = sess.input_writer.enqueue(decoded);
    }

    /// Resizes an active session's terminal.
    pub fn handle_resize(&self, message: &Message) {
        let Ok(req) = message.decode::<TerminalResizeData>() else {
            return;
        };
        if req.cols <= 0 || req.rows <= 0 {
            return;
        }
        let sess = {
            let st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            st.sessions.get(&req.session_id).cloned()
        };
        if let Some(sess) = sess {
            sess.backend
                .resize(clamp_u16(req.cols), clamp_u16(req.rows));
        }
    }

    /// Sends a serial BREAK signal to an active serial console session.
    pub fn handle_break(&self, session_id: &str) {
        let sess = {
            let st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            st.sessions.get(session_id).cloned()
        };
        if let Some(sess) = sess {
            sess.backend.send_break();
        }
    }

    /// Cancels a pending start or terminates an active session.
    pub fn handle_close(&self, message: &Message) {
        let Ok(req) = message.decode::<TerminalCloseData>() else {
            return;
        };
        let sess = {
            let mut st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(pending) = st.pending.remove(&req.session_id) {
                pending.store(true, Ordering::Release);
            }
            st.sessions.get(&req.session_id).cloned()
        };
        if let Some(sess) = sess {
            sess.terminate();
        }
    }

    /// Terminates every pending and active terminal session (called on disconnect).
    pub fn close_all(&self) {
        let active: Vec<Arc<TerminalSession>> = {
            let mut st = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (_, pending) in st.pending.drain() {
                pending.store(true, Ordering::Release);
            }
            st.sessions.drain().map(|(_, sess)| sess).collect()
        };
        for sess in active {
            sess.terminate();
        }
    }
}

/// Registers the Linux interactive terminal handlers and heartbeat metadata.
pub fn register(features: &mut Features, _settings: &Settings, commands: &Commands) {
    let mgr = TerminalManager::new(Arc::clone(&commands.policy));
    features.advertise(TERMINAL_REPORTS_TMUX_DETACH_META, "true");

    let probe_policy = Arc::clone(&commands.policy);
    features.on_message(MSG_TERMINAL_PROBE, move |_msg| {
        handle_terminal_probe(&probe_policy)
    });

    // Reserve start slots synchronously on the WebSocket read loop in receipt
    // order so an immediate `terminal.close` always sees and cancels the exact
    // pending start before it can promote.
    let start_reserve = mgr.clone();
    features.on_ordered_message(
        MSG_TERMINAL_START,
        16,
        Duration::from_millis(50),
        |_msg, _ctx, _sink| {},
        Some(Arc::new(move |msg, sink| {
            if let Some((req, cancel)) = start_reserve.reserve_start(msg, sink) {
                start_reserve.launch_reserved(req, cancel, sink.to_arc());
            }
            false
        })),
        None,
    );

    let data_mgr = mgr.clone();
    features.on_ordered_message(
        MSG_TERMINAL_DATA,
        16,
        Duration::from_millis(50),
        |_msg, _ctx, _sink| {},
        Some(Arc::new(move |msg, _sink| {
            data_mgr.handle_data(msg);
            false
        })),
        None,
    );

    let resize_mgr = mgr.clone();
    features.on_ordered_message(
        MSG_TERMINAL_RESIZE,
        16,
        Duration::from_millis(50),
        |_msg, _ctx, _sink| {},
        Some(Arc::new(move |msg, _sink| {
            resize_mgr.handle_resize(msg);
            false
        })),
        None,
    );

    let close_mgr = mgr.clone();
    features.on_ordered_message(
        MSG_TERMINAL_CLOSE,
        16,
        Duration::from_millis(50),
        |_msg, _ctx, _sink| {},
        Some(Arc::new(move |msg, _sink| {
            close_mgr.handle_close(msg);
            false
        })),
        None,
    );

    let kill_policy = Arc::clone(&commands.policy);
    features.on_message(MSG_TERMINAL_TMUX_KILL, move |msg| {
        handle_terminal_tmux_kill(&kill_policy, &[], msg)
    });

    features.on_disconnect(move || {
        mgr.close_all();
    });
}
