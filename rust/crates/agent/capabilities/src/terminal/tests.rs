//! Risk-driven unit and live-PTY tests for the Linux terminal capability.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use data_encoding::BASE64;
use labtether_agent_config::{Environment, HostFacts, load};
use labtether_agent_core::ReplySink;
use labtether_agent_core::outbox::SendError;
use labtether_agent_platform::look_path;
use labtether_agent_security::CommandPolicy;
use labtether_protocol::{
    CommandResultData, MSG_COMMAND_RESULT, MSG_TERMINAL_CLOSE, MSG_TERMINAL_CLOSED,
    MSG_TERMINAL_DATA, MSG_TERMINAL_PROBED, MSG_TERMINAL_RESIZE, MSG_TERMINAL_START,
    MSG_TERMINAL_STARTED, MSG_TERMINAL_TMUX_KILL, Message, TerminalCloseData, TerminalDataPayload,
    TerminalProbeResponse, TerminalResizeData, TerminalStartData, TerminalStartedData,
    TerminalTmuxKillData,
};

use super::TerminalManager;
use super::session::handle_terminal_probe;
use super::stream_input::{ERR_BACKLOG, MAX_QUEUED_MESSAGES, StreamInputWriter};
use super::tmux_kill::handle_terminal_tmux_kill;
use super::tmux_output::TmuxOutputQueue;
use super::tmux_protocol::{
    append_tmux_unescaped, tmux_first_pane, tmux_guard_is_own, tmux_guard_stamp,
    tmux_literal_format, tmux_output_line, tmux_quote, tmux_sanitized_session_name,
    tmux_send_keys_lines, tmux_start_args, tmux_supports_control,
};
use super::tmux_queries::TerminalQueryFilter;
use super::tmux_seed::{
    TMUX_HISTORY_LINES, TmuxSeedViews, parse_tmux_pane_state, render_tmux_seed, tmux_seed_command,
};

#[derive(Default)]
struct RecordingSink {
    messages: Mutex<Vec<Message>>,
    changed: Condvar,
    closed: AtomicBool,
}

impl RecordingSink {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn wait_for<F>(&self, timeout: Duration, mut pred: F) -> Option<Message>
    where
        F: FnMut(&Message) -> bool,
    {
        let deadline = Instant::now() + timeout;
        let mut guard = self.messages.lock().unwrap();
        loop {
            if let Some(found) = guard.iter().find(|m| pred(m)) {
                return Some(found.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let (next, _) = self.changed.wait_timeout(guard, left).unwrap();
            guard = next;
        }
    }

    fn collect_output(&self, session_id: &str) -> String {
        let guard = self.messages.lock().unwrap();
        let mut bytes = Vec::new();
        for msg in guard.iter() {
            if msg.r#type == MSG_TERMINAL_DATA
                && let Ok(payload) = msg.decode::<TerminalDataPayload>()
                && payload.session_id == session_id
                && let Ok(raw) = BASE64.decode(payload.data.as_bytes())
            {
                bytes.extend_from_slice(&raw);
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl ReplySink for RecordingSink {
    fn send(&self, message: &Message) -> Result<(), SendError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(SendError::Closed);
        }
        self.messages.lock().unwrap().push(message.clone());
        self.changed.notify_all();
        Ok(())
    }

    fn try_send(&self, message: &Message) -> Result<(), SendError> {
        self.send(message)
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn to_arc(&self) -> Arc<dyn ReplySink> {
        panic!("test uses Arc<RecordingSink> directly")
    }
}

struct ArcSink(Arc<RecordingSink>);

impl ReplySink for ArcSink {
    fn send(&self, message: &Message) -> Result<(), SendError> {
        self.0.send(message)
    }

    fn try_send(&self, message: &Message) -> Result<(), SendError> {
        self.0.try_send(message)
    }

    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    fn to_arc(&self) -> Arc<dyn ReplySink> {
        Arc::clone(&self.0) as Arc<dyn ReplySink>
    }
}

fn default_policy() -> Arc<CommandPolicy> {
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    let env = Environment::from_pairs(vec![("PATH".to_owned(), path)]);
    let host = HostFacts {
        hostname: "nas01".into(),
        version: "0.1.0".into(),
    };
    let settings = load(&env, &host).unwrap().settings;
    Arc::new(CommandPolicy::new(&settings.command_security, &env))
}

// Fault: wrong tmux version gate or wire parser breaks control-mode selection
// or drops/corrupts pane output bytes.
#[test]
fn tmux_protocol_parses_versions_guards_output_and_send_keys() {
    assert!(tmux_supports_control("tmux 3.2"));
    assert!(tmux_supports_control("tmux 3.5a"));
    assert!(tmux_supports_control("tmux next-3.6"));
    assert!(tmux_supports_control("tmux 4.0"));
    assert!(!tmux_supports_control("tmux 3.1c"));
    assert!(!tmux_supports_control("tmux 2.9a"));
    assert!(!tmux_supports_control("not-tmux"));

    let stamp = tmux_guard_stamp(b"%begin 1700000000 42 1", "%begin").unwrap();
    assert_eq!(stamp, b"1700000000 42 1");
    assert!(tmux_guard_is_own(stamp));
    assert!(!tmux_guard_is_own(b"1700000000 42 0"));

    assert_eq!(
        tmux_output_line(b"%output %3 hello\\012"),
        Some((b"%3".as_slice(), b"hello\\012".as_slice()))
    );
    assert_eq!(
        tmux_output_line(b"%extended-output %3 12 : hi\\134there"),
        Some((b"%3".as_slice(), b"hi\\134there".as_slice()))
    );
    assert_eq!(
        tmux_output_line(b"%extended-output %3 : direct"),
        Some((b"%3".as_slice(), b"direct".as_slice()))
    );

    let mut unescaped = Vec::new();
    append_tmux_unescaped(&mut unescaped, b"a\\033[31m\\134b\\012");
    assert_eq!(unescaped, b"a\x1b[31m\\b\n");

    let keys = tmux_send_keys_lines("%1", b"hi\r");
    assert_eq!(keys, vec!["send-keys -t %1 -H 68 69 0d"]);
    assert_eq!(tmux_quote("a'b"), r"'a'\''b'");
    assert_eq!(tmux_literal_format("/home/#user"), "/home/##user");
    assert_eq!(tmux_sanitized_session_name("a.b:c"), "a_b_c");
    assert_eq!(
        tmux_start_args("lt-1", "/home/demo"),
        vec![
            "new-session",
            "-A",
            "-s",
            "lt-1",
            "-c",
            "/home/demo",
            ";",
            "set-option",
            "status",
            "off"
        ]
    );
    assert_eq!(
        tmux_first_pane(&[b"ignore".to_vec(), b"%12".to_vec(), b"%15".to_vec()]),
        Some("%12".to_owned())
    );
}

// Fault: leaking terminal query sequences through control mode causes the
// browser terminal to answer twice and inject stray characters at the prompt.
#[test]
fn query_filter_strips_split_queries_and_preserves_normal_ansi() {
    let mut filter = TerminalQueryFilter::default();
    let mut out = Vec::new();
    // Normal SGR color, split CSI 6n query, OSC 11=? query, normal OSC title, DCS DECRQSS.
    let part1 = b"ok\x1b[32mhi\x1b[6";
    let part2 = b"n\x1b]11;?\x07\x1b]0;shell\x07\x1bP$qm\x1b\\done";
    filter.apply(&mut out, part1);
    filter.apply(&mut out, part2);
    assert_eq!(out, b"ok\x1b[32mhi\x1b]0;shell\x07done");
}

// Fault: bad seed state parsing or missing background reset smears colors
// across newlines or drops alternate-screen state on re-attach.
#[test]
fn tmux_seed_renders_normal_bg_carryover_and_alternate_screen() {
    let cmd = tmux_seed_command("%2", 80, 24);
    assert!(cmd.contains(&format!("-S -{TMUX_HISTORY_LINES}")));
    assert!(cmd.contains("refresh-client -C 80x24"));

    let line = "w=80 h=24 cx=3 cy=1 hist=2 alt=0 sx=0 sy=0 cur=1 ins=0 kc=0 kp=0 wrap=1 m0=0 m2=0 m3=0 msgr=0 mutf=0 top=0 bot=23 bp= term=xterm-256color cmd=-bash";
    let state = parse_tmux_pane_state(line).unwrap();
    assert!(state.paste_bracketed());
    let views = TmuxSeedViews {
        flow: vec![b"\x1b[44mblue".to_vec(), b"next".to_vec()],
        ..Default::default()
    };
    let rendered = render_tmux_seed(&state, &views, 80, 24);
    let text = String::from_utf8_lossy(&rendered);
    assert!(text.contains("\x1b[44mblue\x1b[49m\r\n\x1b[44mnext"));
    assert!(text.contains("\x1b[?2004h"));

    let alt_line = "w=80 h=24 cx=0 cy=0 hist=1 alt=1 sx=2 sy=3 cur=0 ins=0 kc=1 kp=0 wrap=1 m0=1 m2=0 m3=0 msgr=1 mutf=0 top=1 bot=20 bp=0 term= cmd=vim";
    let alt_state = parse_tmux_pane_state(alt_line).unwrap();
    assert!(!alt_state.paste_bracketed());
    let alt_views = TmuxSeedViews {
        rows: vec![b"vim-row-0".to_vec()],
        history: vec![b"hist-0".to_vec()],
        saved: vec![b"prompt$".to_vec()],
        ..Default::default()
    };
    let alt_rendered = render_tmux_seed(&alt_state, &alt_views, 80, 24);
    let alt_text = String::from_utf8_lossy(&alt_rendered);
    assert!(alt_text.contains("\x1b[?1049h\x1b)0"));
    assert!(alt_text.contains("\x1b[2;21r"));
    assert!(alt_text.contains("\x1b[?25l"));
    assert!(alt_text.contains("\x1b[?1000h"));
    assert!(alt_text.contains("\x1b[?1006h"));
}

// Fault: input backlog overflow silently drops keystrokes instead of closing
// the session with the reason, or typing into a busy program ends it.
#[test]
fn stream_input_overflow_triggers_failure_callback_and_reason() {
    struct BlockingWriter(Arc<(Mutex<bool>, Condvar)>);
    impl Write for BlockingWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let (lock, cond) = &*self.0;
            let mut release = lock.lock().unwrap();
            while !*release {
                release = cond.wait(release).unwrap();
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let failed = Arc::new(AtomicBool::new(false));
    let failed_flag = Arc::clone(&failed);
    let writer = StreamInputWriter::new(
        Box::new(BlockingWriter(Arc::clone(&gate))),
        Some(Arc::new(move |_| {
            failed_flag.store(true, Ordering::Release)
        })),
    );

    // First message occupies the writer thread; fill MAX_QUEUED_MESSAGES + 1 to overflow.
    for _ in 0..1000 {
        assert!(writer.enqueue(vec![b'x']).is_ok());
    }
    let mut saw_err = false;
    for _ in 0..=(MAX_QUEUED_MESSAGES + 2) {
        if writer.enqueue(vec![b'x'; 4096]).is_err() {
            saw_err = true;
            break;
        }
    }
    assert!(saw_err);
    assert!(failed.load(Ordering::Acquire));
    assert_eq!(writer.reason("fallback"), ERR_BACKLOG);

    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
}

// Fault: discard() drops a pending screen redraw along with live flood bytes.
#[test]
fn tmux_output_queue_preserves_screen_on_discard_and_drains_on_end() {
    let queue = TmuxOutputQueue::new();
    queue.add_screen(b"SCREEN");
    assert!(queue.add_live(b"LIVE-FLOOD"));
    queue.discard();
    queue.end();

    let mut buf = [0u8; 64];
    let n = queue.read_bytes(&mut buf);
    assert_eq!(&buf[..n], b"SCREEN");
    assert_eq!(queue.read_bytes(&mut buf), 0);
}

// Fault: PTY shell start/data/resize/close or probe fails on a real Linux host.
#[test]
fn live_pty_session_exchanges_io_resizes_and_closes() {
    let policy = default_policy();
    let probe = handle_terminal_probe(&policy).expect("probe message");
    assert_eq!(probe.r#type, MSG_TERMINAL_PROBED);
    let _parsed: TerminalProbeResponse = probe.decode().unwrap();

    let mgr = TerminalManager::new(policy);
    let sink = RecordingSink::new();
    let wrapped = ArcSink(Arc::clone(&sink));

    let start_msg = Message::with_data(
        MSG_TERMINAL_START,
        "pty-1",
        &TerminalStartData {
            session_id: "pty-1".to_owned(),
            cols: 80,
            rows: 24,
            shell: "/bin/sh".to_owned(),
            use_tmux: false,
            tmux_session: String::new(),
            serial_device: String::new(),
            baud_rate: 0,
        },
    )
    .unwrap();
    let (req, cancel) = mgr.reserve_start(&start_msg, &wrapped).expect("reserved");
    mgr.launch_reserved(req, cancel, wrapped.to_arc());

    let started = sink
        .wait_for(Duration::from_secs(5), |m| m.r#type == MSG_TERMINAL_STARTED)
        .expect("terminal.started");
    let started_data: TerminalStartedData = started.decode().unwrap();
    assert_eq!(started_data.session_id, "pty-1");
    assert!(!started_data.tmux_attached);

    let resize_msg = Message::with_data(
        MSG_TERMINAL_RESIZE,
        "pty-1",
        &TerminalResizeData {
            session_id: "pty-1".to_owned(),
            cols: 100,
            rows: 30,
        },
    )
    .unwrap();
    mgr.handle_resize(&resize_msg);

    let data_msg = Message::with_data(
        MSG_TERMINAL_DATA,
        "pty-1",
        &TerminalDataPayload {
            session_id: "pty-1".to_owned(),
            data: BASE64.encode(b"echo LT_PTY_OK\nexit 0\n"),
        },
    )
    .unwrap();
    mgr.handle_data(&data_msg);

    let closed = sink
        .wait_for(Duration::from_secs(5), |m| m.r#type == MSG_TERMINAL_CLOSED)
        .expect("terminal.closed");
    let close_data: TerminalCloseData = closed.decode().unwrap();
    assert_eq!(close_data.session_id, "pty-1");
    assert_eq!(close_data.reason, "shell exited");
    let output = sink.collect_output("pty-1");
    assert!(
        output.contains("LT_PTY_OK"),
        "expected LT_PTY_OK in PTY output, got {output:?}"
    );
}

// Fault: tmux control mode fails to persist across detach/re-attach or
// terminal.tmux_kill fails to clean up a saved session.
#[test]
fn tmux_control_mode_persists_across_detach_and_kills_cleanly() {
    let policy = default_policy();
    if look_path("tmux", policy.search_path()).is_err() {
        return;
    }
    let base = crate::tests::short_temp_base();
    let tmp = base.join(format!("lt-tmux-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let tmux_env = vec![("TMUX_TMPDIR".to_owned(), tmp.to_string_lossy().into_owned())];
    let mgr = TerminalManager::with_tmux_env(Arc::clone(&policy), tmux_env.clone());
    let sink = RecordingSink::new();
    let wrapped = ArcSink(Arc::clone(&sink));
    let session_name = format!("lt-ctrl-{}", std::process::id());

    let start_msg = Message::with_data(
        MSG_TERMINAL_START,
        "tm-1",
        &TerminalStartData {
            session_id: "tm-1".to_owned(),
            cols: 80,
            rows: 24,
            shell: String::new(),
            use_tmux: true,
            tmux_session: session_name.clone(),
            serial_device: String::new(),
            baud_rate: 0,
        },
    )
    .unwrap();
    let (req, cancel) = mgr.reserve_start(&start_msg, &wrapped).expect("reserved");
    mgr.launch_reserved(req, cancel, wrapped.to_arc());

    let started = sink
        .wait_for(Duration::from_secs(8), |m| m.r#type == MSG_TERMINAL_STARTED)
        .expect("tmux terminal.started");
    let started_data: TerminalStartedData = started.decode().unwrap();
    assert!(started_data.tmux_attached);

    let data_msg = Message::with_data(
        MSG_TERMINAL_DATA,
        "tm-1",
        &TerminalDataPayload {
            session_id: "tm-1".to_owned(),
            data: BASE64.encode(b"echo LT_TMUX_PERSIST_OK\n"),
        },
    )
    .unwrap();
    mgr.handle_data(&data_msg);

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !sink.collect_output("tm-1").contains("LT_TMUX_PERSIST_OK") {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        sink.collect_output("tm-1").contains("LT_TMUX_PERSIST_OK"),
        "missing live tmux output: {:?}",
        sink.collect_output("tm-1")
    );

    // Detach first client; tmux session stays alive on the private server.
    let close_msg = Message::with_data(
        MSG_TERMINAL_CLOSE,
        "tm-1",
        &TerminalCloseData {
            session_id: "tm-1".to_owned(),
            reason: String::new(),
        },
    )
    .unwrap();
    mgr.handle_close(&close_msg);
    let _ = sink.wait_for(Duration::from_secs(5), |m| {
        m.r#type == MSG_TERMINAL_CLOSED && m.id == "tm-1"
    });

    // Clean up saved session via terminal.tmux_kill.
    let kill_msg = Message::with_data(
        MSG_TERMINAL_TMUX_KILL,
        "job-kill-1",
        &TerminalTmuxKillData {
            job_id: "job-kill-1".to_owned(),
            session_id: "tm-1".to_owned(),
            command_id: String::new(),
            tmux_session: session_name,
            timeout: 10,
        },
    )
    .unwrap();
    let reply = handle_terminal_tmux_kill(&policy, &tmux_env, &kill_msg).expect("kill result");
    assert_eq!(reply.r#type, MSG_COMMAND_RESULT);
    let res: CommandResultData = reply.decode().unwrap();
    assert_eq!(res.status, "succeeded", "kill output={}", res.output);

    mgr.close_all();
    let _ = std::fs::remove_dir_all(&tmp);
}
