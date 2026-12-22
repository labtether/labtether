//! The ticket that opens the screen of a device.

use http::Method;
use serde::Serialize;

use crate::v3_mutations::RemoteViewTicketDto;
use crate::{ClientError, HubClient};

/// The WebSocket of the Hub that takes the ticket.
pub const REMOTE_VIEW_PATH: &str = "/api/v2/remote-view/ws";
/// The header that carries the ticket. In the address it would end up in the logs of proxies.
pub const TICKET_HEADER: &str = "x-labtether-ticket";
/// A page in a browser cannot send headers with a WebSocket. It offers this protocol, which the
/// Hub takes, and next to it the ticket with [`TICKET_PROTOCOL`] in front.
pub const SCREEN_PROTOCOL: &str = "labtether-screen";
pub const TICKET_PROTOCOL: &str = "labtether-ticket.";

#[derive(Serialize)]
struct Request<'a> {
    asset_id: &'a str,
    mode: &'static str,
}

impl HubClient {
    /// Asks to see the screen of a device, and with `control` also to type and click there.
    pub async fn ask_for_screen(
        &self,
        asset_id: &str,
        control: bool,
    ) -> Result<RemoteViewTicketDto, ClientError> {
        let request = Request {
            asset_id,
            mode: if control { "control" } else { "view" },
        };
        self.send_json(Method::POST, "api/v2/remote-view/tickets", Some(&request))
            .await
    }
}
