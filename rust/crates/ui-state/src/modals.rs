//! Pure GPUI-free state machine for desktop confirmation and draft modals.

use crate::validate_hub_url;

pub const MAX_GROUP_NAME_CHARS: usize = 80;
pub const SILENCE_DURATION_PRESETS: [u32; 4] = [15, 60, 240, 1440];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerActionKind {
    Reboot,
    Shutdown,
    WakeOnLan,
}

impl PowerActionKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Reboot => "Reboot",
            Self::Shutdown => "Shutdown",
            Self::WakeOnLan => "Wake-on-LAN",
        }
    }

    pub const fn confirm_label(self) -> &'static str {
        match self {
            Self::Reboot => "Reboot host",
            Self::Shutdown => "Shut down host",
            Self::WakeOnLan => "Send Wake-on-LAN",
        }
    }

    pub const fn is_destructive(self) -> bool {
        matches!(self, Self::Reboot | Self::Shutdown)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveModal {
    ConfirmPower {
        asset_id: String,
        asset_name: String,
        action: PowerActionKind,
    },
    CreateGroup {
        name: String,
        description: String,
        error: Option<String>,
    },
    CreateSilence {
        asset_id: String,
        asset_name: String,
        reason: String,
        duration_minutes: u32,
        error: Option<String>,
    },
    EditConnection {
        hub_url: String,
        strict_pq: bool,
        error: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalUiEvent {
    Open(ActiveModal),
    Close,
    SetField { field: &'static str, value: String },
    SetDurationMinutes(u32),
    ToggleStrictPq,
    Submit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalSubmission {
    PowerAction {
        asset_id: String,
        action: PowerActionKind,
    },
    CreateGroup {
        name: String,
        description: String,
    },
    CreateSilence {
        asset_id: String,
        reason: String,
        duration_minutes: u32,
    },
    SaveConnection {
        hub_url: String,
        strict_pq: bool,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModalState {
    pub active: Option<ActiveModal>,
}

impl ModalState {
    pub fn open(&mut self, modal: ActiveModal) {
        self.active = Some(modal);
    }

    pub fn close(&mut self) {
        self.active = None;
    }

    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// Applies a modal UI event and returns a validated submission when confirmed.
    pub fn apply_event(&mut self, event: ModalUiEvent) -> Option<ModalSubmission> {
        match event {
            ModalUiEvent::Open(modal) => {
                self.open(modal);
                None
            }
            ModalUiEvent::Close => {
                self.close();
                None
            }
            ModalUiEvent::SetField { field, value } => {
                self.set_field(field, value);
                None
            }
            ModalUiEvent::SetDurationMinutes(minutes) => {
                if let Some(ActiveModal::CreateSilence {
                    duration_minutes,
                    error,
                    ..
                }) = self.active.as_mut()
                {
                    *duration_minutes = minutes;
                    *error = None;
                }
                None
            }
            ModalUiEvent::ToggleStrictPq => {
                if let Some(ActiveModal::EditConnection { strict_pq, .. }) = self.active.as_mut() {
                    *strict_pq = !*strict_pq;
                }
                None
            }
            ModalUiEvent::Submit => self.submit(),
        }
    }

    fn set_field(&mut self, field: &'static str, value: String) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        match (active, field) {
            (ActiveModal::CreateGroup { name, error, .. }, "name") => {
                *name = value;
                *error = None;
            }
            (
                ActiveModal::CreateGroup {
                    description, error, ..
                },
                "description",
            ) => {
                *description = value;
                *error = None;
            }
            (ActiveModal::CreateSilence { reason, error, .. }, "reason") => {
                *reason = value;
                *error = None;
            }
            (ActiveModal::EditConnection { hub_url, error, .. }, "hub_url") => {
                *hub_url = value;
                *error = None;
            }
            _ => {}
        }
    }

    fn submit(&mut self) -> Option<ModalSubmission> {
        let active = self.active.as_mut()?;
        let submission = match active {
            ActiveModal::ConfirmPower {
                asset_id, action, ..
            } => {
                let trimmed_asset_id = asset_id.trim();
                if trimmed_asset_id.is_empty() {
                    return None;
                }
                ModalSubmission::PowerAction {
                    asset_id: trimmed_asset_id.to_owned(),
                    action: *action,
                }
            }
            ActiveModal::CreateGroup {
                name,
                description,
                error,
            } => {
                let trimmed_name = name.trim();
                if let Err(msg) = validate_group_name(trimmed_name) {
                    *error = Some(msg.to_owned());
                    return None;
                }
                ModalSubmission::CreateGroup {
                    name: trimmed_name.to_owned(),
                    description: description.trim().to_owned(),
                }
            }
            ActiveModal::CreateSilence {
                asset_id,
                reason,
                duration_minutes,
                error,
                ..
            } => {
                let trimmed_asset_id = asset_id.trim();
                let trimmed_reason = reason.trim();
                if let Err(msg) =
                    validate_silence(trimmed_asset_id, trimmed_reason, *duration_minutes)
                {
                    *error = Some(msg.to_owned());
                    return None;
                }
                ModalSubmission::CreateSilence {
                    asset_id: trimmed_asset_id.to_owned(),
                    reason: trimmed_reason.to_owned(),
                    duration_minutes: *duration_minutes,
                }
            }
            ActiveModal::EditConnection {
                hub_url,
                strict_pq,
                error,
            } => match validate_hub_url(hub_url) {
                Ok(normalized) => ModalSubmission::SaveConnection {
                    hub_url: normalized,
                    strict_pq: *strict_pq,
                },
                Err(msg) => {
                    *error = Some(msg);
                    return None;
                }
            },
        };
        self.active = None;
        Some(submission)
    }
}

fn validate_group_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("Group name is required");
    }
    if name.chars().any(char::is_control) {
        return Err("Group name cannot contain control characters");
    }
    if name.chars().count() > MAX_GROUP_NAME_CHARS {
        return Err("Group name must be 80 characters or fewer");
    }
    Ok(())
}

fn validate_silence(
    asset_id: &str,
    reason: &str,
    duration_minutes: u32,
) -> Result<(), &'static str> {
    if asset_id.is_empty() {
        return Err("Device ID is required");
    }
    if reason.is_empty() {
        return Err("Reason is required");
    }
    if reason.chars().any(char::is_control) {
        return Err("Reason cannot contain control characters");
    }
    if !SILENCE_DURATION_PRESETS.contains(&duration_minutes) {
        return Err("Select a duration of 15m, 1h, 4h, or 24h");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        ActiveModal, MAX_GROUP_NAME_CHARS, ModalState, ModalSubmission, ModalUiEvent,
        PowerActionKind,
    };

    /// Risk: destructive power actions firing on open or surviving cancel could reboot or
    /// shut down a host without explicit user confirmation.
    #[test]
    fn confirm_power_requires_explicit_submit_and_close_clears_state() {
        let mut state = ModalState::default();
        assert!(!state.is_open());

        let opened = state.apply_event(ModalUiEvent::Open(ActiveModal::ConfirmPower {
            asset_id: "asset-node-01".to_owned(),
            asset_name: "node01".to_owned(),
            action: PowerActionKind::Shutdown,
        }));
        assert!(opened.is_none());
        assert!(state.is_open());

        let cancelled = state.apply_event(ModalUiEvent::Close);
        assert!(cancelled.is_none());
        assert!(!state.is_open());
        assert!(state.apply_event(ModalUiEvent::Submit).is_none());

        state.open(ActiveModal::ConfirmPower {
            asset_id: "  asset-node-01  ".to_owned(),
            asset_name: "node01".to_owned(),
            action: PowerActionKind::Reboot,
        });
        assert_eq!(
            state.apply_event(ModalUiEvent::Submit),
            Some(ModalSubmission::PowerAction {
                asset_id: "asset-node-01".to_owned(),
                action: PowerActionKind::Reboot,
            })
        );
        assert!(!state.is_open());

        state.open(ActiveModal::ConfirmPower {
            asset_id: "   ".to_owned(),
            asset_name: "blank-id".to_owned(),
            action: PowerActionKind::WakeOnLan,
        });
        assert!(state.apply_event(ModalUiEvent::Submit).is_none());
        assert!(state.is_open());
    }

    /// Risk: blank or oversized group names pass into Hub requests or keep stale errors
    /// after the user corrects the draft.
    #[test]
    fn create_group_validates_blank_and_length_limits_then_submits() {
        let mut state = ModalState::default();
        state.open(ActiveModal::CreateGroup {
            name: String::new(),
            description: "  Core hosts  ".to_owned(),
            error: None,
        });

        assert!(state.apply_event(ModalUiEvent::Submit).is_none());
        assert!(state.is_open());
        assert!(matches!(
            &state.active,
            Some(ActiveModal::CreateGroup { error: Some(_), .. })
        ));

        state.apply_event(ModalUiEvent::SetField {
            field: "name",
            value: "a".repeat(MAX_GROUP_NAME_CHARS + 1),
        });
        assert!(matches!(
            &state.active,
            Some(ActiveModal::CreateGroup { error: None, .. })
        ));
        assert!(state.apply_event(ModalUiEvent::Submit).is_none());
        assert!(matches!(
            &state.active,
            Some(ActiveModal::CreateGroup { error: Some(_), .. })
        ));

        state.apply_event(ModalUiEvent::SetField {
            field: "name",
            value: "  Storage  ".to_owned(),
        });
        assert_eq!(
            state.apply_event(ModalUiEvent::Submit),
            Some(ModalSubmission::CreateGroup {
                name: "Storage".to_owned(),
                description: "Core hosts".to_owned(),
            })
        );
        assert!(!state.is_open());
    }

    /// Risk: alert silences with missing reasons or invalid durations either fail silently
    /// or mute alerts indefinitely.
    #[test]
    fn create_silence_validates_reason_and_duration_presets() {
        let mut state = ModalState::default();
        state.open(ActiveModal::CreateSilence {
            asset_id: "asset-nas-01".to_owned(),
            asset_name: "nas01".to_owned(),
            reason: "   ".to_owned(),
            duration_minutes: 60,
            error: None,
        });

        assert!(state.apply_event(ModalUiEvent::Submit).is_none());
        assert!(matches!(
            &state.active,
            Some(ActiveModal::CreateSilence { error: Some(_), .. })
        ));

        state.apply_event(ModalUiEvent::SetField {
            field: "reason",
            value: "Disk scrub".to_owned(),
        });
        state.apply_event(ModalUiEvent::SetDurationMinutes(90));
        assert!(state.apply_event(ModalUiEvent::Submit).is_none());
        assert!(matches!(
            &state.active,
            Some(ActiveModal::CreateSilence { error: Some(_), .. })
        ));

        state.apply_event(ModalUiEvent::SetDurationMinutes(240));
        assert_eq!(
            state.apply_event(ModalUiEvent::Submit),
            Some(ModalSubmission::CreateSilence {
                asset_id: "asset-nas-01".to_owned(),
                reason: "Disk scrub".to_owned(),
                duration_minutes: 240,
            })
        );
        assert!(!state.is_open());
    }

    /// Risk: saving malformed Hub URLs or failing to persist the strict post-quantum TLS
    /// toggle breaks client connectivity or weakens transport negotiation.
    #[test]
    fn edit_connection_rejects_invalid_url_and_toggles_strict_pq() {
        let mut state = ModalState::default();
        state.open(ActiveModal::EditConnection {
            hub_url: "ftp://192.0.2.10:8080".to_owned(),
            strict_pq: true,
            error: None,
        });

        assert!(state.apply_event(ModalUiEvent::Submit).is_none());
        assert!(state.is_open());
        assert!(matches!(
            &state.active,
            Some(ActiveModal::EditConnection { error: Some(_), .. })
        ));

        state.apply_event(ModalUiEvent::ToggleStrictPq);
        state.apply_event(ModalUiEvent::SetField {
            field: "hub_url",
            value: "  HTTPS://hub.example.com/  ".to_owned(),
        });
        assert_eq!(
            state.apply_event(ModalUiEvent::Submit),
            Some(ModalSubmission::SaveConnection {
                hub_url: "https://hub.example.com".to_owned(),
                strict_pq: false,
            })
        );
        assert!(!state.is_open());
    }
}
