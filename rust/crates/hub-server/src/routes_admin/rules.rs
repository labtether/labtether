//! Alert rules: list, add and change.

use std::sync::PoisonError;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_hub_core::alerting::{MEASUREMENTS, measurement_word};
use labtether_hub_db::unix_now;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::access;
use crate::edits::{Editable, Versioned, changed, changes, finish, not_saved, renamed, required};
use crate::http_util::{ApiError, read_json_body};

use super::models::AlertRule;
use super::{AdminApiState, MAX_RECORDS, pg_sync};

const NOT_FOUND: &str = "This alert rule no longer exists.";
const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_NAME_LEN: usize = 160;
const MAX_ID_LEN: usize = 255;
const LONGEST_WAIT_SECS: u64 = 24 * 60 * 60;

impl Editable for AlertRule {
    fn fields(&self) -> Value {
        json!([
            self.name,
            self.metric,
            self.comparator,
            self.threshold,
            self.for_secs,
            self.severity,
            self.asset_id,
            self.enabled,
        ])
    }
}

/// Body of `PATCH /api/v2/alerts/rules/{id}`. A field that is left out stays as it is.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditRuleRequest {
    #[serde(default)]
    version: String,
    name: Option<String>,
    metric: Option<String>,
    comparator: Option<String>,
    threshold: Option<f64>,
    for_secs: Option<u64>,
    severity: Option<String>,
    /// Empty for every device.
    asset_id: Option<String>,
    enabled: Option<bool>,
}

/// A rule, and how many devices break it now.
#[derive(Serialize)]
pub(super) struct RuleAnswer {
    #[serde(flatten)]
    rule: Versioned<AlertRule>,
    firing: usize,
}

pub(super) async fn list_rules(
    State(state): State<AdminApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<RuleAnswer>>, ApiError> {
    signed_in(&state, &headers)?;
    let rules = {
        let records = state.inner.read();
        records
            .unwrap_or_else(PoisonError::into_inner)
            .rules
            .clone()
    };
    let answers = rules.into_iter().map(|rule| state.rule_answer(rule));
    Ok(Json(answers.collect()))
}

pub(super) async fn create_rule(
    State(state): State<AdminApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<RuleAnswer>), ApiError> {
    signed_in(&state, &headers)?;
    let mut rule: AlertRule = read_json_body(body, MAX_REQUEST_BYTES).await?;
    if rule.comparator.trim().is_empty() {
        "gt".clone_into(&mut rule.comparator);
    }
    if rule.severity.trim().is_empty() {
        "warning".clone_into(&mut rule.severity);
    }
    let mut rule = checked(rule)?;
    rule.created_unix = unix_now();
    rule.updated_unix = rule.created_unix;
    let actor = access::actor();
    let saved = finish(async move {
        let _one_at_a_time = state.rule_changes.lock().await;
        rule.id = {
            let records = state.inner.write();
            let mut records = records.unwrap_or_else(PoisonError::into_inner);
            if records.rules.len() >= MAX_RECORDS {
                return Err(ApiError::insufficient_storage(
                    "The Hub cannot store more alert rules.",
                ));
            }
            records.id("rule")
        };
        if let Some(pg) = &state.pg {
            pg_sync::persist_rule(pg, &rule).await.map_err(not_saved)?;
        }
        if let Some(engine) = &state.alerting {
            let mut engine = engine.write().unwrap_or_else(PoisonError::into_inner);
            let live = engine.create_rule(pg_sync::to_core_rule(&rule));
            live.map_err(not_saved)?;
        }
        {
            let records = state.inner.write();
            let mut records = records.unwrap_or_else(PoisonError::into_inner);
            records.rules.push(rule.clone());
        }
        let audit = state.accounts.audit();
        audit
            .record_for(
                &actor,
                "alert.rule.created",
                &rule.id,
                "applied",
                &rule.name,
            )
            .await;
        Ok(state.rule_answer(rule))
    });
    Ok((StatusCode::CREATED, Json(saved.await?)))
}

pub(super) async fn update_rule(
    State(state): State<AdminApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<RuleAnswer>, ApiError> {
    signed_in(&state, &headers)?;
    let req: EditRuleRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let actor = access::actor();
    let saved = finish(async move { state.edit_rule(&id, req, &actor).await });
    Ok(Json(saved.await?))
}

fn signed_in(state: &AdminApiState, headers: &HeaderMap) -> Result<(), ApiError> {
    if state.auth(headers) {
        Ok(())
    } else {
        Err(ApiError::unauthorized())
    }
}

/// Checks what a person entered, and fills in what follows from it.
fn checked(mut rule: AlertRule) -> Result<AlertRule, ApiError> {
    let refuse = |field, why: &str| Err(ApiError::bad_request(why).at(field));
    rule.name = required(&rule.name, "name", "a name", MAX_NAME_LEN)?;
    rule.metric = rule.metric.trim().to_ascii_lowercase();
    if measurement_word(&rule.metric).is_none() {
        let words: Vec<&str> = MEASUREMENTS.iter().map(|(_, _, word)| *word).collect();
        let why = format!("A rule can watch one of these: {}.", words.join(", "));
        return refuse("metric", &why);
    }
    rule.comparator = rule.comparator.trim().to_ascii_lowercase();
    if !matches!(rule.comparator.as_str(), "gt" | "gte" | "lt" | "lte" | "eq") {
        return refuse("comparator", "Choose above or below.");
    }
    if !(0.0..=100.0).contains(&rule.threshold) {
        return refuse("threshold", "Enter a percentage from 0 to 100.");
    }
    if rule.for_secs > LONGEST_WAIT_SECS {
        return refuse("for_secs", "Use at most 24 hours.");
    }
    rule.severity = rule.severity.trim().to_ascii_lowercase();
    if !matches!(rule.severity.as_str(), "info" | "warning" | "critical") {
        return refuse("severity", "Choose info, warning or critical.");
    }
    let asset = rule.asset_id.take().unwrap_or_default();
    let asset = asset.trim();
    if asset.len() > MAX_ID_LEN {
        return refuse("asset_id", "This device does not exist.");
    }
    rule.asset_id = (!asset.is_empty()).then(|| asset.to_owned());
    rule.target_scope = rule.asset_id.clone().unwrap_or_else(|| "fleet".to_owned());
    rule.kind.clone_from(&rule.metric);
    rule.status = if rule.enabled { "enabled" } else { "disabled" }.to_owned();
    Ok(rule)
}

impl AdminApiState {
    fn rule_answer(&self, rule: AlertRule) -> RuleAnswer {
        let firing = self.alerting.as_ref().map_or(0, |engine| {
            let engine = engine.read().unwrap_or_else(PoisonError::into_inner);
            engine.firing_count(&rule.id)
        });
        RuleAnswer {
            rule: rule.into(),
            firing,
        }
    }

    async fn edit_rule(
        &self,
        id: &str,
        req: EditRuleRequest,
        actor: &str,
    ) -> Result<RuleAnswer, ApiError> {
        let _one_at_a_time = self.rule_changes.lock().await;
        let before = {
            let records = self.inner.read();
            let records = records.unwrap_or_else(PoisonError::into_inner);
            let known = records.rules.iter().find(|rule| rule.id == id);
            known
                .cloned()
                .ok_or_else(|| ApiError::not_found(NOT_FOUND))?
        };
        before.check_version(&req.version, "alert rule")?;
        let old = before.clone();
        let mut after = checked(AlertRule {
            name: req.name.unwrap_or(old.name),
            metric: req.metric.unwrap_or(old.metric),
            comparator: req.comparator.unwrap_or(old.comparator),
            threshold: req.threshold.unwrap_or(old.threshold),
            for_secs: req.for_secs.unwrap_or(old.for_secs),
            severity: req.severity.unwrap_or(old.severity),
            asset_id: req.asset_id.or(old.asset_id),
            enabled: req.enabled.unwrap_or(old.enabled),
            ..old
        })?;
        if after.version() == before.version() {
            return Ok(self.rule_answer(before));
        }
        after.updated_unix = unix_now();
        if let Some(pg) = &self.pg {
            pg_sync::persist_rule(pg, &after).await.map_err(not_saved)?;
        }
        if let Some(engine) = &self.alerting {
            let mut engine = engine.write().unwrap_or_else(PoisonError::into_inner);
            let live = engine.update_rule(pg_sync::to_core_rule(&after));
            live.map_err(not_saved)?;
        }
        {
            let records = self.inner.write();
            let mut records = records.unwrap_or_else(PoisonError::into_inner);
            let known = records.rules.iter_mut().find(|rule| rule.id == id);
            let known = known.ok_or_else(|| ApiError::not_found(NOT_FOUND))?;
            known.clone_from(&after);
        }
        let limit = |rule: &AlertRule| {
            let AlertRule {
                metric, comparator, ..
            } = rule;
            (metric.clone(), comparator.clone(), rule.threshold.to_bits())
        };
        let turned = (before.enabled != after.enabled).then(|| {
            let word = if after.enabled { "on" } else { "off" };
            format!("Turned {word}.")
        });
        let what = changes([
            renamed(&before.name, &after.name),
            changed(&limit(&before), &limit(&after), "the limit"),
            changed(&before.for_secs, &after.for_secs, "the time"),
            changed(&before.severity, &after.severity, "the severity"),
            changed(&before.asset_id, &after.asset_id, "the device"),
            turned,
        ]);
        let (audit, detail) = (self.accounts.audit(), format!("{}: {what}", after.name));
        audit
            .record_for(actor, "alert.rule.updated", id, "applied", &detail)
            .await;
        Ok(self.rule_answer(after))
    }
}
