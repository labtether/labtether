//! Health check for `labtether-agent-rs` containers: the Hub connection in v3
//! mode, else the loopback `/healthz` of the local API.
//!
//! Replaces `curl` and `/bin/sh` inside `Dockerfile.agent` so the runtime image
//! stays minimal and non-root without external HTTP utilities.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::process::ExitCode;
use std::time::Duration;

use labtether_agent_config::Environment;

use crate::{v3_mode, v3_status};

const DEFAULT_BIND_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 8090;
const DEFAULT_TIMEOUT_SECS: u64 = 4;
const MAX_TIMEOUT_SECS: u64 = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentHealthcheckConfig {
    pub host: String,
    pub port: u16,
    pub timeout: Duration,
}

pub fn maybe_run(args: &[String], hub_env: &Environment) -> Option<ExitCode> {
    let first = args.first()?.trim();
    if !first.eq_ignore_ascii_case("healthcheck") {
        return None;
    }
    let cfg = match parse_args_with_env(&args[1..], |k| std::env::var(k).ok()) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("labtether-agent-rs: {err}");
            return Some(ExitCode::from(2));
        }
    };
    // v3 mode runs no local API; its status file holds the connection.
    let result = if v3_mode::is_v3_requested(hub_env) {
        v3_status::is_connected(&v3_status::path(hub_env))
    } else {
        probe(&cfg)
    };
    match result {
        Ok(()) => Some(ExitCode::SUCCESS),
        Err(err) => {
            eprintln!("labtether-agent-rs: healthcheck failed: {err}");
            Some(ExitCode::FAILURE)
        }
    }
}

pub fn parse_args_with_env<F>(args: &[String], env_get: F) -> Result<AgentHealthcheckConfig, String>
where
    F: Fn(&str) -> Option<String>,
{
    let mut timeout_secs = DEFAULT_TIMEOUT_SECS;
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx].as_str();
        if arg == "--timeout-secs" {
            idx += 1;
            let raw = args
                .get(idx)
                .ok_or_else(|| "missing value for --timeout-secs".to_owned())?;
            timeout_secs = parse_timeout(raw)?;
        } else if let Some(raw) = arg.strip_prefix("--timeout-secs=") {
            timeout_secs = parse_timeout(raw)?;
        } else {
            return Err(format!("unknown healthcheck argument: {arg}"));
        }
        idx += 1;
    }

    let host = resolve_probe_host(env_get("LABTETHER_AGENT_LOCAL_BIND_ADDRESS").as_deref());
    let port = match env_get("AGENT_PORT")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        Some(raw) => raw
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| format!("invalid AGENT_PORT '{raw}'"))?,
        None => DEFAULT_PORT,
    };

    Ok(AgentHealthcheckConfig {
        host,
        port,
        timeout: Duration::from_secs(timeout_secs),
    })
}

fn parse_timeout(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    let secs = trimmed
        .parse::<u64>()
        .map_err(|_| format!("invalid --timeout-secs '{raw}'"))?;
    if !(1..=MAX_TIMEOUT_SECS).contains(&secs) {
        return Err(format!(
            "--timeout-secs must be between 1 and {MAX_TIMEOUT_SECS}"
        ));
    }
    Ok(secs)
}

fn resolve_probe_host(bind: Option<&str>) -> String {
    match bind.map(str::trim) {
        None | Some("" | "0.0.0.0" | "::" | "localhost" | "127.0.0.1" | "::1") => {
            DEFAULT_BIND_HOST.to_owned()
        }
        Some(other) => other.to_owned(),
    }
}

pub fn probe(cfg: &AgentHealthcheckConfig) -> Result<(), String> {
    let addr = resolve_socket_addr(&cfg.host, cfg.port)?;
    let mut stream = TcpStream::connect_timeout(&addr, cfg.timeout)
        .map_err(|err| format!("connect {addr}: {err}"))?;
    let _ = stream.set_read_timeout(Some(cfg.timeout));
    let _ = stream.set_write_timeout(Some(cfg.timeout));

    let req = format!(
        "GET /healthz HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
        cfg.host, cfg.port
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|err| format!("write request: {err}"))?;

    let mut buf = [0_u8; 512];
    let n = stream
        .read(&mut buf)
        .map_err(|err| format!("read response: {err}"))?;
    let head = String::from_utf8_lossy(&buf[..n]);
    let status_line = head.lines().next().unwrap_or_default();
    if status_line.starts_with("HTTP/1.1 200") || status_line.starts_with("HTTP/1.0 200") {
        Ok(())
    } else {
        Err(format!("unexpected status line: '{status_line}'"))
    }
}

fn resolve_socket_addr(host: &str, port: u16) -> Result<SocketAddr, String> {
    (host, port)
        .to_socket_addrs()
        .map_err(|err| format!("resolve {host}:{port}: {err}"))?
        .next()
        .ok_or_else(|| format!("no socket address for {host}:{port}"))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    use super::{AgentHealthcheckConfig, parse_args_with_env, probe};

    /// Risk: container probes fail if env-var host normalization or HTTP 200 parsing breaks.
    #[test]
    fn parses_env_defaults_and_probes_loopback_healthz() {
        let cfg = parse_args_with_env(&["--timeout-secs".into(), "3".into()], |k| match k {
            "LABTETHER_AGENT_LOCAL_BIND_ADDRESS" => Some("0.0.0.0".into()),
            "AGENT_PORT" => Some("9090".into()),
            _ => None,
        })
        .expect("parse env defaults");
        assert_eq!(
            cfg,
            AgentHealthcheckConfig {
                host: "127.0.0.1".into(),
                port: 9090,
                timeout: Duration::from_secs(3),
            }
        );

        assert!(parse_args_with_env(&["--timeout-secs=0".into()], |_| None).is_err());

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut req = [0_u8; 256];
            let _ = sock.read(&mut req);
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        });
        probe(&AgentHealthcheckConfig {
            host: "127.0.0.1".into(),
            port,
            timeout: Duration::from_secs(2),
        })
        .expect("probe 200 ok");
        server.join().expect("server thread");
    }
}
