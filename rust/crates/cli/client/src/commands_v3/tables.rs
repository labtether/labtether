//! The plain-text tables of the v3 commands.

use labtether_client_core::{AlertAckResponse, AlertSummary, HubHealth, NodeSummary, endpoints::*};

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

pub(super) fn fmt_whoami(w: &WhoAmIResponse) -> String {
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
pub(super) fn fmt_nodes(v: &[NodeSummary]) -> String {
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
            if n.last_seen_unix > 0 {
                n.last_seen_unix.to_string()
            } else {
                "-".into()
            },
        ]
    })
}
pub(super) fn fmt_alerts(v: &[AlertSummary]) -> String {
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
pub(super) fn fmt_ack(a: &AlertAckResponse) -> String {
    let st = if a.acknowledged {
        "acknowledged"
    } else {
        "unacknowledged"
    };
    format_table(&["ID", "STATUS"], &[vec![d(&a.asset_id), st.into()]])
}
pub(super) fn fmt_groups(v: &[GroupSummary]) -> String {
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
pub(super) fn fmt_topology(v: &[TopologyEdgeSummary]) -> String {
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
pub(super) fn fmt_services(v: &[ServiceSummary]) -> String {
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
pub(super) fn fmt_actions(v: &[ActionSummary]) -> String {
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
pub(super) fn fmt_run(r: &ActionRunResponse) -> String {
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
pub(super) fn fmt_schedules(v: &[ScheduleSummary]) -> String {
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
pub(super) fn fmt_webhooks(v: &[WebhookSummary]) -> String {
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
pub(super) fn fmt_logs(v: &[LogEntrySummary]) -> String {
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
pub(super) fn fmt_audit(v: &[AuditEventSummary]) -> String {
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
pub(super) fn fmt_health(h: &HubHealth) -> String {
    format_table(&["STATUS", "VERSION"], &[vec![d(&h.status), d(&h.version)]])
}
