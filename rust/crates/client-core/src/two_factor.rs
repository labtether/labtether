//! Two-factor sign-in with an authenticator app, and the list of a person's sessions.

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::endpoints::validate_path_segment;
use crate::people::{SignIn, SignedIn};
use crate::{ClientError, HubClient};

const PATH: &str = "api/v2/auth/2fa";
const SESSIONS: &str = "api/v2/auth/sessions";

/// What the Hub answers to a right name and password.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum SignInStep {
    /// The account has two-factor sign-in: a code is still needed.
    CodeNeeded(CodeNeeded),
    Done(SignedIn),
}

/// The first step was right. `challenge_token` takes the code and gives no other access.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeNeeded {
    pub requires_2fa: bool,
    pub challenge_token: String,
    pub expires_unix: i64,
}

impl fmt::Debug for CodeNeeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeNeeded")
            .field("challenge_token", &"[REDACTED]")
            .field("expires_unix", &self.expires_unix)
            .finish_non_exhaustive()
    }
}

/// The caller's own two-factor sign-in, from `GET /api/v2/auth/2fa`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TwoFactorStatus {
    pub enabled: bool,
    pub enabled_unix: Option<i64>,
    pub recovery_codes_left: usize,
    /// The account signs in with a provider, which has its own second step.
    pub single_sign_on: bool,
    /// The account has a password that this Hub can change. An older Hub leaves it out.
    pub has_password: bool,
}

/// A new key for an authenticator app. It counts only after a right code.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TwoFactorSetup {
    /// For typing into the app.
    pub secret: String,
    /// For the QR code.
    pub uri: String,
    pub expires_unix: i64,
}

impl fmt::Debug for TwoFactorSetup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TwoFactorSetup([REDACTED])")
    }
}

/// New recovery codes. The Hub shows them once.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryCodes {
    pub recovery_codes: Vec<String>,
}

impl fmt::Debug for RecoveryCodes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryCodes([REDACTED])")
    }
}

/// A sign-in that still works, from `GET /api/v2/auth/sessions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    /// The one that asked.
    pub current: bool,
}

impl HubClient {
    /// Checks a name and password. A wrong one is [`ClientError::Unauthorized`].
    pub async fn sign_in(&self, who: &SignIn) -> Result<SignInStep, ClientError> {
        self.send_json_with_token(Method::POST, "api/v2/auth/login", Some(who), None)
            .await
    }

    /// Ends a sign-in with a code from the app, or with a recovery code.
    pub async fn sign_in_with_code(
        &self,
        challenge_token: &str,
        code: &str,
    ) -> Result<SignedIn, ClientError> {
        let body = json!({"challenge_token": challenge_token, "code": code});
        self.send_json_with_token(Method::POST, "api/v2/auth/login/2fa", Some(&body), None)
            .await
    }

    pub async fn two_factor_status(&self) -> Result<TwoFactorStatus, ClientError> {
        self.send_json(Method::GET, PATH, Option::<&()>::None).await
    }

    /// Makes a key. Two-factor sign-in stays off until [`Self::turn_on_two_factor`].
    pub async fn set_up_two_factor(&self, password: &str) -> Result<TwoFactorSetup, ClientError> {
        let body = json!({"password": password});
        self.send_json(Method::POST, &format!("{PATH}/setup"), Some(&body))
            .await
    }

    pub async fn turn_on_two_factor(&self, code: &str) -> Result<RecoveryCodes, ClientError> {
        let body = json!({"code": code});
        self.send_json(Method::POST, &format!("{PATH}/verify"), Some(&body))
            .await
    }

    pub async fn turn_off_two_factor(&self, password: &str, code: &str) -> Result<(), ClientError> {
        let body = json!({"password": password, "code": code});
        let _: Value = self.send_json(Method::DELETE, PATH, Some(&body)).await?;
        Ok(())
    }

    /// Replaces all recovery codes.
    pub async fn new_recovery_codes(&self, code: &str) -> Result<RecoveryCodes, ClientError> {
        let body = json!({"code": code});
        self.send_json(Method::POST, &format!("{PATH}/recovery-codes"), Some(&body))
            .await
    }

    /// Turns two-factor sign-in off for another person, who lost their codes.
    pub async fn reset_two_factor(&self, user_id: &str) -> Result<(), ClientError> {
        let id = validate_path_segment(user_id, "user id")?;
        let path = format!("api/v2/users/{id}/2fa");
        let _: Value = self
            .send_json(Method::DELETE, &path, Option::<&()>::None)
            .await?;
        Ok(())
    }

    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>, ClientError> {
        self.get_list(SESSIONS).await
    }

    pub async fn end_session(&self, id: &str) -> Result<(), ClientError> {
        let id = validate_path_segment(id, "session id")?;
        let path = format!("{SESSIONS}/{id}");
        let _: Value = self
            .send_json(Method::DELETE, &path, Option::<&()>::None)
            .await?;
        Ok(())
    }

    /// Ends all sessions of this person except the one that asks.
    pub async fn end_other_sessions(&self) -> Result<(), ClientError> {
        let _: Value = self
            .send_json(Method::DELETE, SESSIONS, Option::<&()>::None)
            .await?;
        Ok(())
    }

    /// Ends all sessions of another person.
    pub async fn end_user_sessions(&self, user_id: &str) -> Result<(), ClientError> {
        let id = validate_path_segment(user_id, "user id")?;
        let path = format!("api/v2/users/{id}/sessions");
        let _: Value = self
            .send_json(Method::DELETE, &path, Option::<&()>::None)
            .await?;
        Ok(())
    }
}
