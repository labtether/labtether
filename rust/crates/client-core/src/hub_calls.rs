//! [`HubClient`] methods for the controls and records added with
//! [`crate::hub_records`].

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::endpoints::validate_path_segment;
use crate::hub_records::{
    AlertRecord, ContainerHostRecord, ContainerRecord, EdgeRecord, HealthCheckRecord, NodeRecord,
    ScheduleRun, WebhookDelivery, WebhookRecord,
};
use crate::{ClientError, HubClient};

/// Name and password of the first admin account.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct FirstAccount {
    pub username: String,
    pub password: String,
    pub display_name: String,
}

impl fmt::Debug for FirstAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FirstAccount")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

/// What a new API key may do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NewApiKey {
    pub name: String,
    /// `viewer`, `operator` or `admin`.
    pub role: String,
    pub scopes: Vec<String>,
    pub expires_unix: Option<i64>,
}

/// A change of a group. A field that is `None` stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GroupEdit {
    /// The `version` of the group that the person saw. The Hub answers `409` when somebody
    /// changed the group since.
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// All devices of the group, not only the new ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_ids: Option<Vec<String>>,
}

/// A group after a change.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EditedGroup {
    pub id: String,
    pub name: String,
    pub description: String,
    pub asset_ids: Vec<String>,
    pub version: String,
}

/// A new API key. The Hub sends `secret` this once.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct CreatedApiKey {
    pub id: String,
    pub name: String,
    pub secret: String,
}

impl fmt::Debug for CreatedApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedApiKey")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

/// Whether somebody can sign in yet, from `GET /api/v2/auth/setup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct SetupStatus {
    pub account_exists: bool,
}

/// A control with an on and an off route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switchable {
    User,
    Schedule,
    Webhook,
    HealthCheck,
    NotificationChannel,
}

impl Switchable {
    fn path(self) -> &'static str {
        match self {
            Self::User => "users",
            Self::Schedule => "schedules",
            Self::Webhook => "webhooks",
            Self::HealthCheck => "synthetic-checks",
            Self::NotificationChannel => "notifications/channels",
        }
    }
}

impl HubClient {
    /// Asks whether somebody can sign in yet. Needs the Hub API token.
    pub async fn account_exists(&self) -> Result<bool, ClientError> {
        let status: SetupStatus = self.read("auth/setup").await?;
        Ok(status.account_exists)
    }

    /// Creates the first admin account. Needs the Hub API token.
    pub async fn create_first_account(&self, account: &FirstAccount) -> Result<(), ClientError> {
        let _: Value = self
            .send_json(Method::POST, "api/v2/auth/setup", Some(account))
            .await?;
        Ok(())
    }

    pub async fn create_api_key(&self, key: &NewApiKey) -> Result<CreatedApiKey, ClientError> {
        self.send_json(Method::POST, "api/v2/api-keys", Some(key))
            .await
    }

    pub async fn delete_api_key(&self, id: &str) -> Result<(), ClientError> {
        self.remove("api-keys", id).await
    }

    pub async fn delete_webhook(&self, id: &str) -> Result<(), ClientError> {
        self.remove("webhooks", id).await
    }

    pub async fn delete_schedule(&self, id: &str) -> Result<(), ClientError> {
        self.remove("schedules", id).await
    }

    /// Deletes a saved action. The Hub answers `409` with the names of the schedules that use
    /// it.
    pub async fn delete_action(&self, id: &str) -> Result<(), ClientError> {
        self.remove("actions", id).await
    }

    /// Deletes an update plan. The Hub answers `409` while it runs.
    pub async fn delete_update_plan(&self, id: &str) -> Result<(), ClientError> {
        let id = validate_path_segment(id, "update plan id")?;
        let path = format!("api/v2/updates/plans/{id}");
        let _: Value = self
            .send_json(Method::DELETE, &path, Option::<&()>::None)
            .await?;
        Ok(())
    }

    /// Deletes an alert rule. The Hub answers `409` with the silences that are for it.
    pub async fn delete_alert_rule(&self, id: &str) -> Result<(), ClientError> {
        self.remove("alerts/rules", id).await
    }

    /// Deletes a connection between two devices, never the devices.
    pub async fn delete_edge(&self, id: &str) -> Result<(), ClientError> {
        self.remove("topology/edges", id).await
    }

    /// Ends an alert silence now.
    pub async fn end_alert_silence(&self, id: &str) -> Result<(), ClientError> {
        self.remove("alerts/silences", id).await
    }

    pub async fn update_group(
        &self,
        id: &str,
        edit: &GroupEdit,
    ) -> Result<EditedGroup, ClientError> {
        let id = validate_path_segment(id, "group id")?;
        self.send_json(Method::PATCH, &format!("api/v2/groups/{id}"), Some(edit))
            .await
    }

    /// Deletes a group, never its devices. The Hub answers `409` with the names of what
    /// still uses the group.
    pub async fn delete_group(&self, id: &str) -> Result<(), ClientError> {
        self.remove("groups", id).await
    }

    /// Ends a group's maintenance window now.
    pub async fn end_group_maintenance(
        &self,
        group_id: &str,
        window_id: &str,
    ) -> Result<(), ClientError> {
        let group_id = validate_path_segment(group_id, "group id")?;
        self.remove(&format!("groups/{group_id}/maintenance"), window_id)
            .await
    }

    /// Turns a user, schedule, webhook or health check on or off.
    pub async fn set_enabled(
        &self,
        what: Switchable,
        id: &str,
        enabled: bool,
    ) -> Result<(), ClientError> {
        let id = validate_path_segment(id, "id")?;
        let verb = if enabled { "enable" } else { "disable" };
        let path = format!("api/v2/{}/{id}/{verb}", what.path());
        let _: Value = self
            .send_json(Method::POST, &path, Option::<&()>::None)
            .await?;
        Ok(())
    }

    /// Runs a schedule now and waits for its result.
    pub async fn run_schedule(&self, id: &str) -> Result<ScheduleRun, ClientError> {
        let id = validate_path_segment(id, "schedule id")?;
        let path = format!("api/v2/schedules/{id}/run");
        self.send_json(Method::POST, &path, Option::<&()>::None)
            .await
    }

    /// Sends a test event and reports what the other server answered.
    pub async fn test_webhook(&self, id: &str) -> Result<WebhookDelivery, ClientError> {
        let id = validate_path_segment(id, "webhook id")?;
        let path = format!("api/v2/webhooks/{id}/test");
        self.send_json(Method::POST, &path, Option::<&()>::None)
            .await
    }

    pub async fn list_node_records(&self) -> Result<Vec<NodeRecord>, ClientError> {
        self.read("nodes").await
    }

    pub async fn list_alert_records(&self) -> Result<Vec<AlertRecord>, ClientError> {
        self.read("alerts").await
    }

    pub async fn list_container_records(&self) -> Result<Vec<ContainerRecord>, ClientError> {
        self.read("containers").await
    }

    pub async fn list_container_hosts(&self) -> Result<Vec<ContainerHostRecord>, ClientError> {
        self.read("containers/hosts").await
    }

    pub async fn list_webhook_records(&self) -> Result<Vec<WebhookRecord>, ClientError> {
        self.read("webhooks").await
    }

    pub async fn list_health_check_records(&self) -> Result<Vec<HealthCheckRecord>, ClientError> {
        self.read("synthetic-checks").await
    }

    pub async fn list_edge_records(&self) -> Result<Vec<EdgeRecord>, ClientError> {
        self.read("edges").await
    }

    pub(crate) async fn read<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
    ) -> Result<T, ClientError> {
        let path = format!("api/v2/{path}");
        self.send_json(Method::GET, &path, Option::<&()>::None)
            .await
    }

    pub(crate) async fn remove(&self, collection: &str, id: &str) -> Result<(), ClientError> {
        let id = validate_path_segment(id, "id")?;
        let path = format!("api/v2/{collection}/{id}");
        self.send_json(Method::DELETE, &path, Option::<&()>::None)
            .await
    }
}
