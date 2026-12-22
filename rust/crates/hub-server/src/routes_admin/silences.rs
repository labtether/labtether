//! Routes that create, list and end alert silences.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use labtether_hub_db::unix_now;

use super::models::{AlertSilence, CreateSilenceRequest};
use super::{AdminApiState, bad, err, lock_err, pg_sync};
use crate::access;
use crate::http_util::random_id;

pub(super) async fn list_silences(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    let now = unix_now();
    s.rd(&h, |g| {
        let open: Vec<_> = g
            .silences
            .iter()
            .filter(|sil| sil.ends_unix > now)
            .collect();
        Json(open).into_response()
    })
}

pub(super) async fn create_silence(
    State(s): State<AdminApiState>,
    h: HeaderMap,
    Json(req): Json<CreateSilenceRequest>,
) -> Response {
    if !s.auth(&h) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    }
    let mut silence = match read_request(req, unix_now()) {
        Ok(silence) => silence,
        Err(message) => return bad(message),
    };
    let created = {
        let Ok(mut g) = s.inner.write() else {
            return lock_err();
        };
        let rule = silence.matchers.get("rule_id");
        if rule.is_some_and(|id| !g.rules.iter().any(|known| known.id == *id)) {
            return bad("This alert rule does not exist.");
        }
        // Ended silences stay in the database, so a counted id could be taken already.
        silence.id = random_id("silence");
        g.silences.push(silence.clone());
        silence
    };
    if let Some(engine) = &s.alerting
        && let Ok(mut engine) = engine.write()
        && let Err(failure) = engine.create_silence(pg_sync::to_core_silence(&created))
    {
        forget(&s, &created.id);
        return bad(&failure.to_string());
    }
    if let Some(pg) = &s.pg
        && let Err(message) = pg_sync::persist_silence(pg, &created).await
    {
        eprintln!("labtether-hub: {message}");
        forget(&s, &created.id);
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "The Hub could not save this. Try again.",
        );
    }
    s.accounts
        .audit()
        .record(
            "alert.silence.created",
            &created.matcher,
            "applied",
            &created.reason,
        )
        .await;
    (StatusCode::CREATED, Json(created)).into_response()
}

/// Ends a silence now. Alerts of a device that is still down open at the next check.
pub(super) async fn delete_silence(
    State(s): State<AdminApiState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Response {
    if !s.auth(&h) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
    }
    let known = {
        let Ok(g) = s.inner.read() else {
            return lock_err();
        };
        g.silences.iter().find(|sil| sil.id == id).cloned()
    };
    let Some(silence) = known else {
        return err(
            StatusCode::NOT_FOUND,
            "not_found",
            "This silence does not exist.",
        );
    };
    if let Some(pg) = &s.pg
        && let Err(failure) = pg.alerting.cancel_silence(&id).await
    {
        eprintln!("labtether-hub: silence not ended: {failure}");
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "The Hub could not save this. Try again.",
        );
    }
    forget(&s, &id);
    s.accounts
        .audit()
        .record("alert.silence.ended", &silence.matcher, "applied", "")
        .await;
    StatusCode::NO_CONTENT.into_response()
}

fn forget(s: &AdminApiState, id: &str) {
    if let Ok(mut g) = s.inner.write() {
        g.silences.retain(|sil| sil.id != id);
    }
    if let Some(engine) = &s.alerting
        && let Ok(mut engine) = engine.write()
    {
        let _ = engine.delete_silence(id);
    }
}

fn read_request(req: CreateSilenceRequest, now: i64) -> Result<AlertSilence, &'static str> {
    let clean = |raw: Option<String>| {
        raw.map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    };
    let matcher = req.matcher.trim();
    let (key, value) = match (clean(req.asset_id), clean(req.rule_id)) {
        (Some(asset), None) => ("asset_id", asset),
        (None, Some(rule)) => ("rule_id", rule),
        (Some(_), Some(_)) => return Err("Silence a device or a rule, not both."),
        (None, None) => match (matcher.split_once('='), req.matchers.iter().next()) {
            (_, Some((key, value))) if req.matchers.len() == 1 => match key.as_str() {
                "asset_id" => ("asset_id", value.trim().to_owned()),
                "rule_id" => ("rule_id", value.trim().to_owned()),
                _ => return Err("Only a device or a rule can be silenced."),
            },
            (Some((key, value)), _) => match key.trim() {
                "asset_id" => ("asset_id", value.trim().to_owned()),
                "rule_id" => ("rule_id", value.trim().to_owned()),
                _ => return Err("Only a device or a rule can be silenced."),
            },
            (None, None) => ("asset_id", matcher.to_owned()),
            (None, Some(_)) => return Err("Silence one device or one rule at a time."),
        },
    };
    if value.is_empty() {
        return Err("Choose a device or a rule to silence.");
    }
    let starts_unix = if req.starts_unix > 0 {
        req.starts_unix
    } else {
        now
    };
    let ends_unix = match req.duration_seconds {
        Some(seconds) if seconds > 0 => starts_unix.saturating_add(seconds),
        Some(_) => return Err("The silence must last at least one second."),
        None => req.ends_unix,
    };
    if ends_unix <= starts_unix.max(now) {
        return Err("The end of the silence must be in the future.");
    }
    Ok(AlertSilence {
        id: String::new(),
        matcher: value.clone(),
        matchers: BTreeMap::from([(key.to_owned(), value)]),
        reason: req.reason.trim().to_owned(),
        created_by: access::actor(),
        starts_unix,
        ends_unix,
        created_unix: now,
    })
}
