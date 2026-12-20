//! Typed v3 CLI commands, flag parsing, table/JSON formatting, and execution over
//! [`labtether_client_core::HubClient`].

use labtether_client_core::{
    AlertAckResponse, AlertSummary, ClientError, HubClient, HubHealth, NodeSummary, endpoints::*,
};
use serde::Serialize;
use tokio::runtime::Builder;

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

/// Executes a [`V3Command`] through `client` on a current-thread Tokio runtime and
/// renders the response as an aligned plain-text table or pretty JSON.
pub fn execute_v3_command(
    c: &HubClient,
    cmd: &V3Command,
    m: OutputMode,
) -> Result<String, ClientError> {
    let rt = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| ClientError::Transport(e.to_string()))?;
    rt.block_on(dispatch(c, cmd, m))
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

/// Renders plain space-aligned columns with two-space gutters and no trailing spaces.
/// Widths count Unicode scalar values and control characters are stripped or spaced.
pub fn format_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    if headers.is_empty() {
        return String::new();
    }
    let n = headers.len();
    let hdr = headers.iter().map(|h| clean(h)).collect::<Vec<_>>();
    let body = rows
        .iter()
        .map(|r| {
            (0..n)
                .map(|i| clean(r.get(i).map_or("", String::as_str)))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let w = (0..n - 1)
        .map(|i| {
            body.iter()
                .chain([&hdr])
                .map(|r| r[i].chars().count())
                .max()
                .unwrap_or(0)
                + 2
        })
        .collect::<Vec<_>>();
    let mut out = String::new();
    for line in std::iter::once(&hdr).chain(&body) {
        for (i, cell) in line.iter().enumerate() {
            out.push_str(cell);
            if let Some(&width) = w.get(i) {
                out.extend(std::iter::repeat_n(' ', width - cell.chars().count()));
            }
        }
        out.push('\n');
    }
    out
}

fn clean(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}
fn d(v: &str) -> String {
    if v.is_empty() { "-".into() } else { v.into() }
}
fn o(v: &Option<String>) -> String {
    d(v.as_deref().unwrap_or(""))
}
fn csv(v: &[String]) -> String {
    if v.is_empty() {
        "-".into()
    } else {
        v.join(",")
    }
}
fn en(on: bool) -> String {
    if on { "enabled" } else { "disabled" }.into()
}
fn tbl<T>(h: &[&str], v: &[T], f: impl Fn(&T) -> Vec<String>) -> String {
    format_table(h, &v.iter().map(f).collect::<Vec<_>>())
}

fn fmt_whoami(w: &WhoAmIResponse) -> String {
    let h = ["USER", "ROLE", "AUTH", "KEY ID", "SCOPES", "ALLOWED ASSETS"];
    let r = [
        d(&w.user_id),
        d(&w.role),
        d(&w.auth_type),
        o(&w.key_id),
        csv(&w.scopes),
        csv(&w.allowed_assets),
    ];
    format_table(&h, &[r.into()])
}
fn fmt_nodes(v: &[NodeSummary]) -> String {
    let h = [
        "ID",
        "NAME",
        "STATUS",
        "PLATFORM",
        "CAPABILITIES",
        "LAST SEEN",
    ];
    tbl(&h, v, |n| {
        vec![
            d(&n.asset_id),
            d(&n.name),
            d(&n.status),
            d(&n.platform),
            csv(&n.capabilities),
            n.last_seen_unix.to_string(),
        ]
    })
}
fn fmt_alerts(v: &[AlertSummary]) -> String {
    tbl(&["ID", "NAME", "STATUS", "SUMMARY", "UPDATED"], v, |a| {
        let st = match (a.active, a.acknowledged) {
            (false, _) => "resolved",
            (true, true) => "acknowledged",
            _ => "active",
        };
        vec![
            d(&a.asset_id),
            d(&a.asset_name),
            st.into(),
            d(&a.summary),
            a.updated_unix.to_string(),
        ]
    })
}
fn fmt_ack(a: &AlertAckResponse) -> String {
    let st = if a.acknowledged {
        "acknowledged"
    } else {
        "unacknowledged"
    };
    format_table(&["ID", "STATUS"], &[vec![d(&a.asset_id), st.into()]])
}
fn fmt_groups(v: &[GroupSummary]) -> String {
    tbl(&["ID", "NAME", "SLUG", "NODES", "UPDATED"], v, |g| {
        vec![
            d(&g.id),
            d(&g.name),
            d(&g.slug),
            g.node_count.to_string(),
            g.updated_unix.to_string(),
        ]
    })
}
fn fmt_topology(v: &[TopologyEdgeSummary]) -> String {
    let h = ["ID", "SOURCE", "TARGET", "TYPE", "CRITICALITY", "ORIGIN"];
    tbl(&h, v, |e| {
        vec![
            d(&e.id),
            d(&e.source_asset_id),
            d(&e.target_asset_id),
            d(&e.relationship_type),
            d(&e.criticality),
            d(&e.origin),
        ]
    })
}
fn fmt_services(v: &[ServiceSummary]) -> String {
    let h = ["ID", "NAME", "CATEGORY", "STATUS", "HOST", "URL"];
    tbl(&h, v, |x| {
        vec![
            d(&x.id),
            d(&x.name),
            d(&x.category),
            d(&x.status),
            d(&x.host_asset_id),
            o(&x.url),
        ]
    })
}
fn fmt_actions(v: &[ActionSummary]) -> String {
    tbl(&["ID", "NAME", "STEPS", "TARGET", "CREATED BY"], v, |a| {
        vec![
            d(&a.id),
            d(&a.name),
            a.step_count.to_string(),
            csv(&a.targets),
            d(&a.created_by),
        ]
    })
}
fn fmt_run(r: &ActionRunResponse) -> String {
    let h = [
        "ID",
        "STEP",
        "TARGET",
        "STATUS",
        "EXIT",
        "DURATION MS",
        "ERROR",
    ];
    let num = |v: Option<i64>| v.map_or_else(|| "-".into(), |n| n.to_string());
    tbl(&h, &r.steps, |x| {
        vec![
            d(&r.action_id),
            d(&x.name),
            d(&x.target),
            o(&x.status),
            num(x.exit_code.map(i64::from)),
            num(x.duration_ms),
            o(&x.error),
        ]
    })
}
fn fmt_schedules(v: &[ScheduleSummary]) -> String {
    let h = ["ID", "NAME", "SCHEDULE", "STATUS", "TARGET", "OUTCOME"];
    tbl(&h, v, |x| {
        vec![
            d(&x.id),
            d(&x.name),
            d(&x.cron_expr),
            en(x.enabled),
            csv(&x.targets),
            o(&x.last_run_status),
        ]
    })
}
fn fmt_webhooks(v: &[WebhookSummary]) -> String {
    tbl(&["ID", "NAME", "TARGET", "STATUS", "EVENTS"], v, |w| {
        vec![
            d(&w.id),
            d(&w.name),
            d(&w.url),
            en(w.enabled),
            csv(&w.events),
        ]
    })
}
fn fmt_logs(v: &[LogEntrySummary]) -> String {
    tbl(&["TIME", "ASSET", "SOURCE", "LEVEL", "MESSAGE"], v, |l| {
        vec![
            l.timestamp_unix.to_string(),
            d(&l.asset_id),
            d(&l.source),
            d(&l.level),
            d(&l.message),
        ]
    })
}
fn fmt_audit(v: &[AuditEventSummary]) -> String {
    let h = ["ID", "TIME", "TYPE", "ACTOR", "TARGET", "OUTCOME"];
    tbl(&h, v, |e| {
        vec![
            d(&e.id),
            e.timestamp_unix.to_string(),
            d(&e.kind),
            o(&e.actor_id),
            o(&e.target),
            o(&e.decision),
        ]
    })
}
fn fmt_health(h: &HubHealth) -> String {
    format_table(&["STATUS", "VERSION"], &[vec![d(&h.status), d(&h.version)]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use OutputMode::{Json, Table};
    use V3Command::{AckAlert, Audit, Health, Logs, Nodes, RunAction, WhoAmI};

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
