//! People: who signs in, signing out, and adding users.

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::admin::UserSummary;
use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

/// Name and password of a person who signs in.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct SignIn {
    pub username: String,
    pub password: String,
}

impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignIn")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// A person who is signed in. `token` works like an API token until `expires_unix`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct SignedIn {
    /// Empty in a browser, which keeps the session in a cookie that no page can read.
    #[cfg_attr(target_family = "wasm", serde(default))]
    pub token: String,
    pub username: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub expires_unix: i64,
}

impl fmt::Debug for SignedIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedIn")
            .field("token", &"[REDACTED]")
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// A user to add.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct NewUser {
    pub username: String,
    pub password: String,
    /// `viewer`, `operator` or `admin`.
    pub role: String,
    pub display_name: String,
}

impl fmt::Debug for NewUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewUser")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

impl HubClient {
    /// The same Hub and the same connections, signed in with `token`.
    pub fn with_token(&self, token: impl Into<String>) -> Self {
        Self {
            token: Some(token.into()),
            ..self.clone()
        }
    }

    /// Ends the session of this client's token.
    pub async fn sign_out(&self) -> Result<(), ClientError> {
        let _: Value = self
            .send_json(Method::POST, "api/v2/auth/logout", Some(&json!({})))
            .await?;
        Ok(())
    }

    pub async fn create_user(&self, user: &NewUser) -> Result<UserSummary, ClientError> {
        self.send_json(Method::POST, "api/v2/users", Some(user))
            .await
    }

    /// Changes the password of this client's person. Their other sessions end.
    pub async fn change_password(&self, current: &str, new: &str) -> Result<(), ClientError> {
        let body = json!({"current_password": current, "new_password": new});
        let _: Value = self
            .send_json(Method::POST, "api/v2/auth/password", Some(&body))
            .await?;
        Ok(())
    }

    /// Gives another person a new password. All their sessions end.
    pub async fn set_user_password(&self, user_id: &str, new: &str) -> Result<(), ClientError> {
        let id = validate_path_segment(user_id, "user id")?;
        let path = format!("api/v2/users/{id}/password");
        let body = json!({"password": new});
        let _: Value = self.send_json(Method::PUT, &path, Some(&body)).await?;
        Ok(())
    }

    /// `role` is `viewer`, `operator` or `admin`.
    pub async fn set_user_role(
        &self,
        user_id: &str,
        role: &str,
    ) -> Result<UserSummary, ClientError> {
        let id = validate_path_segment(user_id, "user id")?;
        let path = format!("api/v2/users/{id}/role");
        self.send_json(Method::PUT, &path, Some(&json!({"role": role})))
            .await
    }
}
