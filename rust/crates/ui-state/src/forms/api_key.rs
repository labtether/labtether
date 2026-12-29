//! A new API key: what it is for, how long it lasts, and the key itself.

use labtether_client_core::hub_calls::{CreatedApiKey, NewApiKey};

const DAY: i64 = 86_400;

/// What a key may do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KeyAccess {
    #[default]
    HomeAssistant,
    Read,
    Operate,
    Everything,
}

impl KeyAccess {
    pub const ALL: [Self; 4] = [
        Self::HomeAssistant,
        Self::Read,
        Self::Operate,
        Self::Everything,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::HomeAssistant => "Home Assistant",
            Self::Read => "Viewer",
            Self::Operate => "Operator",
            Self::Everything => "Admin",
        }
    }

    pub const fn meaning(self) -> &'static str {
        match self {
            Self::HomeAssistant => {
                "Reads devices, live updates, alerts and saved actions. Acknowledges alerts, runs saved actions, and controls device power."
            }
            Self::Read => super::Role::Viewer.meaning(),
            Self::Operate => super::Role::Operator.meaning(),
            Self::Everything => super::Role::Admin.meaning(),
        }
    }

    const fn role(self) -> &'static str {
        match self {
            Self::Read => "viewer",
            Self::HomeAssistant | Self::Operate => "operator",
            Self::Everything => "admin",
        }
    }

    const fn scopes(self) -> &'static [&'static str] {
        match self {
            Self::HomeAssistant => &[
                "assets:read",
                "assets:run",
                "alerts:read",
                "alerts:write",
                "events:read",
                "actions:read",
                "actions:run",
            ],
            _ => &["*"],
        }
    }
}

/// When a key stops working.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KeyLife {
    #[default]
    Never,
    Days90,
    Year,
}

impl KeyLife {
    pub const ALL: [Self; 3] = [Self::Never, Self::Days90, Self::Year];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::Days90 => "In 90 days",
            Self::Year => "In a year",
        }
    }

    const fn seconds(self) -> Option<i64> {
        match self {
            Self::Never => None,
            Self::Days90 => Some(90 * DAY),
            Self::Year => Some(365 * DAY),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyForm {
    pub access: KeyAccess,
    pub life: KeyLife,
    /// The key, once the Hub has made it. It is shown this once.
    pub created: Option<CreatedApiKey>,
}

impl KeyForm {
    pub(super) fn key(&self, name: String, now_unix: i64) -> NewApiKey {
        let scopes = self.access.scopes().iter();
        NewApiKey {
            name,
            role: self.access.role().to_owned(),
            scopes: scopes.map(|&scope| scope.to_owned()).collect(),
            expires_unix: self.life.seconds().map(|seconds| now_unix + seconds),
        }
    }
}
