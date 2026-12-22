//! A second WebSocket to the Hub, for one screen. A picture there cannot hold up heartbeats
//! and commands on the first one.

use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use super::{
    MAX_WS_FRAME_BYTES, WsTransportConfig, WsTransportError, dial_stream, prepare_request,
};
use crate::net::HubStream;

/// Connects with `secret`, which the Hub sent for this one screen, instead of the credential
/// of the device.
pub async fn open_remote_view_socket(
    hub: &WsTransportConfig,
    secret: &str,
) -> Result<WebSocketStream<HubStream>, WsTransportError> {
    use WsTransportError as E;
    let base = hub.url.strip_suffix("/ws");
    let base = base.ok_or_else(|| E::InvalidUrl("not the address for agents".to_owned()))?;
    let hub = WsTransportConfig {
        url: format!("{base}/remote-view/ws"),
        agent_token: secret.to_owned(),
        ..hub.clone()
    };
    let (endpoint, request) = prepare_request(&hub)?;
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_FRAME_BYTES))
        .max_frame_size(Some(MAX_WS_FRAME_BYTES));
    let work = async {
        let (stream, _) = dial_stream(&endpoint, hub.ca_pem.as_deref(), hub.strict_pq).await?;
        tokio_tungstenite::client_async_with_config(request, stream, Some(limits))
            .await
            .map(|(socket, _)| socket)
            .map_err(|error| E::WebSocket(error.to_string()))
    };
    tokio::time::timeout(hub.connect_timeout, work)
        .await
        .map_err(|_| E::Timeout)?
}
