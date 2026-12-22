//! Typed runtime settings with validation bounds and defaults.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::OperationsError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKey {
    PollIntervalSeconds,
    HeartbeatTimeoutSeconds,
    RetentionDays,
    StrictPqTls,
    AutomaticAgentUpdates,
    RecordSessions,
    KeepRecordingsDays,
    MaxRecordingsMb,
}

impl SettingKey {
    pub const ALL: [Self; 8] = [
        Self::PollIntervalSeconds,
        Self::HeartbeatTimeoutSeconds,
        Self::RetentionDays,
        Self::StrictPqTls,
        Self::AutomaticAgentUpdates,
        Self::RecordSessions,
        Self::KeepRecordingsDays,
        Self::MaxRecordingsMb,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::PollIntervalSeconds => "console.poll_interval_seconds",
            Self::HeartbeatTimeoutSeconds => "agent.heartbeat_timeout_seconds",
            Self::RetentionDays => "storage.retention_days",
            Self::StrictPqTls => "security.strict_pq_tls",
            Self::AutomaticAgentUpdates => "agent.automatic_updates",
            Self::RecordSessions => "recordings.enabled",
            Self::KeepRecordingsDays => "recordings.keep_days",
            Self::MaxRecordingsMb => "recordings.max_size_mb",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, OperationsError> {
        let trimmed = raw.trim();
        Self::ALL
            .into_iter()
            .find(|key| key.as_str() == trimmed)
            .ok_or_else(|| OperationsError::NotFound(trimmed.to_owned()))
    }

    pub fn bounds(self) -> SettingBounds {
        match self {
            Self::PollIntervalSeconds => SettingBounds::Integer { min: 2, max: 120 },
            Self::HeartbeatTimeoutSeconds => SettingBounds::Integer { min: 15, max: 600 },
            Self::RetentionDays => SettingBounds::Integer { min: 1, max: 3650 },
            Self::StrictPqTls | Self::AutomaticAgentUpdates | Self::RecordSessions => {
                SettingBounds::Boolean
            }
            Self::KeepRecordingsDays => SettingBounds::Integer { min: 1, max: 365 },
            Self::MaxRecordingsMb => SettingBounds::Integer {
                min: 100,
                max: 1_000_000,
            },
        }
    }

    pub fn default_value(self) -> SettingValue {
        match self {
            Self::PollIntervalSeconds => SettingValue::Integer(5),
            Self::HeartbeatTimeoutSeconds => SettingValue::Integer(90),
            Self::RetentionDays => SettingValue::Integer(30),
            Self::StrictPqTls | Self::AutomaticAgentUpdates => SettingValue::Boolean(true),
            Self::RecordSessions => SettingValue::Boolean(false),
            Self::KeepRecordingsDays => SettingValue::Integer(30),
            Self::MaxRecordingsMb => SettingValue::Integer(5_120),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingBounds {
    Integer { min: i64, max: i64 },
    Boolean,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum SettingValue {
    Integer(i64),
    Boolean(bool),
}

impl SettingValue {
    pub fn value_type(self) -> &'static str {
        match self {
            Self::Integer(_) => "integer",
            Self::Boolean(_) => "boolean",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingSource {
    Default,
    Env,
    Ui,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingRecord {
    pub key: SettingKey,
    pub value: SettingValue,
    pub source: SettingSource,
    pub updated_by: String,
    pub updated_unix: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSettingsSnapshot {
    pub poll_interval_seconds: i64,
    pub heartbeat_timeout_seconds: i64,
    pub retention_days: i64,
    pub strict_pq_tls: bool,
}

/// Validates a typed setting value against the key's declared type and bounds.
pub fn validate_setting(key: SettingKey, value: &SettingValue) -> Result<(), OperationsError> {
    match (key.bounds(), *value) {
        (SettingBounds::Integer { min, max }, SettingValue::Integer(num)) => {
            if num < min || num > max {
                return Err(OperationsError::SettingValidation {
                    key: key.as_str().to_owned(),
                    reason: format!("must be between {min} and {max}, got {num}"),
                });
            }
            Ok(())
        }
        (SettingBounds::Boolean, SettingValue::Boolean(_)) => Ok(()),
        (expected, actual) => Err(OperationsError::SettingValidation {
            key: key.as_str().to_owned(),
            reason: format!(
                "expected {} value, got {}",
                match expected {
                    SettingBounds::Integer { .. } => "integer",
                    SettingBounds::Boolean => "boolean",
                },
                actual.value_type()
            ),
        }),
    }
}

/// In-memory typed runtime settings store seeded with validated defaults.
#[derive(Debug)]
pub struct RuntimeSettingsStore {
    records: BTreeMap<SettingKey, SettingRecord>,
}

impl Default for RuntimeSettingsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeSettingsStore {
    pub fn new() -> Self {
        let mut records = BTreeMap::new();
        for key in SettingKey::ALL {
            records.insert(
                key,
                SettingRecord {
                    key,
                    value: key.default_value(),
                    source: SettingSource::Default,
                    updated_by: String::new(),
                    updated_unix: 0,
                },
            );
        }
        Self { records }
    }

    pub fn get(&self, key: SettingKey) -> &SettingRecord {
        &self.records[&key]
    }

    pub fn set(
        &mut self,
        key: SettingKey,
        value: SettingValue,
        source: SettingSource,
        updated_by: &str,
        now_unix: i64,
    ) -> Result<&SettingRecord, OperationsError> {
        validate_setting(key, &value)?;
        let record = SettingRecord {
            key,
            value,
            source,
            updated_by: updated_by.trim().to_owned(),
            updated_unix: now_unix,
        };
        self.records.insert(key, record);
        Ok(&self.records[&key])
    }

    pub fn reset(&mut self, key: SettingKey, now_unix: i64) -> &SettingRecord {
        let record = SettingRecord {
            key,
            value: key.default_value(),
            source: SettingSource::Default,
            updated_by: String::new(),
            updated_unix: now_unix,
        };
        self.records.insert(key, record);
        &self.records[&key]
    }

    pub fn list(&self) -> Vec<&SettingRecord> {
        self.records.values().collect()
    }

    pub fn poll_interval_seconds(&self) -> i64 {
        match self.records[&SettingKey::PollIntervalSeconds].value {
            SettingValue::Integer(num) => num,
            SettingValue::Boolean(_) => unreachable!("validated integer setting"),
        }
    }

    pub fn heartbeat_timeout_seconds(&self) -> i64 {
        match self.records[&SettingKey::HeartbeatTimeoutSeconds].value {
            SettingValue::Integer(num) => num,
            SettingValue::Boolean(_) => unreachable!("validated integer setting"),
        }
    }

    pub fn retention_days(&self) -> i64 {
        match self.records[&SettingKey::RetentionDays].value {
            SettingValue::Integer(num) => num,
            SettingValue::Boolean(_) => unreachable!("validated integer setting"),
        }
    }

    pub fn strict_pq_tls(&self) -> bool {
        match self.records[&SettingKey::StrictPqTls].value {
            SettingValue::Boolean(flag) => flag,
            SettingValue::Integer(_) => unreachable!("validated boolean setting"),
        }
    }

    /// Whether the Hub updates the agents by itself. Each device can still refuse.
    pub fn automatic_agent_updates(&self) -> bool {
        self.records[&SettingKey::AutomaticAgentUpdates].value == SettingValue::Boolean(true)
    }

    pub fn snapshot(&self) -> RuntimeSettingsSnapshot {
        RuntimeSettingsSnapshot {
            poll_interval_seconds: self.poll_interval_seconds(),
            heartbeat_timeout_seconds: self.heartbeat_timeout_seconds(),
            retention_days: self.retention_days(),
            strict_pq_tls: self.strict_pq_tls(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{OperationsError, RuntimeSettingsStore, SettingKey, SettingSource, SettingValue};

    /// Risk: accepting out-of-range intervals, wrong value types, or disabling post-quantum
    /// TLS by default can overload agents, purge history, or weaken transport security.
    #[test]
    fn settings_defaults_and_bounds_validation() {
        let mut store = RuntimeSettingsStore::new();
        let initial = store.snapshot();
        assert_eq!(initial.poll_interval_seconds, 5);
        assert_eq!(initial.heartbeat_timeout_seconds, 90);
        assert_eq!(initial.retention_days, 30);
        assert!(initial.strict_pq_tls);

        assert_eq!(
            SettingKey::parse("security.strict_pq_tls").unwrap(),
            SettingKey::StrictPqTls
        );
        assert!(matches!(
            SettingKey::parse("unknown.key"),
            Err(OperationsError::NotFound(_))
        ));

        for (key, bad) in [
            (SettingKey::PollIntervalSeconds, SettingValue::Integer(1)),
            (SettingKey::PollIntervalSeconds, SettingValue::Integer(121)),
            (
                SettingKey::HeartbeatTimeoutSeconds,
                SettingValue::Integer(14),
            ),
            (
                SettingKey::HeartbeatTimeoutSeconds,
                SettingValue::Integer(601),
            ),
            (SettingKey::RetentionDays, SettingValue::Integer(0)),
            (SettingKey::RetentionDays, SettingValue::Integer(3651)),
            (SettingKey::StrictPqTls, SettingValue::Integer(1)),
            (SettingKey::RetentionDays, SettingValue::Boolean(true)),
        ] {
            assert!(
                matches!(
                    store.set(key, bad, SettingSource::Ui, "admin", 50),
                    Err(OperationsError::SettingValidation { .. })
                ),
                "expected rejection for {key:?} = {bad:?}"
            );
        }

        // Exact inclusive bounds succeed and update snapshot.
        store
            .set(
                SettingKey::PollIntervalSeconds,
                SettingValue::Integer(120),
                SettingSource::Ui,
                "admin",
                60,
            )
            .expect("max poll interval");
        store
            .set(
                SettingKey::HeartbeatTimeoutSeconds,
                SettingValue::Integer(15),
                SettingSource::Env,
                "",
                61,
            )
            .expect("min heartbeat timeout");
        store
            .set(
                SettingKey::RetentionDays,
                SettingValue::Integer(3650),
                SettingSource::Ui,
                "admin",
                62,
            )
            .expect("max retention");
        store
            .set(
                SettingKey::StrictPqTls,
                SettingValue::Boolean(false),
                SettingSource::Ui,
                "admin",
                63,
            )
            .expect("toggle pq tls");

        let updated = store.snapshot();
        assert_eq!(updated.poll_interval_seconds, 120);
        assert_eq!(updated.heartbeat_timeout_seconds, 15);
        assert_eq!(updated.retention_days, 3650);
        assert!(!updated.strict_pq_tls);
        assert_eq!(
            store.get(SettingKey::HeartbeatTimeoutSeconds).source,
            SettingSource::Env
        );

        let reset = store.reset(SettingKey::StrictPqTls, 70);
        assert_eq!(reset.value, SettingValue::Boolean(true));
        assert_eq!(reset.source, SettingSource::Default);
    }
}
