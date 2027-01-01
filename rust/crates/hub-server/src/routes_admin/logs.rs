//! The log store: the newest lines in memory for the lists, all of them in the database.

use std::collections::{HashMap, VecDeque};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use labtether_hub_db::unix_now;

use super::handlers::{parse_limit, qparam};
use super::models::LogEntry;
use super::{AdminApiState, MAX_LOG_BYTES, MAX_RECORDS, bad, err, pg_sync};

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
    if e.asset_id.is_empty()
        || e.message.is_empty()
        || e.message.len() > MAX_LOG_BYTES
        || !is_level(&e.level)
    {
        return bad("invalid log entry");
    }
    e.source = fallback(&e.source, "agent");
    if e.timestamp_unix == 0 {
        e.timestamp_unix = unix_now();
    }
    match s.keep_logs(vec![e]).await {
        Ok(kept) => (StatusCode::CREATED, Json(kept.into_iter().next())).into_response(),
        Err(msg) => err(StatusCode::INTERNAL_SERVER_ERROR, "storage_error", &msg),
    }
}

impl AdminApiState {
    /// Gives checked lines their ids, and keeps them in memory and, with one write, in the database.
    pub(crate) async fn keep_logs(
        &self,
        mut lines: Vec<LogEntry>,
    ) -> Result<Vec<LogEntry>, String> {
        {
            let mut guard = self.inner.write().map_err(|_| "lock unavailable")?;
            for line in &mut lines {
                line.id = guard.id("log");
            }
            guard.logs.extend(lines.iter().cloned());
            make_room(&mut guard.logs, MAX_RECORDS);
        }
        if let Some(pg) = &self.pg {
            pg_sync::persist_logs(pg, &lines).await?;
        }
        Ok(lines)
    }

    /// Forgets lines from before `cutoff_unix`, as the database does.
    pub(crate) fn forget_logs_before(&self, cutoff_unix: i64) {
        if let Ok(mut guard) = self.inner.write() {
            guard.logs.retain(|line| line.timestamp_unix >= cutoff_unix);
        }
    }
}

/// Removes the oldest lines of the device that has the most, so that a busy device does not push
/// out the lines of a quiet one.
fn make_room(logs: &mut VecDeque<LogEntry>, most: usize) {
    while logs.len() > most {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for line in logs.iter() {
            *counts.entry(&line.asset_id).or_default() += 1;
        }
        let Some((busiest, count)) = counts.into_iter().max_by_key(|(_, count)| *count) else {
            return;
        };
        let busiest = busiest.to_owned();
        // One line always goes, and the next round looks again who has the most.
        let mut excess = (logs.len() - most).min(count.div_ceil(2));
        logs.retain(|line| {
            let goes = excess > 0 && line.asset_id == busiest;
            excess -= usize::from(goes);
            !goes
        });
    }
}

pub(crate) fn is_level(level: &str) -> bool {
    matches!(level, "debug" | "info" | "warn" | "error")
}

pub(crate) fn norm_level(raw: &str) -> String {
    let l = raw.trim().to_ascii_lowercase();
    if l == "warning" { "warn".into() } else { l }
}

fn fallback(raw: &str, dflt: &str) -> String {
    let t = raw.trim();
    if t.is_empty() { dflt } else { t }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: one device that writes without end pushes the lines of all others off the Logs page.
    #[test]
    fn a_busy_device_only_pushes_out_its_own_lines() {
        let line = |asset: &str, n: usize| LogEntry {
            id: format!("log-{n}"),
            asset_id: asset.to_owned(),
            ..LogEntry::default()
        };
        let mut logs = VecDeque::from([line("quiet", 0)]);
        for n in 1..=40 {
            logs.push_back(line("busy", n));
            make_room(&mut logs, 10);
        }
        let ids: Vec<&str> = logs.iter().map(|line| line.id.as_str()).collect();
        assert_eq!(ids.len(), 10);
        assert_eq!((ids[0], ids[1], ids[9]), ("log-0", "log-32", "log-40"));
    }
}
