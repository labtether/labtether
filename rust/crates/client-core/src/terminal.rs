//! Opening a shell on a device. The shell itself runs over a WebSocket, see
//! [`TerminalSession::socket_path`].

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

#[derive(Serialize)]
struct NewTerminal<'a> {
    asset_id: &'a str,
    cols: u16,
    rows: u16,
}

/// A shell that waits a few seconds for its socket.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TerminalSession {
    session_id: String,
    /// Whether the Hub keeps what the person sees. The app must say so.
    #[serde(default)]
    pub recorded: bool,
}

impl TerminalSession {
    /// Server-assigned session identifier.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Where the Hub passes on what the shell writes and what a person types.
    pub fn socket_path(&self) -> String {
        format!("/api/v2/terminal/{}/ws", self.session_id)
    }
}

impl HubClient {
    pub async fn open_terminal(
        &self,
        asset_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalSession, ClientError> {
        let body = NewTerminal {
            asset_id,
            cols,
            rows,
        };
        let path = "api/v2/terminal/sessions";
        let session: TerminalSession = self.send_json(Method::POST, path, Some(&body)).await?;
        // The ID becomes a part of an address.
        validate_path_segment(&session.session_id, "terminal")?;
        Ok(session)
    }
}
