//! The Processes page: `process.list` and `process.kill`, ported from Go's
//! `HandleProcessList` and `HandleProcessKill`
//! (`internal/agentcore/system/process.go`, `process_kill_unix.go`).
//!
//! `process.list` sorts by CPU (default) or memory, highest first, then keeps
//! the first `limit` (default 25, no upper bound in the agent; the Hub caps
//! it at 200). Go reads the list from `ps`; this agent reads `/proc` with
//! `ps`'s rules (see `labtether_agent_platform::procps`). Processes with equal
//! values keep PID order here; Go's sort is not stable, so its order among
//! equal values is whatever its sort leaves.
//!
//! `process.kill` refuses `pid <= 1` and delivers `SIGTERM` (default),
//! `SIGKILL`, `SIGINT`, or `SIGHUP` through safe `rustix::process::kill_process`,
//! replying on the incoming message's envelope ID. Advertised as
//! `cap_processes=list,kill`.

use std::cmp::Ordering;

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_platform::process as sys_process;
use labtether_agent_platform::processes::{self, ProcessRow};
use labtether_agent_platform::procps::TextMode;
use labtether_protocol::{
    MSG_PROCESS_KILL, MSG_PROCESS_KILL_RESULT, MSG_PROCESS_LIST, MSG_PROCESS_LISTED, Message,
    ProcessInfo, ProcessKillData, ProcessKillResultData, ProcessListData, ProcessListedData,
};

/// Go's defaults for an empty `sort_by` and a `limit` of 0 or less.
const DEFAULT_LIMIT: i64 = 25;

pub(crate) fn text_mode(settings: &Settings) -> TextMode {
    if settings.utf8_locale {
        TextMode::Utf8
    } else {
        TextMode::Plain
    }
}

/// Only the list.
pub fn register_list(features: &mut Features, settings: &Settings) {
    let mode = text_mode(settings);
    features.on_request(
        MSG_PROCESS_LIST,
        MSG_PROCESS_LISTED,
        request_id,
        move |request| answer(request, processes::process_list(mode)),
    );
}

pub fn register(features: &mut Features, settings: &Settings) {
    register_list(features, settings);
    features.on_message(MSG_PROCESS_KILL, |message| {
        handle_kill(message, sys_process::kill_process)
    });
}

fn request_id(request: &ProcessListData) -> &str {
    &request.request_id
}

/// Go's `HandleProcessKill`: replies with the envelope ID (`message.id`),
/// drops payloads that do not decode, refuses `pid <= 1`, and signals via
/// `kill`.
pub(crate) fn handle_kill<F>(message: &Message, kill: F) -> Option<Message>
where
    F: FnOnce(i64, &str) -> Result<(), String>,
{
    let req: ProcessKillData = match message.decode() {
        Ok(decoded) => decoded,
        Err(error) => {
            log::warn!("process: invalid process.kill request: {error}");
            return None;
        }
    };
    let result = answer_kill(&req, kill);
    match Message::with_data(MSG_PROCESS_KILL_RESULT, &message.id, &result) {
        Ok(reply) => Some(reply),
        Err(error) => {
            log::warn!("process: failed to marshal process.kill_result: {error}");
            None
        }
    }
}

pub(crate) fn answer_kill<F>(req: &ProcessKillData, kill: F) -> ProcessKillResultData
where
    F: FnOnce(i64, &str) -> Result<(), String>,
{
    if req.pid <= 1 {
        return ProcessKillResultData {
            pid: req.pid,
            success: false,
            error: "refusing to signal PID <= 1".to_owned(),
        };
    }
    match kill(req.pid, &req.signal) {
        Ok(()) => ProcessKillResultData {
            pid: req.pid,
            success: true,
            error: String::new(),
        },
        Err(error) => ProcessKillResultData {
            pid: req.pid,
            success: false,
            error,
        },
    }
}

fn process_info(row: ProcessRow) -> ProcessInfo {
    ProcessInfo {
        pid: row.pid,
        name: row.name,
        user: row.user,
        cpu_pct: row.cpu_pct,
        mem_pct: row.mem_pct,
        mem_rss: row.mem_rss,
        command: row.command,
    }
}

fn descending(a: f64, b: f64) -> Ordering {
    b.partial_cmp(&a).unwrap_or(Ordering::Equal)
}

/// The reply for `request`: the list sorted and cut as Go does, or the
/// error and no processes.
pub(crate) fn answer(
    request: ProcessListData,
    list: std::io::Result<Vec<ProcessRow>>,
) -> ProcessListedData {
    let limit = if request.limit <= 0 {
        DEFAULT_LIMIT
    } else {
        request.limit
    };
    let (mut rows, error) = match list {
        Ok(rows) => (rows, String::new()),
        Err(error) => {
            log::warn!("process: failed to collect processes: {error}");
            (Vec::new(), error.to_string())
        }
    };
    if request.sort_by == "memory" {
        rows.sort_by(|a, b| descending(a.mem_pct, b.mem_pct));
    } else {
        rows.sort_by(|a, b| descending(a.cpu_pct, b.cpu_pct));
    }
    rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    ProcessListedData {
        request_id: request.request_id,
        processes: rows.into_iter().map(process_info).collect(),
        error,
    }
}
