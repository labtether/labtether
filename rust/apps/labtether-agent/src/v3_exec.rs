//! The commands a v3 Hub may run on this device: a read-only diagnostic
//! allowlist answered in-process, and the fixed `sysop.*` device commands in
//! [`crate::v3_actions`]. A command never starts a shell; a terminal is a
//! separate kind of request, answered by [`HubActions::terminals`].

use std::sync::Arc;
use std::time::Instant;

use labtether_agent_core::remote_view::RemoteView;
use labtether_agent_core::v3_loop::{
    LogQueue, V3CommandExecutor, V3FileService, V3StackService, V3Terminals,
};
use labtether_agent_core::ws_transport::AgentCommandReply;
use labtether_protocol::CommandRequestData;

use crate::v3_actions::HubActions;

const MAX_COMMAND_BYTES: usize = 512;
const MAX_ECHO_ARGS: usize = 32;
/// Followed by a secret that the Hub takes once, and by who wants to see the screen.
const OPEN_SCREEN: &str = "sysop.remote_view.open:";
const REJECTED_MESSAGE: &str = "command not permitted by agent policy";

/// Executes the allowlist and hands device commands to [`HubActions`].
pub struct HostCommandExecutor {
    hostname: String,
    version: String,
    started_at: Instant,
    actions: HubActions,
    screen: Option<Arc<RemoteView>>,
}

impl HostCommandExecutor {
    pub fn new(
        hostname: String,
        version: String,
        actions: HubActions,
        screen: Option<Arc<RemoteView>>,
    ) -> Self {
        Self {
            hostname,
            version,
            started_at: Instant::now(),
            actions,
            screen,
        }
    }

    /// Commands run on a thread of their own, so this one may wait.
    fn open_screen(&self, request: &str) -> AgentCommandReply {
        let opened = match &self.screen {
            Some(screen) => tokio::runtime::Handle::current().block_on(screen.open(request)),
            None => Err("Remote View is not set up on this device.".to_owned()),
        };
        match opened {
            Ok(()) => ok_reply(String::new()),
            Err(reason) => AgentCommandReply {
                status: "failed".to_owned(),
                output: reason,
                exit_code: Some(1),
            },
        }
    }
}

impl V3CommandExecutor for HostCommandExecutor {
    fn execute(&self, command: CommandRequestData) -> AgentCommandReply {
        let raw = command.command.as_str();
        if let Some(request) = raw.strip_prefix(OPEN_SCREEN) {
            return self.open_screen(request);
        }
        if let Some(reply) = self.actions.run(raw) {
            return reply;
        }
        if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return rejected_reply();
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_COMMAND_BYTES || has_shell_metachar(trimmed) {
            return rejected_reply();
        }

        let tokens: Vec<&str> = trimmed.split_ascii_whitespace().collect();
        let Some((&program, args)) = tokens.split_first() else {
            return rejected_reply();
        };

        match program {
            "version" if args.is_empty() => {
                ok_reply(format!("labtether-agent-rs {}", self.version))
            }
            "hostname" if args.is_empty() => {
                let host = if self.hostname.is_empty() {
                    "unknown".to_owned()
                } else {
                    self.hostname.clone()
                };
                ok_reply(host)
            }
            "whoami" if args.is_empty() => ok_reply(current_username()),
            "uptime" if args.is_empty() => read_uptime(self.started_at),
            "uname" if is_allowed_uname_args(args) => read_uname(args, &self.hostname),
            "echo" if args.len() <= MAX_ECHO_ARGS && args.iter().all(|a| is_safe_echo_arg(a)) => {
                ok_reply(args.join(" "))
            }
            _ => rejected_reply(),
        }
    }

    fn terminals(&self) -> Option<Arc<dyn V3Terminals>> {
        self.actions.terminals()
    }

    fn files(&self) -> Option<Arc<dyn V3FileService>> {
        self.actions.files()
    }

    fn stacks(&self) -> Option<Arc<dyn V3StackService>> {
        self.actions.stacks()
    }

    fn logs(&self) -> Option<Arc<LogQueue>> {
        self.actions.logs()
    }

    fn open_sessions(&self) -> usize {
        let shells = self.terminals().map_or(0, |shells| shells.open());
        let screens = self.screen.as_ref().map_or(0, |view| view.open_screens());
        shells + screens
    }
}

fn has_shell_metachar(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c,
            ';' | '|'
                | '&'
                | '$'
                | '`'
                | '>'
                | '<'
                | '('
                | ')'
                | '{'
                | '}'
                | '\\'
                | '"'
                | '\''
                | '*'
                | '?'
                | '['
                | ']'
                | '~'
                | '#'
                | '!'
                | '%'
        )
    })
}

fn is_allowed_uname_args(args: &[&str]) -> bool {
    matches!(args, [] | ["-a" | "-s" | "-n" | "-r" | "-m"])
}

fn is_safe_echo_arg(arg: &str) -> bool {
    !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | ':' | '/' | ',' | '=' | '+' | '@')
        })
}

fn current_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .map(|value| value.trim().to_owned())
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn ok_reply(output: String) -> AgentCommandReply {
    AgentCommandReply {
        status: "ok".to_owned(),
        output,
        exit_code: Some(0),
    }
}

pub(crate) fn rejected_reply() -> AgentCommandReply {
    AgentCommandReply {
        status: "rejected".to_owned(),
        output: REJECTED_MESSAGE.to_owned(),
        exit_code: Some(126),
    }
}

fn kernel_release() -> String {
    #[cfg(target_os = "linux")]
    if let Ok(raw) = std::fs::read_to_string("/proc/sys/kernel/osrelease") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(release) = labtether_agent_platform::kernel_release() {
        return release;
    }
    #[cfg(target_os = "windows")]
    if let Ok(info) = labtether_agent_platform::windows::read_windows_host_info()
        && !info.os_build.is_empty()
    {
        return info.os_build;
    }
    "unknown".to_owned()
}

fn read_uname(args: &[&str], hostname: &str) -> AgentCommandReply {
    let host = if hostname.is_empty() {
        "unknown"
    } else {
        hostname
    };
    let text = match args {
        [] | ["-s"] => std::env::consts::OS.to_owned(),
        ["-m"] => std::env::consts::ARCH.to_owned(),
        ["-n"] => host.to_owned(),
        ["-r"] => kernel_release(),
        ["-a"] => format!(
            "{} {} {} {}",
            std::env::consts::OS,
            host,
            kernel_release(),
            std::env::consts::ARCH
        ),
        _ => return rejected_reply(),
    };
    ok_reply(text)
}

#[cfg(target_os = "linux")]
fn read_uptime(started_at: Instant) -> AgentCommandReply {
    if let Ok(raw) = std::fs::read_to_string("/proc/uptime")
        && let Some(secs) = raw
            .split_ascii_whitespace()
            .next()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|s| s.is_finite() && *s >= 0.0)
    {
        return ok_reply(format!("up {}s", secs.floor() as u64));
    }
    ok_reply(format!("agent up {}s", started_at.elapsed().as_secs()))
}

#[cfg(target_os = "windows")]
fn read_uptime(started_at: Instant) -> AgentCommandReply {
    match labtether_agent_platform::windows::read_windows_uptime_seconds() {
        Ok(secs) => ok_reply(format!("up {secs}s")),
        Err(_) => ok_reply(format!("agent up {}s", started_at.elapsed().as_secs())),
    }
}

#[cfg(target_os = "macos")]
fn read_uptime(started_at: Instant) -> AgentCommandReply {
    match labtether_agent_platform::uptime_seconds() {
        Ok(secs) => ok_reply(format!("up {secs}s")),
        Err(_) => ok_reply(format!("agent up {}s", started_at.elapsed().as_secs())),
    }
}
