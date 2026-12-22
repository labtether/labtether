//! Downloads a file from the Hub this device belongs to, with the same address, certificate
//! rules and secret as its WebSocket.

use std::time::Duration;

use http::{HeaderValue, Request, StatusCode, Uri, header};
use http_body_util::{BodyExt, Empty, Limited};
pub use hyper::body::Bytes;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use serde::Deserialize;

use super::{WsTransportConfig, WsTransportError, dial_stream};
use crate::net::Endpoint;

/// The end of the WebSocket's address. Downloads are beside it.
const WS_NAME: &str = "/ws";
const ANSWER_LIMIT: Duration = Duration::from_secs(60);
const MAX_ERROR_BYTES: usize = 4096;

#[derive(Deserialize)]
struct Refusal {
    error: String,
}

/// An open download.
pub struct Download {
    body: Incoming,
    connection: tokio::task::JoinHandle<()>,
}

impl Drop for Download {
    fn drop(&mut self) {
        self.connection.abort();
    }
}

impl Download {
    /// Asks for `path` beside the WebSocket's address. Errors are sentences for the person.
    pub async fn open(hub: &WsTransportConfig, path: &str) -> Result<Self, String> {
        let name = host_and_port(&hub.url);
        match tokio::time::timeout(ANSWER_LIMIT, ask(hub, path)).await {
            Ok(Ok(Ok(download))) => Ok(download),
            Ok(Ok(Err(refusal))) => Err(refusal),
            Ok(Err(err)) => Err(err.plain(name)),
            Err(_) => Err(WsTransportError::Timeout.plain(name)),
        }
    }

    /// The next part, or `None` at the end. Each part has to arrive within `stall`.
    pub async fn next(&mut self, stall: Duration) -> Result<Option<Bytes>, String> {
        loop {
            match tokio::time::timeout(stall, self.body.frame()).await {
                Ok(None) => return Ok(None),
                Ok(Some(Ok(frame))) => {
                    if let Ok(data) = frame.into_data() {
                        return Ok(Some(data));
                    }
                }
                Ok(Some(Err(_))) | Err(_) => {
                    return Err("The connection to the Hub broke during the download.".to_owned());
                }
            }
        }
    }
}

fn host_and_port(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?']).next().unwrap_or_default()
}

/// The outer error is about the connection, the inner one is the Hub's own sentence.
async fn ask(
    hub: &WsTransportConfig,
    path: &str,
) -> Result<Result<Download, String>, WsTransportError> {
    use WsTransportError as E;
    let uri: Uri = hub
        .url
        .parse()
        .map_err(|_| E::InvalidUrl("not an address".into()))?;
    let endpoint = Endpoint::from_uri(&uri).map_err(|_| E::InvalidUrl("missing host".into()))?;
    let folder = uri
        .path()
        .strip_suffix(WS_NAME)
        .ok_or_else(|| E::InvalidUrl("not the address of a v3 Hub".into()))?;
    let secret = HeaderValue::from_str(&format!("Bearer {}", hub.agent_token.trim()))
        .map_err(|_| E::InvalidConfig("invalid agent_token header"))?;
    let request = Request::get(format!("{folder}/{path}"))
        .header(header::HOST, host_and_port(&hub.url))
        .header(header::USER_AGENT, "labtether-agent")
        .header(header::AUTHORIZATION, secret)
        .body(Empty::<Bytes>::new())
        .map_err(|_| E::InvalidUrl("not an address".into()))?;

    let (stream, _) = dial_stream(&endpoint, hub.ca_pem.as_deref(), hub.strict_pq).await?;
    let broken = |_: hyper::Error| E::Closed;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(broken)?;
    let connection = tokio::spawn(async move {
        let _ = connection.await;
    });
    let response = match sender.send_request(request).await {
        Ok(response) => response,
        Err(err) => {
            connection.abort();
            return Err(broken(err));
        }
    };
    let code = response.status();
    let download = Download {
        body: response.into_body(),
        connection,
    };
    if code == StatusCode::OK {
        return Ok(Ok(download));
    }
    refusal(code, download).await.map(Err)
}

async fn refusal(code: StatusCode, mut download: Download) -> Result<String, WsTransportError> {
    let body = Limited::new(&mut download.body, MAX_ERROR_BYTES)
        .collect()
        .await
        .map(|body| body.to_bytes())
        .unwrap_or_default();
    match serde_json::from_slice::<Refusal>(&body) {
        Ok(answer) if code != StatusCode::UNAUTHORIZED => Ok(answer.error),
        _ if code == StatusCode::NOT_FOUND => {
            Ok("The Hub has no update for this device.".to_owned())
        }
        _ => Err(WsTransportError::HttpStatus(code.as_u16())),
    }
}
