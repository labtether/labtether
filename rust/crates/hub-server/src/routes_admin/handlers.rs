//! HTTP route handlers for `/api/v2` alert rule, log, audit, and health routes.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use labtether_hub_db::unix_now;

use crate::access;
use crate::http_util::listed;

use super::models::{AlertRule, AuditEvent, HealthCheck, LogEntry};
use super::{AdminApiState, MAX_LOG_BYTES, bad, err, lock_err, pg_sync, push_cap};

const DEFAULT_LIMIT: usize = 200;
const MAX_LIMIT: usize = 1_000;

pub(super) async fn list_rules(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    s.rd(&h, |g| Json(g.rules.clone()).into_response())
}

pub(super) async fn create_rule(
    State(s): State<AdminApiState>,
    h: HeaderMap,
    Json(mut r): Json<AlertRule>,
) -> Response {
    if !s.auth(&h) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    }
    r.name = r.name.trim().into();
    r.metric = r.metric.trim().into();
    r.comparator = fallback(&r.comparator, "gt").to_ascii_lowercase();
    r.severity = fallback(&r.severity, "warning").to_ascii_lowercase();
    let valid_cmp = matches!(
        r.comparator.as_str(),
        "gt" | "gte" | "lt" | "lte" | "eq" | "ne"
    );
    let valid_sev = matches!(r.severity.as_str(), "info" | "warning" | "critical");
    if r.name.is_empty()
        || r.metric.is_empty()
        || !r.threshold.is_finite()
        || !valid_cmp
        || !valid_sev
    {
        return bad("invalid alert rule");
    }
    r.asset_id = r
        .asset_id
        .map(|a| a.trim().into())
        .filter(|a: &String| !a.is_empty());
    r.created_unix = unix_now();
    r.status = if r.enabled { "enabled" } else { "disabled" }.into();
    r.kind = r.metric.clone();
    r.target_scope = r.asset_id.clone().unwrap_or_else(|| "fleet".into());
    r.updated_unix = r.created_unix;
    let created = {
        let Ok(mut g) = s.inner.write() else {
            return lock_err();
        };
        r.id = g.id("rule");
        g.rules.push(r.clone());
        r
    };
    if let Some(engine_lock) = &s.alerting
        && let Ok(mut engine) = engine_lock.write()
    {
        let _ = engine.create_rule(pg_sync::to_core_rule(&created));
    }
    if let Some(pg) = &s.pg
        && let Err(msg) = pg_sync::persist_rule(pg, &created).await
    {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "storage_error", &msg);
    }
    let audit = s.accounts.audit();
    audit
        .record("alert.rule.created", &created.id, "applied", &created.name)
        .await;
    (StatusCode::CREATED, Json(created)).into_response()
}

pub(super) async fn delete_rule(
    State(s): State<AdminApiState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Response {
    if !s.auth(&h) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    }
    let actor = access::actor();
    // The database and the memory must not differ when the client goes away halfway.
    let work = tokio::spawn(async move { s.remove_rule(&id, &actor).await });
    work.await.unwrap_or_else(|_| not_saved("task stopped"))
}

fn not_saved(failure: impl std::fmt::Display) -> Response {
    eprintln!("labtether-hub: alert rule not deleted: {failure}");
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage_error",
        "The Hub could not save this. Try again.",
    )
}

impl AdminApiState {
    async fn remove_rule(&self, id: &str, actor: &str) -> Response {
        // Gone from the list first, so that nobody silences it meanwhile.
        let rule = {
            let Ok(mut g) = self.inner.write() else {
                return lock_err();
            };
            let Some(at) = g.rules.iter().position(|rule| rule.id == id) else {
                let gone = "This alert rule no longer exists.";
                return err(StatusCode::NOT_FOUND, "not_found", gone);
            };
            let now = unix_now();
            let for_rule = |matchers: &BTreeMap<String, String>| {
                matchers.get("rule_id").is_some_and(|rule| rule == id)
            };
            let silences = g.silences.iter();
            let silences = silences.filter(|s| s.ends_unix > now && for_rule(&s.matchers));
            let users: Vec<String> = silences
                .map(|silence| match silence.reason.as_str() {
                    "" => "an alert silence".to_owned(),
                    reason => format!("alert silence {reason}"),
                })
                .collect();
            if !users.is_empty() {
                let name = &g.rules[at].name;
                let used = format!(
                    "{name} is still used by {}. Delete those first.",
                    listed(&users)
                );
                return err(StatusCode::CONFLICT, "rule_in_use", &used);
            }
            g.rules.remove(at)
        };
        if let Some(pg) = &self.pg
            && let Err(failure) = pg.alerting.delete_rule(id).await
        {
            if let Ok(mut g) = self.inner.write() {
                g.rules.push(rule);
            }
            return not_saved(failure);
        }
        if let Some(engine) = &self.alerting
            && let Ok(mut engine) = engine.write()
        {
            let _ = engine.delete_rule(id);
        }
        let audit = self.accounts.audit();
        audit
            .record_for(actor, "alert.rule.deleted", id, "applied", &rule.name)
            .await;
        StatusCode::NO_CONTENT.into_response()
    }
}

pub(super) async fn list_logs(State(s): State<AdminApiState>, h: HeaderMap, uri: Uri) -> Response {
    let q = uri.query().unwrap_or_default();
    let Some(limit) = parse_limit(q) else {
        return bad("invalid limit");
    };
    let (asset, level) = (
        qparam(q, "asset_id"),
        qparam(q, "level").map(|l| norm_level(&l)),
    );
    s.rd(&h, |g| {
        let items: Vec<_> = g
            .logs
            .iter()
            .rev()
            .filter(|e| {
                asset.as_deref().is_none_or(|id| e.asset_id == id)
                    && level.as_deref().is_none_or(|l| e.level == l)
            })
            .take(limit)
            .cloned()
            .collect();
        Json(items).into_response()
    })
}

pub(super) async fn ingest_log(
    State(s): State<AdminApiState>,
    h: HeaderMap,
    Json(mut e): Json<LogEntry>,
) -> Response {
    if !s.auth(&h) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    }
    e.asset_id = e.asset_id.trim().into();
    e.message = e.message.trim().into();
    e.level = norm_level(&fallback(&e.level, "info"));
    let lvl_ok = matches!(e.level.as_str(), "debug" | "info" | "warn" | "error");
    if e.asset_id.is_empty() || e.message.is_empty() || e.message.len() > MAX_LOG_BYTES || !lvl_ok {
        return bad("invalid log entry");
    }
    e.source = fallback(&e.source, "agent");
    if e.timestamp_unix == 0 {
        e.timestamp_unix = unix_now();
    }
    let created = {
        let Ok(mut g) = s.inner.write() else {
            return lock_err();
        };
        e.id = g.id("log");
        push_cap(&mut g.logs, e.clone());
        e
    };
    if let Some(pg) = &s.pg
        && let Err(msg) = pg_sync::persist_log(pg, &created).await
    {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "storage_error", &msg);
    }
    (StatusCode::CREATED, Json(created)).into_response()
}

pub(super) async fn list_audit(State(s): State<AdminApiState>, h: HeaderMap, uri: Uri) -> Response {
    let Some(limit) = parse_limit(uri.query().unwrap_or_default()) else {
        return bad("invalid limit");
    };
    if !s.auth(&h) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    }
    let entries = s.accounts.audit().latest(limit);
    let events: Vec<AuditEvent> = entries.into_iter().map(AuditEvent::from).collect();
    Json(events).into_response()
}

pub(super) async fn health_checks(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    if !s.auth(&h) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    }
    let ts = unix_now();
    let mk = |name: &str, res: Result<String, &str>| HealthCheck {
        name: name.into(),
        status: if res.is_ok() { "ok" } else { "error" }.into(),
        detail: res.unwrap_or_else(str::to_owned),
        checked_unix: ts,
    };
    let inv = s
        .store
        .list_assets()
        .await
        .map(|a| format!("{} devices", a.len()))
        .map_err(|_| "read failed");
    let al = s
        .store
        .list_alerts()
        .await
        .map(|a| format!("{} active alerts", a.iter().filter(|i| i.active).count()))
        .map_err(|_| "read failed");
    let pol = s
        .inner
        .read()
        .map(|g| {
            format!(
                "{} rules, {} silences, {} logs",
                g.rules.len(),
                g.silences.len(),
                g.logs.len()
            )
        })
        .map_err(|_| "lock unavailable");
    Json(vec![
        mk("inventory_store", inv),
        mk("alert_store", al),
        mk("admin_policy_store", pol),
    ])
    .into_response()
}

fn fallback(raw: &str, dflt: &str) -> String {
    let t = raw.trim();
    if t.is_empty() { dflt } else { t }.into()
}

fn norm_level(raw: &str) -> String {
    let l = raw.trim().to_ascii_lowercase();
    if l == "warning" { "warn".into() } else { l }
}

fn qparam(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|p| {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        (pct(k)? == key)
            .then(|| pct(v))
            .flatten()
            .map(|s| s.trim().into())
            .filter(|s: &String| !s.is_empty())
    })
}

fn parse_limit(q: &str) -> Option<usize> {
    match qparam(q, "limit") {
        None => Some(DEFAULT_LIMIT),
        Some(raw) => raw
            .parse::<usize>()
            .ok()
            .filter(|&n| n > 0)
            .map(|n| n.min(MAX_LIMIT)),
    }
}

fn pct(s: &str) -> Option<String> {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}
