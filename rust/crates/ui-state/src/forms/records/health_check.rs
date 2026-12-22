//! A health check: a web address or a TCP port that the Hub opens again and again.

use labtether_client_core::record_edits::{HealthCheckDraft, RecordDraft};

use super::{Editor, Field, FieldSpec, FormError, Typed, changed, merge, spec};
use crate::{DesktopState, HealthCheckItem};

/// How many seconds can be between two checks.
pub const INTERVALS: [u32; 5] = [30, 60, 300, 900, 3_600];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthCheckForm {
    pub(super) saved: Option<Box<HealthCheckItem>>,
    pub is_tcp: bool,
    pub interval: u32,
}

impl Default for HealthCheckForm {
    fn default() -> Self {
        Self {
            saved: None,
            is_tcp: false,
            interval: 60,
        }
    }
}

impl From<&HealthCheckItem> for HealthCheckForm {
    fn from(check: &HealthCheckItem) -> Self {
        Self {
            is_tcp: check.is_tcp,
            interval: check.interval_seconds,
            saved: Some(Box::new(check.clone())),
        }
    }
}

/// The text field for what is checked.
const fn place(is_tcp: bool) -> Field {
    if is_tcp {
        Field::HostPort
    } else {
        Field::Address
    }
}

impl HealthCheckForm {
    /// The choices, with the saved one when another client chose something else.
    pub fn intervals(&self) -> Vec<u32> {
        let saved = self.saved.as_ref().map(|check| check.interval_seconds);
        let mut intervals: Vec<u32> = INTERVALS.into_iter().chain(saved).collect();
        intervals.sort_unstable();
        intervals.dedup();
        intervals
    }
}

impl Editor for HealthCheckForm {
    fn noun(&self) -> &'static str {
        "health check"
    }

    fn saved(&self) -> Option<(&str, &str)> {
        let saved = self.saved.as_ref()?;
        Some((&saved.id, &saved.name))
    }

    fn fields(&self) -> Vec<FieldSpec> {
        vec![
            spec(Field::Name, "Name", "Router"),
            if self.is_tcp {
                spec(Field::HostPort, "Host and port", "nas01:22")
            } else {
                spec(Field::Address, "Address", "https://nas01.example.test")
            },
        ]
    }

    fn texts(&self) -> Vec<(Field, String)> {
        let Some(saved) = &self.saved else {
            return Vec::new();
        };
        vec![
            (Field::Name, saved.name.clone()),
            (place(saved.is_tcp), saved.target.clone()),
        ]
    }

    fn draft(&self, typed: Typed) -> Result<RecordDraft, FormError> {
        let saved = self.saved.as_deref();
        let name = typed.name()?;
        let missing = if self.is_tcp {
            "Enter a host and port."
        } else {
            "Enter an address."
        };
        let target = typed.filled(place(self.is_tcp), missing)?;
        let kind = if self.is_tcp { "tcp" } else { "http" };
        Ok(RecordDraft::HealthCheck(HealthCheckDraft {
            version: saved.map(|it| it.version.clone()),
            name: changed(name, saved.map(|it| &it.name)),
            check_type: changed(self.is_tcp, saved.map(|it| &it.is_tcp)).map(|_| kind.to_owned()),
            target: changed(target, saved.map(|it| &it.target)),
            interval_seconds: changed(self.interval, saved.map(|it| &it.interval_seconds)),
            enabled: saved.is_none().then_some(true),
        }))
    }

    fn catch_up(&mut self, state: &DesktopState, _typed: Typed) {
        let Some(saved) = &self.saved else {
            return;
        };
        let mut checks = state.automation.health_checks.iter();
        let Some(now) = checks.find(|check| check.id == saved.id) else {
            return;
        };
        let (before, now) = (Self::from(&**saved), Self::from(now));
        merge(&mut self.is_tcp, before.is_tcp, now.is_tcp);
        merge(&mut self.interval, before.interval, now.interval);
        self.saved = now.saved;
    }

    fn place_of(&self, hub_field: &str) -> Option<Field> {
        (hub_field == "target").then_some(place(self.is_tcp))
    }
}
