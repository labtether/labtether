//! Input normalization and validation for alert rules, silences, and metric samples.

use labtether_protocol::canonical_enrollment_asset_id;

use super::{AlertRule, AlertSilence, AlertingError, MetricSample};

pub(super) fn normalize_and_validate_rule(mut rule: AlertRule) -> Result<AlertRule, AlertingError> {
    rule.id = rule.id.trim().to_owned();
    if rule.id.is_empty() {
        return Err(AlertingError::InvalidRule("missing id".to_owned()));
    }
    rule.name = rule.name.trim().to_owned();
    if rule.name.is_empty() {
        return Err(AlertingError::InvalidRule("missing name".to_owned()));
    }
    rule.metric = rule.metric.trim().to_owned();
    if rule.metric.is_empty() {
        return Err(AlertingError::InvalidRule("missing metric".to_owned()));
    }
    if !rule.threshold.is_finite() {
        return Err(AlertingError::InvalidRule(
            "threshold must be finite".to_owned(),
        ));
    }
    if rule.for_secs > i64::MAX as u64 {
        return Err(AlertingError::InvalidRule(
            "for_secs exceeds BIGINT range".to_owned(),
        ));
    }
    if let Some(scope) = rule.scope_asset_id {
        let normalized = canonical_enrollment_asset_id(&scope);
        if normalized.is_empty() {
            return Err(AlertingError::InvalidRule(
                "scope_asset_id is blank".to_owned(),
            ));
        }
        rule.scope_asset_id = Some(normalized);
    }
    Ok(rule)
}

pub(super) fn normalize_and_validate_silence(
    mut silence: AlertSilence,
) -> Result<AlertSilence, AlertingError> {
    silence.id = silence.id.trim().to_owned();
    if silence.id.is_empty() {
        return Err(AlertingError::InvalidSilence("missing id".to_owned()));
    }
    silence.created_by = silence.created_by.trim().to_owned();
    if silence.created_by.is_empty() {
        return Err(AlertingError::InvalidSilence(
            "missing created_by".to_owned(),
        ));
    }
    silence.reason = silence.reason.trim().to_owned();
    if silence.ends_unix <= silence.starts_unix {
        return Err(AlertingError::InvalidSilence(
            "ends_unix must be after starts_unix".to_owned(),
        ));
    }
    if let Some(asset_id) = silence.asset_id {
        let normalized = canonical_enrollment_asset_id(&asset_id);
        if normalized.is_empty() {
            return Err(AlertingError::InvalidSilence(
                "asset_id is blank".to_owned(),
            ));
        }
        silence.asset_id = Some(normalized);
    }
    if let Some(rule_id) = silence.rule_id {
        let trimmed = rule_id.trim().to_owned();
        if trimmed.is_empty() {
            return Err(AlertingError::InvalidSilence("rule_id is blank".to_owned()));
        }
        silence.rule_id = Some(trimmed);
    }
    Ok(silence)
}

pub(super) fn normalize_and_validate_sample(
    sample: &MetricSample,
) -> Result<(String, &str, f64), AlertingError> {
    let asset_id = canonical_enrollment_asset_id(&sample.asset_id);
    if asset_id.is_empty() {
        return Err(AlertingError::InvalidSample("missing asset_id".to_owned()));
    }
    let metric = sample.metric.trim();
    if metric.is_empty() {
        return Err(AlertingError::InvalidSample("missing metric".to_owned()));
    }
    if !sample.value.is_finite() {
        return Err(AlertingError::InvalidSample(
            "value must be finite".to_owned(),
        ));
    }
    Ok((asset_id, metric, sample.value))
}
