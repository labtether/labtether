//! Request and response payloads for the authentication and enrollment API.

use std::fmt;

use labtether_hub_core::auth::Role;
use labtether_hub_core::secrets::EnrollmentTokenRecord;
use serde::{Deserialize, Serialize};

/// JSON error payload returned by authentication and enrollment routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

/// Mechanism used to authenticate a request to a protected route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    ApiToken,
    Session,
}

/// Request body for `POST /api/v2/auth/login`.
/// Its `Debug` output redacts `password`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

impl fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginRequest")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// Response body for `POST /api/v2/auth/login`.
/// Its `Debug` output redacts `token`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginResponse {
    pub token: String,
    pub user_id: String,
    pub username: String,
    pub role: Role,
    pub expires_unix: i64,
}

impl fmt::Debug for LoginResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginResponse")
            .field("token", &"[REDACTED]")
            .field("user_id", &self.user_id)
            .field("username", &self.username)
            .field("role", &self.role)
            .field("expires_unix", &self.expires_unix)
            .finish()
    }
}

/// Response body for `POST /api/v2/auth/logout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogoutResponse {
    pub revoked: bool,
}

/// Response body for `GET /api/v2/auth/me`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeResponse {
    pub principal_id: String,
    pub username: String,
    pub role: Role,
    pub auth_kind: AuthKind,
}

/// Request body for `POST /api/v2/enrollment/tokens`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreateEnrollmentTokenRequest {
    pub label: String,
    #[serde(default)]
    pub ttl_seconds: Option<i64>,
}

/// Response body returned once by `POST /api/v2/enrollment/tokens`.
/// Its `Debug` output redacts `token`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateEnrollmentTokenResponse {
    pub id: String,
    pub token: String,
    pub label: String,
    pub expires_unix: i64,
}

impl fmt::Debug for CreateEnrollmentTokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateEnrollmentTokenResponse")
            .field("id", &self.id)
            .field("token", &"[REDACTED]")
            .field("label", &self.label)
            .field("expires_unix", &self.expires_unix)
            .finish()
    }
}

/// Public enrollment token metadata returned by list and revoke endpoints.
/// Contains neither plaintext tokens nor token hashes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentTokenSummary {
    pub id: String,
    pub label: String,
    pub created_by: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    pub used_unix: Option<i64>,
    pub used_by_asset_id: Option<String>,
    pub revoked: bool,
}

impl From<EnrollmentTokenRecord> for EnrollmentTokenSummary {
    fn from(record: EnrollmentTokenRecord) -> Self {
        Self {
            id: record.id,
            label: record.label,
            created_by: record.created_by,
            created_unix: record.created_unix,
            expires_unix: record.expires_unix,
            used_unix: record.used_unix,
            used_by_asset_id: record.used_by_asset_id,
            revoked: record.revoked,
        }
    }
}

/// Request body for `POST /api/v2/enrollment/enroll`.
/// Its `Debug` output redacts `enrollment_token`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct EnrollAgentRequest {
    pub enrollment_token: String,
    pub asset_id: String,
    pub subject: String,
    pub fingerprint_sha256: String,
    #[serde(default)]
    pub not_before_unix: Option<i64>,
    #[serde(default)]
    pub not_after_unix: Option<i64>,
}

impl fmt::Debug for EnrollAgentRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrollAgentRequest")
            .field("enrollment_token", &"[REDACTED]")
            .field("asset_id", &self.asset_id)
            .field("subject", &self.subject)
            .field("fingerprint_sha256", &self.fingerprint_sha256)
            .field("not_before_unix", &self.not_before_unix)
            .field("not_after_unix", &self.not_after_unix)
            .finish()
    }
}
