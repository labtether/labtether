//! An alert rule: a limit for CPU, memory or disk.

use labtether_client_core::record_edits::{AlertRuleDraft, Percent, RecordDraft};

use super::{Editor, Field, FieldSpec, FormError, Slot, Typed, changed, merge, spec};
use crate::{AlertRuleItem, Compare, DesktopState, Measurement, Severity};

/// How many seconds the limit can be passed before an alert opens.
pub const WAITS: [u64; 5] = [0, 60, 300, 900, 3_600];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertRuleForm {
    pub(super) saved: Option<Box<AlertRuleItem>>,
    pub measurement: Measurement,
    pub compare: Compare,
    pub for_secs: u64,
    pub severity: Severity,
    /// `None` for every device.
    pub device: Option<String>,
    pub enabled: bool,
}

impl Default for AlertRuleForm {
    fn default() -> Self {
        Self {
            saved: None,
            measurement: Measurement::default(),
            compare: Compare::default(),
            for_secs: 300,
            severity: Severity::default(),
            device: None,
            enabled: true,
        }
    }
}

impl From<&AlertRuleItem> for AlertRuleForm {
    fn from(rule: &AlertRuleItem) -> Self {
        Self {
            measurement: rule.measurement,
            compare: rule.compare,
            for_secs: rule.for_secs,
            severity: rule.severity,
            device: rule.asset_id.clone(),
            enabled: rule.enabled,
            saved: Some(Box::new(rule.clone())),
        }
    }
}

impl AlertRuleForm {
    pub const fn is_new(&self) -> bool {
        self.saved.is_none()
    }

    /// The choices, with the saved one when another client chose something else.
    pub fn waits(&self) -> Vec<u64> {
        let saved = self.saved.as_ref().map(|rule| rule.for_secs);
        let mut waits: Vec<u64> = WAITS.into_iter().chain(saved).collect();
        waits.sort_unstable();
        waits.dedup();
        waits
    }
}

impl Editor for AlertRuleForm {
    fn noun(&self) -> &'static str {
        "alert rule"
    }

    fn saved(&self) -> Option<(&str, &str)> {
        let saved = self.saved.as_ref()?;
        Some((&saved.id, &saved.name))
    }

    fn fields(&self) -> Vec<FieldSpec> {
        vec![
            spec(Field::Name, "Name", "Disk almost full"),
            spec(Field::Limit, "Limit, in percent", "90"),
        ]
    }

    fn texts(&self) -> Vec<(Field, String)> {
        let Some(saved) = &self.saved else {
            return Vec::new();
        };
        vec![
            (Field::Name, saved.name.clone()),
            (Field::Limit, saved.limit.to_string()),
        ]
    }

    fn draft(&self, typed: Typed) -> Result<RecordDraft, FormError> {
        let saved = self.saved.as_deref();
        let name = typed.name()?;
        let limit = Percent::parse(&typed.text(Field::Limit))
            .ok_or_else(|| FormError::at(Field::Limit, "Enter a percentage from 0 to 100."))?;
        let slug = |text: &'static str| text.to_owned();
        Ok(RecordDraft::AlertRule(AlertRuleDraft {
            version: saved.map(|it| it.version.clone()),
            name: changed(name, saved.map(|it| &it.name)),
            metric: changed(self.measurement, saved.map(|it| &it.measurement))
                .map(|it| slug(it.slug())),
            comparator: changed(self.compare, saved.map(|it| &it.compare))
                .map(|it| slug(it.slug())),
            threshold: changed(limit, saved.map(|it| &it.limit)),
            for_secs: changed(self.for_secs, saved.map(|it| &it.for_secs)),
            severity: changed(self.severity, saved.map(|it| &it.severity))
                .map(|it| slug(it.slug())),
            asset_id: changed(self.device.clone(), saved.map(|it| &it.asset_id))
                .map(Option::unwrap_or_default),
            enabled: changed(self.enabled, saved.map(|it| &it.enabled)),
        }))
    }

    fn catch_up(&mut self, state: &DesktopState, _typed: Typed) {
        let Some(saved) = &self.saved else {
            return;
        };
        let mut rules = state.automation.alert_rules.iter();
        let Some(now) = rules.find(|rule| rule.id == saved.id) else {
            return;
        };
        let (before, now) = (Self::from(&**saved), Self::from(now));
        merge(&mut self.measurement, before.measurement, now.measurement);
        merge(&mut self.compare, before.compare, now.compare);
        merge(&mut self.for_secs, before.for_secs, now.for_secs);
        merge(&mut self.severity, before.severity, now.severity);
        merge(&mut self.device, before.device, now.device);
        merge(&mut self.enabled, before.enabled, now.enabled);
        self.saved = now.saved;
    }

    fn chosen(&self, slot: Slot) -> Vec<&str> {
        match slot {
            Slot::Device => vec![self.device.as_deref().unwrap_or_default()],
            _ => Vec::new(),
        }
    }

    fn pick(&mut self, _slot: Slot, id: &str) {
        self.device = Some(id.to_owned()).filter(|id| !id.is_empty());
    }

    fn place_of(&self, hub_field: &str) -> Option<Field> {
        match hub_field {
            "threshold" => Some(Field::Limit),
            "asset_id" => Some(Field::Chosen(Slot::Device)),
            _ => None,
        }
    }
}
