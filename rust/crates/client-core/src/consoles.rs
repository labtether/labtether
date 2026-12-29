//! IPMI Serial over LAN (SOL) BMCs and Agent local hardware serial console records.

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::endpoints::validate_path_segment;
use crate::terminal::TerminalSession;
use crate::{ClientError, HubClient};

const PATH: &str = "api/v2/consoles";

/// Default UDP port for IPMI 2.0 RMCP+ Serial over LAN.
pub const DEFAULT_IPMI_PORT: u16 = 623;
/// Default baud rate for hardware serial consoles.
pub const DEFAULT_SERIAL_BAUD: u32 = 115_200;
/// Standard baud rates accepted by Agent serial consoles.
pub const STANDARD_BAUD_RATES: [u32; 6] = [9_600, 19_200, 38_400, 57_600, 115_200, 230_400];

/// Transport kind of an out-of-band or hardware console.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsoleKind {
    #[default]
    IpmiSol,
    Serial,
}

impl ConsoleKind {
    pub const ALL: [Self; 2] = [Self::IpmiSol, Self::Serial];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::IpmiSol => "ipmi_sol",
            Self::Serial => "serial",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::IpmiSol => "IPMI SOL",
            Self::Serial => "Serial port",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ipmi_sol" | "ipmi" | "sol" => Some(Self::IpmiSol),
            "serial" => Some(Self::Serial),
            _ => None,
        }
    }
}

/// Cipher suite preference for IPMI 2.0 RMCP+ sessions.
pub const CIPHER_SUITE_AUTO: u8 = 0;
pub const CIPHER_SUITE_SHA1_AES128: u8 = 3;
pub const CIPHER_SUITE_SHA256_AES128: u8 = 17;

/// Saved IPMI SOL or local serial console returned by `GET /api/v2/consoles`.
///
/// Never contains the BMC password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleRecord {
    pub id: String,
    pub kind: ConsoleKind,
    pub name: String,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub cipher_suite: u8,
    #[serde(default)]
    pub device_path: String,
    #[serde(default)]
    pub baud_rate: u32,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_unix: i64,
    #[serde(default)]
    pub version: String,
}

/// Request payload to add, update, or test a console. `Debug` redacts `password`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ConsoleKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cipher_suite: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baud_rate: Option<u32>,
}

impl fmt::Debug for ConsoleDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleDraft")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("asset_id", &self.asset_id)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("cipher_suite", &self.cipher_suite)
            .field("device_path", &self.device_path)
            .field("baud_rate", &self.baud_rate)
            .finish_non_exhaustive()
    }
}

/// Outcome of `POST /api/v2/consoles/test` or `POST /api/v2/consoles/{id}/test`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleTest {
    pub ok: bool,
    #[serde(default)]
    pub found: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub cipher_suite: Option<u8>,
}

impl HubClient {
    /// Lists saved IPMI SOL and serial consoles.
    pub async fn list_consoles(&self) -> Result<Vec<ConsoleRecord>, ClientError> {
        self.send_json(Method::GET, PATH, Option::<&()>::None).await
    }

    /// Tests a new or saved console before or after saving.
    pub async fn test_console(
        &self,
        id: Option<&str>,
        draft: &ConsoleDraft,
    ) -> Result<ConsoleTest, ClientError> {
        let path = match id {
            Some(id) => format!("{PATH}/{}/test", validate_path_segment(id, "console id")?),
            None => format!("{PATH}/test"),
        };
        self.send_json(Method::POST, &path, Some(draft)).await
    }

    /// Removes a console record and its encrypted BMC password.
    pub async fn remove_console(&self, id: &str) -> Result<(), ClientError> {
        self.remove("consoles", id).await
    }

    /// Opens an interactive IPMI SOL or hardware serial console session.
    pub async fn open_console_terminal(
        &self,
        console_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalSession, ClientError> {
        let id = validate_path_segment(console_id, "console id")?;
        let session: TerminalSession = self
            .send_json(
                Method::POST,
                &format!("{PATH}/{id}/open"),
                Some(&json!({ "cols": cols, "rows": rows })),
            )
            .await?;
        validate_path_segment(session.session_id(), "terminal")?;
        Ok(session)
    }

    /// Sends a serial BREAK signal to an active IPMI SOL or hardware serial console session.
    pub async fn send_terminal_break(&self, session_id: &str) -> Result<(), ClientError> {
        let id = validate_path_segment(session_id, "terminal")?;
        self.send_json(
            Method::POST,
            &format!("api/v2/terminal/{id}/break"),
            Option::<&()>::None,
        )
        .await
    }
}
