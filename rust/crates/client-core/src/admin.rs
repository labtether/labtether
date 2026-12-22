//! Users, API keys and enrollment tokens.

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

/// A user from `GET /api/v2/users`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSummary {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub auth_provider: String,
    #[serde(default)]
    pub created_unix: i64,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub disabled: bool,
    /// False for an account without a password, made by an older Hub.
    #[serde(default = "yes")]
    pub can_sign_in: bool,
    /// Needs a code from an authenticator app after the password.
    #[serde(default)]
    pub two_factor: bool,
}

const fn yes() -> bool {
    true
}

/// An API key from `GET /api/v2/api-keys`. The key itself is never listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeySummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub created_unix: i64,
    #[serde(default)]
    pub expires_unix: Option<i64>,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// The first characters of the key, to tell keys apart.
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub last_used_unix: Option<i64>,
    #[serde(default)]
    pub created_by: Option<String>,
}

/// An enrollment token from `GET /api/v2/enrollment/tokens`. The token itself is never listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentTokenSummary {
    pub id: String,
    pub label: String,
    pub expires_unix: i64,
    #[serde(default)]
    pub used_unix: Option<i64>,
    #[serde(default)]
    pub used_by_asset_id: Option<String>,
    #[serde(default)]
    pub revoked: bool,
}

impl HubClient {
    pub async fn list_users(&self) -> Result<Vec<UserSummary>, ClientError> {
        self.get_list("api/v2/users").await
    }

    pub async fn list_api_keys(&self) -> Result<Vec<ApiKeySummary>, ClientError> {
        self.get_list("api/v2/api-keys").await
    }

    pub async fn list_enrollment_tokens(&self) -> Result<Vec<EnrollmentTokenSummary>, ClientError> {
        self.get_list("api/v2/enrollment/tokens").await
    }

    /// Revokes an enrollment token, so that no new device can join with it.
    pub async fn revoke_enrollment_token(
        &self,
        id: &str,
    ) -> Result<EnrollmentTokenSummary, ClientError> {
        let id = validate_path_segment(id, "enrollment token id")?;
        self.send_json(
            Method::DELETE,
            &format!("api/v2/enrollment/tokens/{id}"),
            Option::<&()>::None,
        )
        .await
    }

    pub(crate) async fn get_list<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
    ) -> Result<Vec<T>, ClientError> {
        self.send_json(Method::GET, path, Option::<&()>::None).await
    }
}
