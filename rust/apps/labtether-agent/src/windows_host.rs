//! Windows host, shutdown signal and `sc.exe` service-argument helpers for
//! `labtether-agent-rs`.
//!
//! Pure helpers always compile so Linux, macOS and Windows run the same unit
//! tests. This module uses no `unsafe` code, no `tokio::signal::unix` imports,
//! no shell interpolation and no new dependencies.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use labtether_agent_platform::windows::{
    DEFAULT_WINDOWS_SERVICE_NAME, validate_windows_service_name,
};

const MAX_BINARY_PATH_LEN: usize = 4096;
const SERVICE_USAGE: &str =
    "usage: labtether-agent-rs service <run|status|install-hint> [--name <service>] [--bin <path>]";

/// Parsed `labtether-agent-rs service ...` CLI subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowsServiceCommand {
    /// Run as a native Windows Service under SCM (`StartServiceCtrlDispatcherW`).
    Run { service_name: String },
    /// Query the configured Windows service state.
    Status { service_name: String },
    /// Print the `sc.exe create` command hint without modifying SCM.
    PrintInstallHint {
        service_name: String,
        binary_path: String,
    },
}

/// Returns the Windows host name, preferring `labtether_agent_platform::windows::host_name()`
/// on Windows and falling back to `COMPUTERNAME` trimmed of surrounding whitespace.
pub fn windows_hostname() -> String {
    #[cfg(target_os = "windows")]
    {
        let from_platform = labtether_agent_platform::windows::host_name();
        let cleaned = clean_hostname(Some(&from_platform));
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    clean_hostname(std::env::var("COMPUTERNAME").ok().as_deref())
}

fn clean_hostname(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|value| !value.is_empty() && !has_control_byte(value))
        .unwrap_or_default()
        .to_owned()
}

/// Waits for Ctrl-C shutdown, or stdin EOF when supervised by `service run`.
pub async fn wait_for_windows_shutdown() {
    let watch_stdin = std::env::var_os(crate::windows_service::STOP_ON_STDIN_EOF_VAR).as_deref()
        == Some(std::ffi::OsStr::new("1"));
    if watch_stdin {
        tokio::select! {
            () = wait_ctrl_c(true) => {}
            () = wait_stdin_eof() => {}
        }
    } else {
        wait_ctrl_c(false).await;
    }
}

async fn wait_ctrl_c(park_on_error: bool) {
    if let Err(error) = tokio::signal::ctrl_c().await {
        log::warn!("failed to wait for Ctrl-C shutdown signal: {error}");
        if park_on_error {
            std::future::pending::<()>().await;
        }
    }
}

async fn wait_stdin_eof() {
    // Detached OS thread instead of `spawn_blocking` so Tokio `Runtime::drop`
    // never deadlocks on a blocked `stdin.read()` when the agent exits for an update.
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let _ = std::thread::Builder::new()
        .name("stdin-eof".to_owned())
        .spawn(move || {
            use std::io::Read;
            let mut stdin = std::io::stdin().lock();
            let mut buf = [0u8; 64];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            let _ = tx.send(());
        });
    let _ = rx.await;
}

/// Parses `service run`, `service status`, and `service install-hint` arguments.
///
/// Returns `Ok(None)` when `args` is empty or does not start with `service`.
/// Service names are validated with [`validate_windows_service_name`].
pub fn parse_windows_service_args(
    args: &[String],
) -> Result<Option<WindowsServiceCommand>, String> {
    let Some(first) = args.first() else {
        return Ok(None);
    };
    if !first.trim().eq_ignore_ascii_case("service") {
        return Ok(None);
    }
    let Some(raw_sub) = args.get(1) else {
        return Err(SERVICE_USAGE.to_owned());
    };
    let sub = raw_sub.trim().to_ascii_lowercase();
    let allow_bin = match sub.as_str() {
        "run" | "status" => false,
        "install-hint" => true,
        _ => return Err(format!("unknown service command: {raw_sub}")),
    };

    let (service_name, binary_opt) = parse_service_flags(&args[2..], &sub, allow_bin)?;
    validate_windows_service_name(&service_name)?;
    if sub == "run" {
        return Ok(Some(WindowsServiceCommand::Run { service_name }));
    }
    if !allow_bin {
        return Ok(Some(WindowsServiceCommand::Status { service_name }));
    }

    let raw_bin = match binary_opt {
        Some(path) => path,
        None => std::env::current_exe()
            .map_err(|err| format!("failed to determine agent binary path: {err}"))?
            .to_string_lossy()
            .into_owned(),
    };
    let binary_path = validate_binary_path(&raw_bin)?;
    Ok(Some(WindowsServiceCommand::PrintInstallHint {
        service_name,
        binary_path,
    }))
}

fn parse_service_flags(
    args: &[String],
    sub: &str,
    allow_bin: bool,
) -> Result<(String, Option<String>), String> {
    let mut service_name: Option<String> = None;
    let mut binary_path: Option<String> = None;
    let mut index = 0;

    while index < args.len() {
        let arg = &args[index];
        if arg == "--name" {
            if service_name.is_some() {
                return Err("duplicate --name option".to_owned());
            }
            let value = args
                .get(index + 1)
                .ok_or_else(|| "missing value for --name".to_owned())?;
            service_name = Some(value.clone());
            index += 2;
        } else if let Some(value) = arg.strip_prefix("--name=") {
            if service_name.is_some() {
                return Err("duplicate --name option".to_owned());
            }
            service_name = Some(value.to_owned());
            index += 1;
        } else if arg == "--bin" || arg == "--binary" {
            if !allow_bin {
                return Err(format!("unexpected option for {sub}: {arg}"));
            }
            if binary_path.is_some() {
                return Err(format!("duplicate {arg} option"));
            }
            let value = args
                .get(index + 1)
                .ok_or_else(|| format!("missing value for {arg}"))?;
            binary_path = Some(value.clone());
            index += 2;
        } else if let Some(value) = arg
            .strip_prefix("--bin=")
            .or_else(|| arg.strip_prefix("--binary="))
        {
            if !allow_bin {
                return Err(format!("unexpected option for {sub}: {arg}"));
            }
            if binary_path.is_some() {
                return Err("duplicate --bin option".to_owned());
            }
            binary_path = Some(value.to_owned());
            index += 1;
        } else if arg.starts_with('-') {
            return Err(format!("unknown service option: {arg}"));
        } else if service_name.is_none() {
            service_name = Some(arg.clone());
            index += 1;
        } else {
            return Err(format!("unexpected extra argument: {arg}"));
        }
    }

    Ok((
        service_name.unwrap_or_else(|| DEFAULT_WINDOWS_SERVICE_NAME.to_owned()),
        binary_path,
    ))
}

/// Builds a safe argument vector for `sc.exe create` without shell quoting.
///
/// Element 0 is `"sc.exe"`; pass `&argv[1..]` to `Command::new(sc_path)`.
pub fn format_sc_create_command(
    service_name: &str,
    binary_path: &str,
) -> Result<Vec<String>, String> {
    validate_windows_service_name(service_name)?;
    let binary_path = validate_binary_path(binary_path)?;
    Ok(vec![
        "sc.exe".to_owned(),
        "create".to_owned(),
        service_name.to_owned(),
        "binPath=".to_owned(),
        format!("\"{binary_path}\" service run"),
        "start=".to_owned(),
        "auto".to_owned(),
        "DisplayName=".to_owned(),
        "LabTether Agent".to_owned(),
    ])
}

fn has_control_byte(value: &str) -> bool {
    value.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn validate_binary_path(binary_path: &str) -> Result<String, String> {
    if binary_path.is_empty() || binary_path.trim().is_empty() {
        return Err("binary path must not be empty".to_owned());
    }
    if binary_path.len() > MAX_BINARY_PATH_LEN {
        return Err(format!("binary path exceeds {MAX_BINARY_PATH_LEN} bytes"));
    }
    if has_control_byte(binary_path) {
        return Err("binary path must not contain control characters".to_owned());
    }
    if binary_path != binary_path.trim() {
        return Err("binary path must not have leading or trailing whitespace".to_owned());
    }
    if let Some(bad) = binary_path.chars().find(|ch| {
        matches!(
            ch,
            '"' | '\'' | ';' | '&' | '|' | '<' | '>' | '`' | '$' | '%'
        )
    }) {
        return Err(format!("binary path contains disallowed character {bad:?}"));
    }
    if binary_path
        .split(['\\', '/'])
        .any(|segment| segment == "..")
    {
        return Err("binary path must not contain '..' segments".to_owned());
    }
    Ok(binary_path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// Risk: loose service argument parsing could misroute CLI commands, accept
    /// invalid SCM service names or allow option injection on status/install-hint.
    #[test]
    fn parse_windows_service_args_validates_commands_and_rejects_bad_input() {
        assert_eq!(parse_windows_service_args(&[]), Ok(None));
        assert_eq!(
            parse_windows_service_args(&args(&["settings", "show"])),
            Ok(None)
        );

        assert_eq!(
            parse_windows_service_args(&args(&["service", "run"])),
            Ok(Some(WindowsServiceCommand::Run {
                service_name: DEFAULT_WINDOWS_SERVICE_NAME.to_owned(),
            }))
        );
        assert_eq!(
            parse_windows_service_args(&args(&["service", "run", "--name", "CustomAgent_01"])),
            Ok(Some(WindowsServiceCommand::Run {
                service_name: "CustomAgent_01".to_owned(),
            }))
        );
        assert_eq!(
            parse_windows_service_args(&args(&["service", "status"])),
            Ok(Some(WindowsServiceCommand::Status {
                service_name: DEFAULT_WINDOWS_SERVICE_NAME.to_owned(),
            }))
        );
        assert_eq!(
            parse_windows_service_args(&args(&["SERVICE", "STATUS", "--name", "CustomAgent_01"])),
            Ok(Some(WindowsServiceCommand::Status {
                service_name: "CustomAgent_01".to_owned(),
            }))
        );
        assert_eq!(
            parse_windows_service_args(&args(&["service", "status", "--name=Custom.Agent-01"])),
            Ok(Some(WindowsServiceCommand::Status {
                service_name: "Custom.Agent-01".to_owned(),
            }))
        );
        assert_eq!(
            parse_windows_service_args(&args(&["service", "status", "PositionalSvc"])),
            Ok(Some(WindowsServiceCommand::Status {
                service_name: "PositionalSvc".to_owned(),
            }))
        );

        let bin = r"C:\Program Files (x86)\LabTether\labtether-agent-rs.exe";
        assert_eq!(
            parse_windows_service_args(&args(&[
                "service",
                "install-hint",
                "--name",
                "LabTetherAgent",
                "--bin",
                bin,
            ])),
            Ok(Some(WindowsServiceCommand::PrintInstallHint {
                service_name: "LabTetherAgent".to_owned(),
                binary_path: bin.to_owned(),
            }))
        );
        let default_hint = parse_windows_service_args(&args(&["service", "install-hint"])).unwrap();
        assert!(matches!(
            default_hint,
            Some(WindowsServiceCommand::PrintInstallHint {
                service_name,
                binary_path,
            }) if service_name == DEFAULT_WINDOWS_SERVICE_NAME && !binary_path.is_empty()
        ));

        for bad in [
            args(&["service"]),
            args(&["service", "delete"]),
            args(&["service", "status", "--name"]),
            args(&["service", "status", "--name", "A", "--name", "B"]),
            args(&["service", "status", "--name", "-delete"]),
            args(&["service", "status", "--name", "svc;whoami"]),
            args(&["service", "status", "--name", "foo..bar"]),
            args(&["service", "status", "--bin", bin]),
            args(&["service", "status", "--bin=C:\\agent.exe"]),
            args(&["service", "status", "--force"]),
            args(&["service", "status", "SvcOne", "SvcTwo"]),
            args(&["service", "install-hint", "--bin"]),
            args(&["service", "install-hint", "--bin", r#"C:\agent.exe" --bad"#]),
            args(&["service", "install-hint", "--binary", bin, "--bin", bin]),
        ] {
            assert!(
                parse_windows_service_args(&bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    /// Risk: unvalidated service names or binary paths containing quotes, control
    /// characters or shell metacharacters could inject arguments into `sc.exe create`.
    #[test]
    fn format_sc_create_command_builds_safe_argv_and_rejects_injection() {
        let bin = r"C:\Program Files (x86)\LabTether\labtether-agent-rs.exe";
        assert_eq!(
            format_sc_create_command("LabTetherAgent", bin),
            Ok(vec![
                "sc.exe".to_owned(),
                "create".to_owned(),
                "LabTetherAgent".to_owned(),
                "binPath=".to_owned(),
                format!("\"{bin}\" service run"),
                "start=".to_owned(),
                "auto".to_owned(),
                "DisplayName=".to_owned(),
                "LabTether Agent".to_owned(),
            ])
        );

        for bad_name in ["", "-x", "svc&calc", "foo..bar", "svc name", "svc\nSTOP"] {
            assert!(
                format_sc_create_command(bad_name, bin).is_err(),
                "expected service name rejection for {bad_name:?}"
            );
        }

        let too_long = format!(r"C:\{}", "a".repeat(MAX_BINARY_PATH_LEN));
        for bad_bin in [
            "",
            "   ",
            r" C:\LabTether\agent.exe",
            r"C:\LabTether\agent.exe ",
            r#"C:\LabTether\agent.exe" start= demand"#,
            r"C:\LabTether\'agent'.exe",
            "C:\\LabTether\\agent.exe\n",
            "C:\\LabTether\\agent.exe\r",
            "C:\\LabTether\\agent.exe\0",
            "C:\\LabTether\\agent\t.exe",
            r"C:\LabTether\agent.exe;whoami",
            r"C:\LabTether\agent.exe&calc",
            r"C:\LabTether\agent.exe|dir",
            r"C:\LabTether\agent.exe`id`",
            r"C:\LabTether\$agent.exe",
            r"C:\LabTether\%PATH%\agent.exe",
            r"C:\LabTether\agent.exe>out",
            r"C:\LabTether\..\agent.exe",
            too_long.as_str(),
        ] {
            assert!(
                format_sc_create_command("LabTetherAgent", bad_bin).is_err(),
                "expected binary path rejection for {bad_bin:?}"
            );
        }
    }

    /// Risk: untrimmed or control-character `COMPUTERNAME` fallback values could
    /// corrupt the agent's Hub identity or asset ID.
    #[test]
    fn hostname_fallback_trims_and_rejects_control_chars() {
        assert_eq!(clean_hostname(Some("  win-node01 \r\n")), "win-node01");
        assert_eq!(clean_hostname(Some("win-node01")), "win-node01");
        assert_eq!(clean_hostname(None), "");
        assert_eq!(clean_hostname(Some("")), "");
        assert_eq!(clean_hostname(Some("   ")), "");
        assert_eq!(clean_hostname(Some("win\0node01")), "");
        assert_eq!(clean_hostname(Some("win\nnode01")), "");
        assert_eq!(clean_hostname(Some("win\x7fnode01")), "");

        let host = windows_hostname();
        assert_eq!(host, host.trim());
        assert!(!has_control_byte(&host));
    }
}
