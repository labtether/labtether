//! tmux control-mode terminal relay (state machine, flood skipping, screen
//! redraws, resize, and input translation), ported from Go's
//! `internal/agentcore/remoteaccess/tmux_control_terminal.go`.

use std::io::{self, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::tmux_client::{TmuxControlClient, TmuxReply};
use super::tmux_output::TmuxOutputQueue;
use super::tmux_protocol::{
    append_tmux_unescaped, tmux_output_line, tmux_quote, tmux_send_keys_lines,
};
use super::tmux_queries::TerminalQueryFilter;
use super::tmux_seed::{
    TMUX_SEED_COMMANDS, render_tmux_seed, tmux_seed_command, tmux_seed_views_from_reply,
};

pub const TMUX_PAUSE_AFTER_SECONDS: &str = "5";
const TMUX_HOLD_MIN: Duration = Duration::from_millis(250);
const TMUX_HOLD_MAX: Duration = Duration::from_secs(2);
const TMUX_HOLD_AFTER_KEY: Duration = Duration::from_millis(100);
const TMUX_PANES_DELAY: Duration = Duration::from_millis(150);

/// Translates Home/End keys for pre-existing tmux sessions running under
/// tmux's own `TERM` (sessions created by LabTether run `TERM=xterm-256color`).
fn translate_own_term_key(data: &[u8]) -> &[u8] {
    match data {
        b"\x1b[H" | b"\x1bOH" => b"\x1b[1~",
        b"\x1b[F" | b"\x1bOF" => b"\x1b[4~",
        _ => data,
    }
}

pub fn tmux_resize_command(cols: usize, rows: usize) -> String {
    format!("refresh-client -C {cols}x{rows}")
}

#[derive(Default)]
pub(super) struct ReaderState {
    pub pane: String,
    pub live: bool,
    pub filter: TerminalQueryFilter,
    pub decoded: Vec<u8>,
    pub clean: Vec<u8>,
}

pub(super) struct ControlState {
    pub target: String,
    pub cols: usize,
    pub rows: usize,
    pub own_term: bool,
    pub held: bool,
    pub held_at: Instant,
    pub hold_delay: Duration,
    pub key_pressed: bool,
    pub seed_now: bool,
    pub first_size: bool,
    pub seeding: bool,
    pub live_since: Instant,
    pub nudge_after: bool,
    pub pause_due: bool,
    pub resize_due: bool,
    pub nudge_due: bool,
    pub panes_due: bool,
    pub panes_at: Instant,
    pub woken: bool,
}

/// Relays one tmux pane through a control-mode client with paced output and
/// automatic flood skipping + screen redraw.
pub struct TmuxControlTerminal {
    pub(super) client: Mutex<Option<Arc<TmuxControlClient>>>,
    pub(super) out: Arc<TmuxOutputQueue>,
    pub(super) session: String,
    pub(super) reader: Mutex<ReaderState>,
    pub(super) state: Mutex<ControlState>,
    pub(super) wake: Condvar,
}

impl TmuxControlTerminal {
    pub fn new(session: String, cols: usize, rows: usize) -> Arc<Self> {
        let now = Instant::now();
        let term = Arc::new(Self {
            client: Mutex::new(None),
            out: TmuxOutputQueue::new(),
            session,
            reader: Mutex::new(ReaderState::default()),
            state: Mutex::new(ControlState {
                target: String::new(),
                cols,
                rows,
                own_term: false,
                held: false,
                held_at: now,
                hold_delay: TMUX_HOLD_MIN,
                key_pressed: false,
                seed_now: false,
                first_size: false,
                seeding: false,
                live_since: now,
                nudge_after: false,
                pause_due: false,
                resize_due: false,
                nudge_due: false,
                panes_due: false,
                panes_at: now,
                woken: false,
            }),
            wake: Condvar::new(),
        });
        let waker = Arc::clone(&term);
        term.out.set_on_drained(Arc::new(move || waker.signal()));
        term
    }

    fn lock_reader(&self) -> std::sync::MutexGuard<'_, ReaderState> {
        self.reader
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ControlState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn client(&self) -> Option<Arc<TmuxControlClient>> {
        self.client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(super) fn set_client(&self, client: Arc<TmuxControlClient>) {
        *self
            .client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(client);
    }

    pub fn signal(&self) {
        self.lock_state().woken = true;
        self.wake.notify_all();
    }

    /// Handles one control-mode notification line on the reader thread.
    pub fn notify(&self, line: &[u8]) {
        if let Some((pane, data)) = tmux_output_line(line) {
            let mut r = self.lock_reader();
            if !r.live || pane != r.pane.as_bytes() {
                return;
            }
            let ReaderState {
                filter,
                decoded,
                clean,
                ..
            } = &mut *r;
            decoded.clear();
            append_tmux_unescaped(decoded, data);
            clean.clear();
            filter.apply(clean, decoded);
            if !clean.is_empty() && !self.out.add_live(clean) {
                self.out.discard();
                drop(r);
                self.hold(true);
            }
            return;
        }
        let (word, rest) = match line.iter().position(|&b| b == b' ') {
            Some(pos) => (&line[..pos], &line[pos + 1..]),
            None => (line, b"".as_slice()),
        };
        match word {
            b"%pause" => {
                let matches_pane = {
                    let r = self.lock_reader();
                    r.live && rest == r.pane.as_bytes()
                };
                if matches_pane {
                    self.hold(false);
                }
            }
            b"%session-changed" => {
                let id = match rest.iter().position(|&b| b == b' ') {
                    Some(pos) => &rest[..pos],
                    None => rest,
                };
                if !self.session.is_empty()
                    && id != self.session.as_bytes()
                    && let Some(client) = self.client()
                {
                    client.kill();
                }
            }
            b"%layout-change"
            | b"%window-close"
            | b"%unlinked-window-close"
            | b"%window-pane-changed" => {
                {
                    let mut st = self.lock_state();
                    if !st.panes_due {
                        st.panes_due = true;
                        st.panes_at = Instant::now() + TMUX_PANES_DELAY;
                    }
                }
                self.signal();
            }
            _ => {}
        }
    }

    fn hold(&self, pause: bool) {
        {
            let mut r = self.lock_reader();
            r.live = false;
            r.filter.reset();
        }
        let now = Instant::now();
        {
            let mut st = self.lock_state();
            if !st.held {
                if now.saturating_duration_since(st.live_since) < TMUX_HOLD_MAX {
                    st.hold_delay = (st.hold_delay * 2).min(TMUX_HOLD_MAX);
                } else {
                    st.hold_delay = TMUX_HOLD_MIN;
                }
                st.held = true;
                st.held_at = now;
                st.key_pressed = false;
            }
            st.pause_due = st.pause_due || pause;
        }
        self.signal();
    }

    fn seeded(&self, reply: TmuxReply, cols: usize, rows: usize) -> Result<(), String> {
        let (pane_state, views) = match tmux_seed_views_from_reply(reply) {
            Ok(parsed) => parsed,
            Err(err) => {
                let now = Instant::now();
                {
                    let mut st = self.lock_state();
                    st.seeding = false;
                    st.held_at = now;
                    st.hold_delay = (st.hold_delay * 2).min(TMUX_HOLD_MAX);
                    st.panes_due = true;
                    st.panes_at = now;
                }
                self.signal();
                return Err(err);
            }
        };
        {
            let mut st = self.lock_state();
            if cols != st.cols || rows != st.rows {
                st.seeding = false;
                st.held = true;
                st.seed_now = true;
                st.held_at = Instant::now();
                drop(st);
                self.signal();
                return Ok(());
            }
        }
        let rendered = render_tmux_seed(&pane_state, &views, cols as i32, rows as i32);
        self.out.add_screen(&rendered);
        {
            let mut r = self.lock_reader();
            r.filter.reset();
            r.live = true;
        }
        {
            let mut st = self.lock_state();
            st.seeding = false;
            st.held = false;
            st.seed_now = false;
            st.live_since = Instant::now();
            st.own_term = pane_state.term.is_empty();
            st.nudge_due = st.nudge_after && pane_state.alternate;
            st.nudge_after = false;
        }
        self.signal();
        Ok(())
    }

    fn panes_listed(&self, reply: TmuxReply) {
        if reply.err().is_err() || reply.blocks.is_empty() {
            return;
        }
        let current_pane = self.lock_reader().pane.clone();
        let mut first = String::new();
        for line in &reply.blocks[0] {
            if line.as_slice() == current_pane.as_bytes() {
                return;
            }
            if first.is_empty()
                && line.len() > 1
                && line[0] == b'%'
                && let Ok(text) = std::str::from_utf8(line)
            {
                first = text.to_owned();
            }
        }
        if first.is_empty() {
            return;
        }
        self.lock_reader().pane = first.clone();
        self.lock_state().target = first;
        self.hold(false);
    }

    /// Background manager loop dispatching deferred pause, resize, pane-list,
    /// redraw, and full-screen nudge commands.
    pub fn manage(self: Arc<Self>) {
        let Some(client) = self.client() else {
            return;
        };
        let mut next_wait = Duration::from_secs(3600);
        loop {
            {
                let mut st = self.lock_state();
                if !st.woken && !client.is_done() {
                    let (guard, _) = self
                        .wake
                        .wait_timeout(st, next_wait.min(Duration::from_secs(1)))
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    st = guard;
                }
                st.woken = false;
            }
            if client.is_done() {
                return;
            }
            next_wait = self.work(&client, Instant::now());
            if next_wait.is_zero() {
                next_wait = Duration::from_secs(3600);
            }
        }
    }

    fn work(self: &Arc<Self>, client: &TmuxControlClient, now: Instant) -> Duration {
        let mut next = Duration::ZERO;
        let mut later = |at: Instant| -> bool {
            if let Some(wait) = at.checked_duration_since(now)
                && !wait.is_zero()
            {
                if next.is_zero() || wait < next {
                    next = wait;
                }
                return true;
            }
            false
        };

        let (pane, cols, rows, pause, resize, nudge, panes, seed) = {
            let mut st = self.lock_state();
            let pane = st.target.clone();
            let cols = st.cols;
            let rows = st.rows;
            let pause = std::mem::take(&mut st.pause_due);
            let resize = std::mem::take(&mut st.resize_due);
            let nudge = std::mem::take(&mut st.nudge_due);
            let panes = st.panes_due && !later(st.panes_at);
            if panes {
                st.panes_due = false;
            }
            let mut seed = false;
            if st.held && !st.seeding {
                let mut delay = st.hold_delay;
                if st.key_pressed {
                    delay = delay.min(TMUX_HOLD_AFTER_KEY);
                }
                if st.seed_now || (!later(st.held_at + delay) && self.out.pending() == 0) {
                    seed = true;
                    st.seeding = true;
                    st.seed_now = false;
                }
            }
            (pane, cols, rows, pause, resize, nudge, panes, seed)
        };

        if pause {
            let cmd = format!("refresh-client -A {}", tmux_quote(&format!("{pane}:pause")));
            let _ = client.send(&cmd, 1, None);
        }
        if resize && !seed {
            let _ = client.send(&tmux_resize_command(cols, rows), 1, None);
        }
        if panes {
            let me = Arc::clone(self);
            let _ = client.send(
                "list-panes -s -F '#{pane_id}'",
                1,
                Some(Box::new(move |reply| me.panes_listed(reply))),
            );
        }
        if seed {
            let me = Arc::clone(self);
            let _ = client.send(
                &tmux_seed_command(&pane, cols, rows),
                TMUX_SEED_COMMANDS,
                Some(Box::new(move |reply| {
                    let lost = reply.lost;
                    if let Err(err) = me.seeded(reply, cols, rows)
                        && !lost
                    {
                        log::warn!("terminal: tmux screen redraw failed, trying again: {err}");
                    }
                })),
            );
        }
        if nudge {
            if rows > 2 {
                let _ = client.send(&tmux_resize_command(cols, rows - 1), 1, None);
            } else {
                let _ = client.send(&tmux_resize_command(cols + 1, rows), 1, None);
            }
            let _ = client.send(&tmux_resize_command(cols, rows), 1, None);
        }
        next
    }

    /// Updates the browser terminal dimensions and triggers an immediate redraw
    /// when receiving the initial browser size after attaching.
    pub fn resize(&self, cols: u16, rows: u16) {
        let cols = usize::from(cols);
        let rows = usize::from(rows);
        {
            let mut st = self.lock_state();
            let changed = st.cols != cols || st.rows != rows;
            st.cols = cols;
            st.rows = rows;
            if !st.first_size {
                st.resize_due = true;
            } else if st.held || changed {
                if !st.held {
                    st.held = true;
                    st.held_at = Instant::now();
                }
                st.seed_now = true;
            }
            st.first_size = false;
        }
        self.signal();
    }

    /// Writes typed bytes to the active pane via `send-keys -H`.
    pub fn write_input(&self, data: &[u8]) -> io::Result<usize> {
        let (pane, own_term, wake) = {
            let mut st = self.lock_state();
            let wake = st.held && !st.key_pressed;
            if wake {
                st.key_pressed = true;
            }
            (st.target.clone(), st.own_term, wake)
        };
        if wake {
            self.signal();
        }
        let keys = if own_term {
            translate_own_term_key(data)
        } else {
            data
        };
        let Some(client) = self.client() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "tmux control client not started",
            ));
        };
        for line in tmux_send_keys_lines(&pane, keys) {
            client
                .send(&line, 1, None)
                .map_err(|err| io::Error::new(io::ErrorKind::BrokenPipe, err))?;
        }
        Ok(data.len())
    }

    /// Detaches by killing the `tmux -C` client and closing the output queue.
    pub fn close(&self) {
        self.out.close();
        if let Some(client) = self.client() {
            client.kill();
        }
        self.signal();
    }
}

/// `std::io::Write` adapter forwarding input to [`TmuxControlTerminal::write_input`].
pub struct TmuxControlWriter(pub Arc<TmuxControlTerminal>);

impl Write for TmuxControlWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_input(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
