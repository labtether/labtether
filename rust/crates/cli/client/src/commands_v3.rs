//! Typed v3 CLI commands, flag parsing, table/JSON formatting, and execution over
//! [`labtether_client_core::HubClient`].

use labtether_client_core::endpoints::ActionRunResponse;
use labtether_client_core::{ClientError, HubClient};
use serde::Serialize;
use tokio::runtime::Builder;

mod tables;

pub use tables::format_table;
use tables::*;

/// Output format for v3 CLI command results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Table,
    Json,
}

/// Supported v3 CLI subcommands backed by `labtether-client-core`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum V3Command {
    WhoAmI,
    Nodes,
    Alerts,
    AckAlert {
        asset_id: String,
    },
    Groups,
    Topology,
    Services,
    Actions,
    RunAction {
        id: String,
    },
    Schedules,
    Webhooks,
    Logs {
        asset_id: Option<String>,
        level: Option<String>,
        limit: Option<u32>,
    },
    Audit {
        limit: Option<u32>,
    },
    Health,
}

/// Parses v3 CLI arguments into a [`V3Command`], rejecting unknown flags,
/// duplicate flags, or missing values.
pub fn parse_v3_command(args: &[String]) -> Result<V3Command, String> {
    parse_v3_args(args).map(|(cmd, _)| cmd)
}

/// Parses v3 CLI arguments into a [`V3Command`] and its requested [`OutputMode`].
pub fn parse_v3_args(args: &[String]) -> Result<(V3Command, OutputMode), String> {
    use V3Command::*;
    let (mut asset, mut level, mut limit, mut json) = (None, None, None, false);
    let (mut cmd_name, mut pos, mut i) = (None, Vec::new(), 0);
    while i < args.len() {
        let a = args[i].as_str();
        if !a.starts_with('-') || a == "-" {
            if cmd_name.is_none() {
                cmd_name = Some(a);
            } else {
                pos.push(a.to_owned());
            }
            i += 1;
            continue;
        }
        let (flag, val) = a.split_once('=').map_or((a, None), |(k, v)| (k, Some(v)));
        let next = |guard: &str, idx: &mut usize| -> Result<String, String> {
            let raw = match val {
                Some(v) => v,
                None => {
                    *idx += 1;
                    args.get(*idx)
                        .map(String::as_str)
                        .filter(|v| !v.starts_with(guard))
                        .ok_or_else(|| format!("missing value for {flag}"))?
                }
            };
            let t = raw.trim();
            (!t.is_empty())
                .then(|| t.into())
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match flag {
            "--json" if val.is_none() => json = true,
            "--json" => return Err("--json does not take a value".into()),
            "--asset" if asset.is_none() => asset = Some(next("-", &mut i)?),
            "--level" if level.is_none() => level = Some(next("-", &mut i)?),
            "--limit" if limit.is_none() => {
                limit = Some(
                    next("--", &mut i)?
                        .parse()
                        .ok()
                        .filter(|&v| v > 0)
                        .ok_or("--limit must be positive")?,
                )
            }
            "--asset" | "--level" | "--limit" => return Err(format!("duplicate flag: {flag}")),
            _ => return Err(format!("unknown flag: {flag}")),
        }
        i += 1;
    }
    let name = cmd_name.ok_or("missing command")?;
    let m = if json {
        OutputMode::Json
    } else {
        OutputMode::Table
    };
    let cmd = match (name, asset, level, limit, pos.as_slice()) {
        ("whoami", None, None, None, []) => WhoAmI,
        ("nodes", None, None, None, []) => Nodes,
        ("alerts", None, None, None, []) => Alerts,
        ("groups", None, None, None, []) => Groups,
        ("topology", None, None, None, []) => Topology,
        ("services", None, None, None, []) => Services,
        ("actions", None, None, None, []) => Actions,
        ("schedules", None, None, None, []) => Schedules,
        ("webhooks", None, None, None, []) => Webhooks,
        ("health", None, None, None, []) => Health,
        ("ack-alert", flag, None, None, p) => AckAlert {
            asset_id: take_id(name, flag, p)?,
        },
        ("run-action", None, None, None, p) => RunAction {
            id: take_id(name, None, p)?,
        },
        ("logs", asset_id, level, limit, []) => Logs {
            asset_id,
            level,
            limit,
        },
        ("audit", None, None, limit, []) => Audit { limit },
        _ => return Err(format!("invalid command or arguments: {name}")),
    };
    Ok((cmd, m))
}

fn take_id(cmd: &str, flag: Option<String>, pos: &[String]) -> Result<String, String> {
    if pos.len() > 1 {
        return Err(format!("unexpected argument for {cmd}: {}", pos[1]));
    }
    let id = match (flag, pos.first()) {
        (Some(_), Some(_)) => return Err(format!("pass id once for {cmd}")),
        (Some(v), None) => v,
        (None, Some(v)) => v.trim().into(),
        (None, None) => return Err(format!("missing id for {cmd}")),
    };
    (!id.is_empty())
        .then_some(id)
        .ok_or_else(|| format!("missing id for {cmd}"))
}

/// What a command prints, and whether the Hub reported a failure in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V3Output {
    pub text: String,
    /// An action ran and did not succeed on every target.
    pub failed: bool,
}

/// Executes a [`V3Command`] through `client` on a current-thread Tokio runtime and
/// renders the response as an aligned plain-text table or pretty JSON.
pub fn execute_v3_command(
    c: &HubClient,
    cmd: &V3Command,
    m: OutputMode,
) -> Result<V3Output, ClientError> {
    let rt = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| ClientError::Transport(e.to_string()))?;
    rt.block_on(async {
        if let V3Command::RunAction { id } = cmd {
            let run = c.run_action(id).await?;
            let failed = run_failed(&run);
            return render(&run, m, fmt_run).map(|text| V3Output { text, failed });
        }
        let text = dispatch(c, cmd, m).await?;
        Ok(V3Output {
            text,
            failed: false,
        })
    })
}

/// Whether the Hub reports that any part of the action did not succeed.
fn run_failed(run: &ActionRunResponse) -> bool {
    let bad = |status: &Option<String>| {
        status.as_deref().is_some_and(|status| {
            let status = status.to_ascii_lowercase();
            ["fail", "error", "reject", "time", "cancel"]
                .iter()
                .any(|word| status.contains(word))
        })
    };
    bad(&run.status)
        || run.steps.iter().any(|step| {
            bad(&step.status)
                || step.exit_code.is_some_and(|code| code != 0)
                || step.error.as_deref().is_some_and(|error| !error.is_empty())
        })
}

async fn dispatch(c: &HubClient, cmd: &V3Command, m: OutputMode) -> Result<String, ClientError> {
    use V3Command::*;
    match cmd {
        WhoAmI => render(&c.whoami().await?, m, fmt_whoami),
        Nodes => render(&*c.list_nodes().await?, m, fmt_nodes),
        Alerts => render(&*c.list_alerts().await?, m, fmt_alerts),
        AckAlert { asset_id } => render(&c.ack_alert(asset_id).await?, m, fmt_ack),
        Groups => render(&*c.list_groups().await?, m, fmt_groups),
        Topology => render(&*c.list_topology_edges().await?, m, fmt_topology),
        Services => render(&*c.list_services().await?, m, fmt_services),
        Actions => render(&*c.list_actions().await?, m, fmt_actions),
        RunAction { id } => render(&c.run_action(id).await?, m, fmt_run),
        Schedules => render(&*c.list_schedules().await?, m, fmt_schedules),
        Webhooks => render(&*c.list_webhooks().await?, m, fmt_webhooks),
        Logs {
            asset_id: a,
            level: l,
            limit: n,
        } => render(
            &*c.list_logs(a.as_deref(), l.as_deref(), *n).await?,
            m,
            fmt_logs,
        ),
        Audit { limit } => render(&*c.list_audit_events(*limit).await?, m, fmt_audit),
        Health => render(&c.health().await?, m, fmt_health),
    }
}

fn render<T: Serialize + ?Sized>(
    val: &T,
    m: OutputMode,
    f: fn(&T) -> String,
) -> Result<String, ClientError> {
    match m {
        OutputMode::Table => Ok(f(val)),
        OutputMode::Json => Ok(format!("{}\n", serde_json::to_string_pretty(val)?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use OutputMode::{Json, Table};
    use V3Command::{AckAlert, Audit, Health, Logs, Nodes, RunAction, WhoAmI};
    use labtether_client_core::HubHealth;

    fn av(s: &[&str]) -> Vec<String> {
        s.iter().map(|v| (*v).into()).collect()
    }

    /// Risk: flag parsing mismatches silently drop filters or ignore `--json` output mode.
    #[test]
    fn parses_commands_and_supported_flags() {
        let split = |s: &str| av(&s.split(' ').collect::<Vec<_>>());
        let eq = |s: &str, c: V3Command, m| assert_eq!(parse_v3_args(&split(s)), Ok((c, m)));
        let ack = |s: &str| AckAlert { asset_id: s.into() };
        let run = |s: &str| RunAction { id: s.into() };
        eq("whoami", WhoAmI, Table);
        eq("health", Health, Table);
        eq("--json nodes", Nodes, Json);
        eq("ack-alert n1", ack("n1"), Table);
        eq("ack-alert --asset=n2", ack("n2"), Table);
        eq("run-action a1", run("a1"), Table);
        eq("audit --limit 10", Audit { limit: Some(10) }, Table);
        let (a, l, n) = (Some("n1".into()), Some("warn".into()), Some(25));
        let log = Logs {
            asset_id: a,
            level: l,
            limit: n,
        };
        let raw = "logs --asset n1 --level warn --limit=25 --json";
        assert_eq!(parse_v3_command(&split(raw)), Ok(log.clone()));
        eq(raw, log, Json);
    }

    /// Risk: accepting unknown flags, missing values, duplicates, or wrong-command flags
    /// lets typos execute unintended Hub queries.
    #[test]
    fn rejects_invalid_flags_missing_values_and_bad_args() {
        let bad = "\n--json\nunknown\nnodes --bogus\nnodes --limit 5\nnodes extra\n--json=true nodes\nlogs --asset\nlogs --asset --json\nlogs --level\nlogs --asset n1 --asset n2\nlogs --limit\nlogs --limit 0\nlogs --limit -5\nlogs --limit abc\naudit --level error\naudit --asset n1\nack-alert\nack-alert --asset n1 n2\nrun-action\nrun-action a1 a2";
        for line in bad.split('\n') {
            assert!(parse_v3_command(&av(&line.split_whitespace().collect::<Vec<_>>())).is_err());
        }
        assert!(parse_v3_command(&av(&["logs", "--asset="])).is_err());
    }

    /// Risk: misaligned columns, byte-length padding, trailing spaces, or control characters
    /// corrupt table readability or inject terminal sequences.
    #[test]
    fn formats_aligned_tables_with_unicode_and_control_cleaning() {
        let rows = [
            vec!["node-01".into(), "Büro\n1".into(), "online\x1b".into()],
            vec!["a".into(), "b".into()],
        ];
        let exp = "ID       NAME    STATUS\nnode-01  Büro 1  online\na        b       \n";
        assert_eq!(format_table(&["ID", "NAME", "STATUS"], &rows), exp);
        assert_eq!(format_table(&[], &[]), "");
    }

    /// Risk: empty API collections must render headers cleanly without panicking or filler prose.
    #[test]
    fn formats_empty_lists_with_headers_only() {
        let (n, a, s) = (fmt_nodes(&[]), fmt_audit(&[]), fmt_schedules(&[]));
        assert_eq!(n, "ID  NAME  STATUS  PLATFORM  CAPABILITIES  LAST SEEN\n");
        assert_eq!(a, "ID  TIME  TYPE  ACTOR  TARGET  OUTCOME\n");
        assert_eq!(s, "ID  NAME  SCHEDULE  STATUS  TARGET  OUTCOME\n");
    }

    /// Risk: JSON mode must emit valid pretty-printed JSON with a trailing newline for piping.
    #[test]
    fn renders_pretty_json_output() {
        let (status, version) = ("ok".into(), "3.0.0".into());
        let h = HubHealth { status, version };
        let out = render(&h, Json, fmt_health).expect("json");
        assert!(out.ends_with('\n') && out.lines().count() > 1);
        assert_eq!(serde_json::from_str::<HubHealth>(&out).ok(), Some(h));
    }
}
