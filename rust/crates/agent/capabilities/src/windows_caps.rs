//! Cross-platform Windows service, process, and inventory capability helpers.
//!
//! Pure parsers, validators, and JSON serialization compile on Linux, macOS, and
//! Windows so every CI target runs the same unit tests. Live collectors stay
//! behind `#[cfg(target_os = "windows")]` and call `%SystemRoot%\System32\sc.exe`
//! or Windows PowerShell with explicit argument arrays, no shell interpolation,
//! and no `unsafe` code.

use labtether_agent_platform::windows::{
    ServiceRuntimeState, parse_sc_query_state, validate_windows_service_name,
};
use serde_json::json;

/// Summary of one Windows service parsed from `sc.exe query state= all`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsServiceSummary {
    pub name: String,
    pub display_name: String,
    pub state: ServiceRuntimeState,
}

/// Summary of one Windows process parsed from PowerShell CSV output.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowsProcessSummary {
    pub pid: u32,
    pub name: String,
    pub working_set_bytes: u64,
    pub cpu_seconds: f64,
}

/// Combined Windows storage, network, service, and process inventory snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowsInventorySnapshot {
    pub platform: &'static str,
    pub hostname: String,
    pub mount_count: usize,
    pub interface_count: usize,
    pub services: Vec<WindowsServiceSummary>,
    pub top_processes: Vec<WindowsProcessSummary>,
}

fn strip_bom(input: &str) -> &str {
    input.strip_prefix('\u{feff}').unwrap_or(input)
}

fn normalize_cpu_seconds(value: f64) -> Option<f64> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some(if value == 0.0 { 0.0 } else { value })
}

fn split_csv_line(line: &str) -> Option<Vec<String>> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if in_quotes && chars.peek() == Some(&'"') => {
                current.push('"');
                chars.next();
            }
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => {
                fields.push(current.trim().to_owned());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if in_quotes {
        return None;
    }
    fields.push(current.trim().to_owned());
    Some(fields)
}

/// Parses multi-service `sc.exe query state= all` output.
///
/// Strips a leading UTF-8 BOM, handles CRLF and blank-line separators, flushes
/// tightly packed blocks on the next `SERVICE_NAME`, ignores unrecognized or
/// localized metadata lines, delegates `STATE` parsing to
/// [`parse_sc_query_state`] so numeric SCM codes take precedence over localized
/// text, and returns entries sorted deterministically by `name` (then
/// `display_name`).
pub fn parse_sc_query_all(output: &str) -> Vec<WindowsServiceSummary> {
    let mut services = Vec::new();
    let mut current: Option<WindowsServiceSummary> = None;

    for raw_line in strip_bom(output).lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if let Some(entry) = current.take() {
                services.push(entry);
            }
            continue;
        }
        let Some((raw_key, raw_value)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim();
        let value = raw_value.trim();

        if key.eq_ignore_ascii_case("SERVICE_NAME") {
            if let Some(entry) = current.take() {
                services.push(entry);
            }
            if !value.is_empty() {
                current = Some(WindowsServiceSummary {
                    name: value.to_owned(),
                    display_name: String::new(),
                    state: ServiceRuntimeState::Unknown,
                });
            }
        } else if key.eq_ignore_ascii_case("DISPLAY_NAME") {
            if let Some(entry) = current.as_mut() {
                entry.display_name = value.to_owned();
            }
        } else if key.eq_ignore_ascii_case("STATE")
            && let Some(entry) = current.as_mut()
        {
            entry.state = parse_sc_query_state(&format!("STATE: {value}"));
        }
    }

    if let Some(entry) = current {
        services.push(entry);
    }

    services.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    services
}

/// Parses PowerShell process CSV output into top processes.
///
/// Expects `Id`, `ProcessName`, `WorkingSet64`, and `CPU` columns in any order
/// (such as `Get-Process | Select-Object Id,ProcessName,WorkingSet64,CPU |
/// ConvertTo-Csv -NoTypeInformation`). Empty `CPU` values default to `0.0` so
/// Windows `Idle` and `System` rows remain intact; rows with non-finite
/// (`NaN`/`inf`), negative, or non-numeric `CPU`, empty names, invalid PIDs, or
/// malformed quoting are skipped. Results are sorted by `working_set_bytes`
/// descending, then `pid` ascending, and capped at `max_rows`.
pub fn parse_windows_process_csv(csv: &str, max_rows: usize) -> Vec<WindowsProcessSummary> {
    if max_rows == 0 {
        return Vec::new();
    }

    let mut indices: Option<(usize, usize, usize, usize)> = None;
    let mut rows = Vec::new();

    for raw_line in strip_bom(csv).lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(fields) = split_csv_line(line) else {
            continue;
        };
        let Some((pid_idx, name_idx, ws_idx, cpu_idx)) = indices else {
            let find = |name: &str| fields.iter().position(|f| f.eq_ignore_ascii_case(name));
            if let (Some(pid), Some(name), Some(ws), Some(cpu)) = (
                find("Id"),
                find("ProcessName"),
                find("WorkingSet64"),
                find("CPU"),
            ) {
                indices = Some((pid, name, ws, cpu));
            }
            continue;
        };
        let (Some(pid_raw), Some(name_raw), Some(ws_raw), Some(cpu_raw)) = (
            fields.get(pid_idx),
            fields.get(name_idx),
            fields.get(ws_idx),
            fields.get(cpu_idx),
        ) else {
            continue;
        };
        let Ok(pid) = pid_raw.parse::<u32>() else {
            continue;
        };
        let name = name_raw.trim();
        if name.is_empty() {
            continue;
        }
        let Ok(working_set_bytes) = ws_raw.parse::<u64>() else {
            continue;
        };
        let cpu_raw = cpu_raw.trim();
        let cpu_seconds = if cpu_raw.is_empty() {
            0.0
        } else {
            match cpu_raw.parse::<f64>().ok().and_then(normalize_cpu_seconds) {
                Some(v) => v,
                None => continue,
            }
        };
        rows.push(WindowsProcessSummary {
            pid,
            name: name.to_owned(),
            working_set_bytes,
            cpu_seconds,
        });
    }

    rows.sort_by(|a, b| {
        b.working_set_bytes
            .cmp(&a.working_set_bytes)
            .then_with(|| a.pid.cmp(&b.pid))
    });
    rows.truncate(max_rows);
    rows
}

/// Validates a Windows service action verb and service name before calling `sc.exe`.
///
/// Accepts only `"start"`, `"stop"`, or `"query"` and checks `service_name`
/// with [`validate_windows_service_name`].
pub fn validate_windows_service_action(
    service_name: &str,
    action: &str,
) -> Result<(&'static str, String), String> {
    let verb = match action {
        "start" => "start",
        "stop" => "stop",
        "query" => "query",
        _ => {
            return Err(format!(
                "unsupported Windows service action {action:?}; expected start, stop, or query"
            ));
        }
    };
    validate_windows_service_name(service_name)?;
    Ok((verb, service_name.to_owned()))
}

/// Converts a [`WindowsInventorySnapshot`] to a JSON value without requiring
/// `serde` as a direct dependency on non-Linux targets.
pub fn snapshot_to_json(snapshot: &WindowsInventorySnapshot) -> serde_json::Value {
    let services: Vec<serde_json::Value> = snapshot
        .services
        .iter()
        .map(|svc| {
            json!({
                "name": svc.name,
                "display_name": svc.display_name,
                "state": svc.state.as_str(),
            })
        })
        .collect();
    let top_processes: Vec<serde_json::Value> = snapshot
        .top_processes
        .iter()
        .map(|proc_info| {
            let cpu_seconds = normalize_cpu_seconds(proc_info.cpu_seconds).unwrap_or(0.0);
            json!({
                "pid": proc_info.pid,
                "name": proc_info.name,
                "working_set_bytes": proc_info.working_set_bytes,
                "cpu_seconds": cpu_seconds,
            })
        })
        .collect();
    json!({
        "platform": snapshot.platform,
        "hostname": snapshot.hostname,
        "mount_count": snapshot.mount_count,
        "interface_count": snapshot.interface_count,
        "services": services,
        "top_processes": top_processes,
    })
}

#[cfg(target_os = "windows")]
const PS_PROCESS_QUERY: &str = "Get-Process | Select-Object Id,ProcessName,WorkingSet64,CPU | ConvertTo-Csv -NoTypeInformation";

#[cfg(target_os = "windows")]
fn system32_tool(relative: &str, fallback: &str) -> std::path::PathBuf {
    if let Some(root) = std::env::var_os("SystemRoot").filter(|r| !r.is_empty()) {
        let candidate = std::path::PathBuf::from(root)
            .join("System32")
            .join(relative);
        if candidate.is_file() {
            return candidate;
        }
    }
    std::path::PathBuf::from(fallback)
}

#[cfg(target_os = "windows")]
fn run_checked(tool: std::path::PathBuf, args: &[&str]) -> std::io::Result<String> {
    let output = std::process::Command::new(tool).args(args).output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail: String = stderr.trim().chars().take(256).collect();
        let message = if detail.is_empty() {
            format!("command exited with status {}", output.status)
        } else {
            format!("command exited with status {}: {detail}", output.status)
        };
        return Err(std::io::Error::other(message));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Lists Windows services via `%SystemRoot%\System32\sc.exe query state= all`.
#[cfg(target_os = "windows")]
pub fn collect_windows_services() -> std::io::Result<Vec<WindowsServiceSummary>> {
    let sc = system32_tool("sc.exe", "sc.exe");
    let out = run_checked(sc, &["query", "state=", "all"])?;
    Ok(parse_sc_query_all(&out))
}

/// Lists top Windows processes sorted by working set via PowerShell CSV output.
#[cfg(target_os = "windows")]
pub fn collect_windows_processes(max_rows: usize) -> std::io::Result<Vec<WindowsProcessSummary>> {
    if max_rows == 0 {
        return Ok(Vec::new());
    }
    let ps = system32_tool(r"WindowsPowerShell\v1.0\powershell.exe", "powershell.exe");
    let out = run_checked(
        ps,
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            PS_PROCESS_QUERY,
        ],
    )?;
    Ok(parse_windows_process_csv(&out, max_rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: misparsing multi-service `sc.exe` output, BOM/CRLF endings, colons
    /// inside display names, localized labels, or blank `SERVICE_NAME` entries
    /// could merge records, drop services, or misreport runtime states.
    #[test]
    fn sc_query_all_parses_multiple_services_and_handles_localized_noise() {
        let output = concat!(
            "\u{feff}\r\n",
            "SERVICE_NAME: wuauserv\r\n",
            "DISPLAY_NAME: Windows Update: Core\r\n",
            "        TYP                : 20  WIN32_SHARE_PROCESS\r\n",
            "        STATE              : 4  WIRD_AUSGEFUEHRT\r\n",
            "                                (STOPPABLE, NOT_PAUSABLE)\r\n",
            "SERVICE_NAME:   \r\n",
            "DISPLAY_NAME: Orphan Entry\r\n",
            "        STATE              : 1  STOPPED\r\n",
            "SERVICE_NAME: LabTetherAgent\r\n",
            "DISPLAY_NAME: LabTether Agent\r\n",
            "        STATE              : 2  START_PENDING\r\n",
            "\r\n",
            "SERVICE_NAME: Dnscache\r\n",
            "ANZEIGENAME: DNS Client\r\n",
            "        STATE              : 1  STOPPED\r\n",
        );

        let services = parse_sc_query_all(output);
        assert_eq!(
            services,
            vec![
                WindowsServiceSummary {
                    name: "Dnscache".to_owned(),
                    display_name: String::new(),
                    state: ServiceRuntimeState::Stopped,
                },
                WindowsServiceSummary {
                    name: "LabTetherAgent".to_owned(),
                    display_name: "LabTether Agent".to_owned(),
                    state: ServiceRuntimeState::StartPending,
                },
                WindowsServiceSummary {
                    name: "wuauserv".to_owned(),
                    display_name: "Windows Update: Core".to_owned(),
                    state: ServiceRuntimeState::Running,
                },
            ]
        );
        assert!(parse_sc_query_all("").is_empty());
    }

    /// Risk: BOM prefixes, `#TYPE` headers, quoted commas, empty or non-finite
    /// CPU cells, or truncating before sorting could drop valid system rows,
    /// leak NaN values, or return the wrong top-N processes.
    #[test]
    fn process_csv_handles_bom_quotes_invalid_cpu_and_caps_top_n() {
        let csv = concat!(
            "\u{feff}#TYPE Selected.System.Diagnostics.Process\r\n",
            "\"CPU\",\"WorkingSet64\",\"ProcessName\",\"Id\"\r\n",
            "\"\",\"8192\",\"Idle\",\"0\"\r\n",
            "\"NaN\",\"99999\",\"bad-nan\",\"10\"\r\n",
            "\"inf\",\"99999\",\"bad-inf\",\"11\"\r\n",
            "\"-1.5\",\"99999\",\"bad-neg\",\"12\"\r\n",
            "\"not-a-num\",\"99999\",\"bad-text\",\"13\"\r\n",
            "\"1.0\",\"bad\",\"bad-mem\",\"14\"\r\n",
            "\"1.0\",\"4096\",\"\",\"15\"\r\n",
            "\"unterminated\r\n",
            "\"-0.0\",\"4096\",\"tie-low\",\"42\"\r\n",
            "\"12.5\",\"4096\",\"Agent, \"\"Main\"\"\",\"7\"\r\n",
            "\"3.25\",\"16384\",\"worker\",\"9\"\r\n",
        );

        let top_four = parse_windows_process_csv(csv, 4);
        assert_eq!(
            top_four[..3].to_vec(),
            vec![
                WindowsProcessSummary {
                    pid: 9,
                    name: "worker".to_owned(),
                    working_set_bytes: 16384,
                    cpu_seconds: 3.25,
                },
                WindowsProcessSummary {
                    pid: 0,
                    name: "Idle".to_owned(),
                    working_set_bytes: 8192,
                    cpu_seconds: 0.0,
                },
                WindowsProcessSummary {
                    pid: 7,
                    name: "Agent, \"Main\"".to_owned(),
                    working_set_bytes: 4096,
                    cpu_seconds: 12.5,
                },
            ]
        );
        assert_eq!(top_four[3].pid, 42);
        assert_eq!(top_four[3].cpu_seconds, 0.0);
        assert!(top_four[3].cpu_seconds.is_sign_positive());
        assert_eq!(parse_windows_process_csv(csv, 3).len(), 3);
        assert!(parse_windows_process_csv(csv, 0).is_empty());
    }

    /// Risk: accepting shell metacharacters, `..` traversal, flags, or unknown
    /// verbs allows unintended `sc.exe` actions or command injection.
    #[test]
    fn service_action_validation_blocks_injection_and_unknown_verbs() {
        for (name, action) in [
            ("LabTetherAgent", "start"),
            ("W32Time", "stop"),
            ("com.docker.service", "query"),
        ] {
            assert_eq!(
                validate_windows_service_action(name, action),
                Ok((action, name.to_owned())),
                "{name} {action}"
            );
        }

        for bad_verb in ["", "START", "start ", "restart", "delete", "config"] {
            assert!(
                validate_windows_service_action("LabTetherAgent", bad_verb).is_err(),
                "expected verb rejection for {bad_verb:?}"
            );
        }

        for bad_name in [
            "",
            "-delete",
            "foo..bar",
            "svc;whoami",
            "svc&calc",
            "svc|dir",
            "$(cmd)",
            "svc name",
            "a/b",
            r"a\b",
            "svc\nSTOP",
        ] {
            assert!(
                validate_windows_service_action(bad_name, "query").is_err(),
                "expected name rejection for {bad_name:?}"
            );
        }
    }

    /// Risk: manual `serde_json::Value` serialization could omit fields or emit
    /// JSON `null` for non-finite `cpu_seconds`.
    #[test]
    fn snapshot_to_json_emits_expected_fields_and_sanitizes_non_finite_cpu() {
        let snapshot = WindowsInventorySnapshot {
            platform: "windows",
            hostname: "win-node01".to_owned(),
            mount_count: 2,
            interface_count: 3,
            services: vec![WindowsServiceSummary {
                name: "LabTetherAgent".to_owned(),
                display_name: "LabTether Agent".to_owned(),
                state: ServiceRuntimeState::Running,
            }],
            top_processes: vec![
                WindowsProcessSummary {
                    pid: 100,
                    name: "worker".to_owned(),
                    working_set_bytes: 2048,
                    cpu_seconds: 1.5,
                },
                WindowsProcessSummary {
                    pid: 101,
                    name: "weird".to_owned(),
                    working_set_bytes: 1024,
                    cpu_seconds: f64::NAN,
                },
            ],
        };

        assert_eq!(
            snapshot_to_json(&snapshot),
            json!({
                "platform": "windows",
                "hostname": "win-node01",
                "mount_count": 2,
                "interface_count": 3,
                "services": [
                    {
                        "name": "LabTetherAgent",
                        "display_name": "LabTether Agent",
                        "state": "running",
                    }
                ],
                "top_processes": [
                    {
                        "pid": 100,
                        "name": "worker",
                        "working_set_bytes": 2048,
                        "cpu_seconds": 1.5,
                    },
                    {
                        "pid": 101,
                        "name": "weird",
                        "working_set_bytes": 1024,
                        "cpu_seconds": 0.0,
                    }
                ],
            })
        );
    }
}
