//! Notification channels: where the Hub sends alerts, which ones, and how that went.

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

/// The channels, the newest messages and the number of phones in one answer.
pub const NOTIFICATIONS_PATH: &str = "api/v2/notifications";
const CHANNELS: &str = "api/v2/notifications/channels";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    #[default]
    Email,
    Ntfy,
    Gotify,
    Slack,
    /// The LabTether app on every iPhone that signed up with this Hub.
    Phone,
}

impl ChannelKind {
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Ntfy => "ntfy",
            Self::Gotify => "gotify",
            Self::Slack => "slack",
            Self::Phone => "phone",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailSecurity {
    /// Starts unencrypted and must switch to TLS, as on port 587.
    #[default]
    Starttls,
    /// TLS from the start, as on port 465.
    Tls,
    /// No encryption. Only for a server in the person's own network that needs no password.
    None,
}

/// Which alerts a channel sends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertLevel {
    #[default]
    All,
    /// Warnings and critical alerts.
    Warning,
    Critical,
}

impl AlertLevel {
    pub const fn slug(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }
}

/// How to reach the server of a channel. Each kind uses some of the fields. Passwords, tokens
/// and the address of a Slack webhook are never in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelSettings {
    /// The mail server, or the address of the ntfy or Gotify server.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub server: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<MailSecurity>,
    /// Without a name, the secret of an ntfy channel is an access token.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub username: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<String>,
    /// The ntfy topic.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub topic: String,
    /// The CA of a server whose certificate no public CA signed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_cert_pem: Option<String>,
}

/// The last failure of a channel, while nothing has arrived since.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelProblem {
    pub error: String,
    pub since_unix: i64,
    /// When the Hub tries again.
    pub next_try_unix: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelRecord {
    pub id: String,
    pub name: String,
    pub kind: ChannelKind,
    pub settings: ChannelSettings,
    pub has_secret: bool,
    pub enabled: bool,
    pub level: AlertLevel,
    /// The devices and groups it is for. Without any, it is for all.
    pub device_ids: Vec<String>,
    pub group_ids: Vec<String>,
    pub last_sent_unix: Option<i64>,
    pub problem: Option<ChannelProblem>,
    pub created_by: String,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// One message in the history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeliveryRecord {
    pub id: String,
    pub channel_id: String,
    pub message: String,
    /// `waiting`, `sent` or `failed`.
    pub status: String,
    pub error: Option<String>,
    pub attempts: u32,
    pub is_test: bool,
    pub created_unix: i64,
    /// When it was sent, or tried for the last time.
    pub updated_unix: i64,
    pub next_try_unix: Option<i64>,
}

/// Everything from `GET /api/v2/notifications`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    pub channels: Vec<ChannelRecord>,
    /// Newest first.
    pub deliveries: Vec<DeliveryRecord>,
    /// How many iPhones signed up.
    pub phones: usize,
    /// Whether the Hub can send to iPhones.
    pub phones_ready: bool,
}

/// A channel to add, or all settings of one that exists.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelDraft {
    pub name: String,
    pub kind: ChannelKind,
    pub settings: ChannelSettings,
    /// The password, token or Slack address. `None` keeps the saved one, "" removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    pub level: AlertLevel,
    pub device_ids: Vec<String>,
    pub group_ids: Vec<String>,
}

impl fmt::Debug for ChannelDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelDraft")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

/// Whether the server took a test message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelTest {
    pub ok: bool,
    pub error: Option<String>,
}

impl HubClient {
    pub async fn notifications(&self) -> Result<Notifications, ClientError> {
        self.send_json(Method::GET, NOTIFICATIONS_PATH, Option::<&()>::None)
            .await
    }

    pub async fn add_channel(&self, draft: &ChannelDraft) -> Result<ChannelRecord, ClientError> {
        self.send_json(Method::POST, CHANNELS, Some(draft)).await
    }

    pub async fn change_channel(
        &self,
        id: &str,
        draft: &ChannelDraft,
    ) -> Result<ChannelRecord, ClientError> {
        let path = format!("{CHANNELS}/{}", validate_path_segment(id, "channel id")?);
        self.send_json(Method::PUT, &path, Some(draft)).await
    }

    pub async fn delete_channel(&self, id: &str) -> Result<(), ClientError> {
        self.remove("notifications/channels", id).await
    }

    /// Sends a test message with the settings of a form, without saving them. With the `id` of
    /// a saved channel, a secret that was not typed again comes from there.
    pub async fn test_channel_draft(
        &self,
        id: Option<&str>,
        draft: &ChannelDraft,
    ) -> Result<ChannelTest, ClientError> {
        let path = match id {
            Some(id) => format!(
                "{CHANNELS}/{}/test",
                validate_path_segment(id, "channel id")?
            ),
            None => format!("{CHANNELS}/test"),
        };
        self.send_json(Method::POST, &path, Some(draft)).await
    }

    /// Sends a test message through a saved channel.
    pub async fn test_channel(&self, id: &str) -> Result<ChannelTest, ClientError> {
        let path = format!(
            "{CHANNELS}/{}/test",
            validate_path_segment(id, "channel id")?
        );
        self.send_json(Method::POST, &path, Option::<&()>::None)
            .await
    }
}
