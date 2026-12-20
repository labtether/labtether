//! Creates or attaches to a named tmux session in control mode (`tmux -u -C`),
//! ported from Go's `internal/agentcore/remoteaccess/tmux_control_start.go`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use labtether_agent_security::{CommandPolicy, RunRequest};

use super::tmux_client::{ERR_TMUX_CLIENT_ENDED, TmuxControlClient, TmuxReply};
use super::tmux_output::{TMUX_OUTPUT_CHUNK_BYTES, TMUX_OUTPUT_DRAIN_TIMEOUT, TmuxOutputReader};
use super::tmux_protocol::{
    tmux_first_pane, tmux_literal_format, tmux_quote, tmux_sanitized_session_name,
    tmux_supports_control,
};
use super::tmux_seed::{TMUX_HISTORY_LINES, TMUX_TERM_OPTION};
use super::tmux_terminal::{
    TMUX_PAUSE_AFTER_SECONDS, TmuxControlTerminal, TmuxControlWriter, tmux_resize_command,
};

const TMUX_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const TMUX_START_TIMEOUT: Duration = Duration::from_secs(8);
const TMUX_INNER_TERM: &str = "xterm-256color";
const TMUX_PLACEHOLDER: &str = "exec sleep 60";
const TMUX_FRESH_TERMINAL: &[u8] =
    b"\x18\x1b[?47l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?2004l\x1b[?1l\x1b>\x1b[4l\x1b[?7h\x1b[?25h\x1b[0m";

/// Error indicating tmux is too old (< 3.2) for control mode; caller falls back
/// quietly to the PTY attach path.
pub enum TmuxControlStartError {
    Unsupported,
    Failed(String),
}

/// Started control-mode terminal handles ready to plug into `TerminalSession`.
pub struct StartedTmuxControl {
    pub terminal: Arc<TmuxControlTerminal>,
    pub client: Arc<TmuxControlClient>,
    pub reader: TmuxOutputReader,
    pub writer: TmuxControlWriter,
    pub output_chunk: usize,
    pub drain_timeout: Duration,
}

type TmuxRunFn<'a> = &'a dyn Fn(&[String]) -> Result<String, (String, String)>;

/// Options for starting or attaching to a tmux control-mode session.
pub struct TmuxControlStartOptions<'a> {
    pub tmux_path: &'a str,
    pub session: &'a str,
    pub dir: &'a str,
    pub cols: u16,
    pub rows: u16,
    pub extra_env: &'a [(String, String)],
    pub cancelled: &'a AtomicBool,
}

/// Starts or attaches to `opts.session` via `tmux -u -C`. On any error, kills
/// any newly created placeholder session so the caller can safely fall back to PTY.
pub fn start_tmux_control_terminal(
    policy: &CommandPolicy,
    opts: &TmuxControlStartOptions<'_>,
) -> Result<StartedTmuxControl, TmuxControlStartError> {
    let tmux_path = opts.tmux_path;
    let session = opts.session;
    let dir = opts.dir;
    let cols = opts.cols;
    let rows = opts.rows;
    let extra_env = opts.extra_env;
    let cancelled = opts.cancelled;
    let mut env = vec![("TERM".to_owned(), TMUX_INNER_TERM.to_owned())];
    env.extend(extra_env.iter().cloned());
    let clean_dir = if dir.contains(['\r', '\n']) { "" } else { dir };

    let run = |args: &[String]| -> Result<String, (String, String)> {
        let mut req = RunRequest::new(tmux_path, args.iter().cloned());
        req.timeout = Some(TMUX_COMMAND_TIMEOUT);
        req.output_limit = 64 << 10;
        req.env_overrides = env.clone();
        if !clean_dir.is_empty() {
            req.current_dir = Some(PathBuf::from(clean_dir));
        }
        match policy.run(&req) {
            Ok(fin) => {
                let text = String::from_utf8_lossy(&fin.output).trim().to_owned();
                if fin.succeeded() {
                    Ok(text)
                } else {
                    Err((text, format!("exit status {}", fin.status)))
                }
            }
            Err(err) => Err((String::new(), err.to_string())),
        }
    };

    let version_args = vec!["-V".to_owned()];
    match run(&version_args) {
        Ok(ver) if tmux_supports_control(&ver) => {}
        _ => return Err(TmuxControlStartError::Unsupported),
    }

    if cancelled.load(Ordering::Acquire) {
        return Err(TmuxControlStartError::Failed("cancelled".to_owned()));
    }

    let (session_id, placeholder) = tmux_create_session(&run, session, clean_dir, cols, rows)
        .map_err(TmuxControlStartError::Failed)?;
    let created = !placeholder.is_empty();
    let abandon = || {
        if created {
            let args = vec![
                "kill-session".to_owned(),
                "-t".to_owned(),
                session_id.clone(),
            ];
            let _ = run(&args);
        }
    };

    let mut attach_req =
        RunRequest::new(tmux_path, ["-u", "-C", "attach-session", "-t", &session_id]);
    attach_req.env_overrides = env.clone();
    if !clean_dir.is_empty() {
        attach_req.current_dir = Some(PathBuf::from(clean_dir));
    }

    let terminal =
        TmuxControlTerminal::new(session_id.clone(), usize::from(cols), usize::from(rows));
    let notify_term = Arc::clone(&terminal);
    let end_term = Arc::clone(&terminal);
    let client = match TmuxControlClient::start(
        policy,
        &attach_req,
        Box::new(move |line| notify_term.notify(line)),
        Box::new(move || {
            end_term.out.end();
            end_term.signal();
        }),
    ) {
        Ok(client) => client,
        Err(err) => {
            abandon();
            return Err(TmuxControlStartError::Failed(err.to_string()));
        }
    };
    terminal.set_client(Arc::clone(&client));

    let init_res = if created {
        start_shell(&terminal, &client, clean_dir, &placeholder, cancelled)
    } else {
        attach_pane(&terminal, &client, cancelled)
    };
    if let Err(err) = init_res {
        client.kill();
        client.wait_done();
        abandon();
        return Err(TmuxControlStartError::Failed(format!(
            "tmux control mode: {err}"
        )));
    }

    let mgr_term = Arc::clone(&terminal);
    let _ = thread::Builder::new()
        .name("tmux-control-manage".to_owned())
        .spawn(move || mgr_term.manage());

    let reader = TmuxOutputReader(Arc::clone(&terminal.out));
    let writer = TmuxControlWriter(Arc::clone(&terminal));
    Ok(StartedTmuxControl {
        terminal,
        client,
        reader,
        writer,
        output_chunk: TMUX_OUTPUT_CHUNK_BYTES,
        drain_timeout: TMUX_OUTPUT_DRAIN_TIMEOUT,
    })
}

fn tmux_create_session(
    run: TmuxRunFn<'_>,
    session: &str,
    dir: &str,
    cols: u16,
    rows: u16,
) -> Result<(String, String), String> {
    let mut args = vec![
        "new-session".to_owned(),
        "-d".to_owned(),
        "-P".to_owned(),
        "-F".to_owned(),
        "#{session_id} #{window_id}".to_owned(),
        "-s".to_owned(),
        session.to_owned(),
        "-x".to_owned(),
        cols.to_string(),
        "-y".to_owned(),
        rows.to_string(),
    ];
    if !dir.is_empty() {
        args.push("-c".to_owned());
        args.push(tmux_literal_format(dir));
    }
    args.push(TMUX_PLACEHOLDER.to_owned());

    match run(&args) {
        Ok(out) => {
            let fields: Vec<&str> = out.split_whitespace().collect();
            if fields.len() != 2 || !fields[0].starts_with('$') || !fields[1].starts_with('@') {
                let kill = vec![
                    "kill-session".to_owned(),
                    "-t".to_owned(),
                    format!("={session}"),
                ];
                let _ = run(&kill);
                return Err(format!("unexpected tmux new-session output {out:?}"));
            }
            Ok((fields[0].to_owned(), fields[1].to_owned()))
        }
        Err((out, err)) => {
            if !out.contains("duplicate session") {
                let detail = if out.is_empty() { err } else { out };
                return Err(format!("tmux new-session: {detail}"));
            }
            let list_args = vec![
                "list-sessions".to_owned(),
                "-F".to_owned(),
                "#{session_id} #{session_name}".to_owned(),
            ];
            let list = run(&list_args).map_err(|(l_out, l_err)| {
                let detail = if l_out.is_empty() { l_err } else { l_out };
                format!("tmux list-sessions: {detail}")
            })?;
            let sanitized = tmux_sanitized_session_name(session);
            for line in list.lines() {
                if let Some((candidate, name)) = line.split_once(' ')
                    && (name == session || name == sanitized)
                {
                    return Ok((candidate.to_owned(), String::new()));
                }
            }
            Err(format!("tmux session {session:?} not found"))
        }
    }
}

fn start_shell(
    terminal: &Arc<TmuxControlTerminal>,
    client: &TmuxControlClient,
    dir: &str,
    placeholder: &str,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    let (cols, rows) = {
        let st = terminal
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (st.cols, st.rows)
    };
    let setup = format!(
        "refresh-client -f pause-after={TMUX_PAUSE_AFTER_SECONDS} ; {} ; display-message -p '#{{history-limit}}'",
        tmux_resize_command(cols, rows)
    );
    let reply = client.call(&setup, 3, TMUX_START_TIMEOUT, cancelled)?;
    let mut options =
        format!("set-option status off ; set-option {TMUX_TERM_OPTION} {TMUX_INNER_TERM}");
    let mut commands = 2usize;
    let limit = reply.first(2).trim().parse::<usize>().ok();
    if limit.is_none_or(|n| n < TMUX_HISTORY_LINES) {
        options = format!("set-option history-limit {TMUX_HISTORY_LINES} ; {options}");
        commands = 3;
    }
    client.call(&options, commands, TMUX_START_TIMEOUT, cancelled)?;

    let mut window = format!("new-window -d -P -F '#{{pane_id}}' -e TERM={TMUX_INNER_TERM}");
    if !dir.is_empty() {
        window.push_str(" -c ");
        window.push_str(&tmux_quote(&tmux_literal_format(dir)));
    }
    let line = format!("{window} ; kill-window -t {placeholder}");
    let term = Arc::clone(terminal);
    call_then(
        client,
        &line,
        2,
        TMUX_START_TIMEOUT,
        cancelled,
        move |reply| {
            let pane = reply
                .blocks
                .first()
                .and_then(|lines| tmux_first_pane(lines))
                .ok_or_else(|| "tmux did not name the new pane".to_owned())?;
            term.out.add_screen(TMUX_FRESH_TERMINAL);
            {
                let mut r = term
                    .reader
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                r.pane = pane.clone();
                r.live = true;
            }
            {
                let mut st = term
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                st.target = pane;
                st.live_since = Instant::now();
            }
            Ok(())
        },
    )
}

fn attach_pane(
    terminal: &Arc<TmuxControlTerminal>,
    client: &TmuxControlClient,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    let pause_cmd = format!("refresh-client -f pause-after={TMUX_PAUSE_AFTER_SECONDS}");
    client.call(&pause_cmd, 1, TMUX_START_TIMEOUT, cancelled)?;
    let term = Arc::clone(terminal);
    let res = call_then(
        client,
        "list-panes -s -F '#{pane_id}'",
        1,
        TMUX_START_TIMEOUT,
        cancelled,
        move |reply| {
            let pane = reply
                .blocks
                .first()
                .and_then(|lines| tmux_first_pane(lines))
                .ok_or_else(|| "tmux session has no pane".to_owned())?;
            {
                let mut r = term
                    .reader
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                r.pane = pane.clone();
            }
            {
                let mut st = term
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                st.target = pane;
                st.held = true;
                st.first_size = true;
                st.nudge_after = true;
                st.held_at = Instant::now();
            }
            Ok(())
        },
    );
    terminal.signal();
    res
}

fn call_then(
    client: &TmuxControlClient,
    line: &str,
    commands: usize,
    timeout: Duration,
    cancelled: &AtomicBool,
    then: impl FnOnce(TmuxReply) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    let (tx, rx) = sync_channel(1);
    client.send(
        line,
        commands,
        Some(Box::new(move |reply| {
            let outcome = reply.err().and_then(|()| then(reply));
            let _ = tx.send(outcome);
        })),
    )?;
    let deadline = Instant::now() + timeout;
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled".to_owned());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("tmux control startup timed out".to_owned());
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(outcome) => return outcome,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(ERR_TMUX_CLIENT_ENDED.to_owned());
            }
        }
    }
}
