//! Shared loopback HTTP test server helpers for operations control plane tests.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use super::{OpsControlState, ops_control_router};

pub(super) struct OpsTestServer {
    addr: SocketAddr,
    pub(super) state: OpsControlState,
    shutdown: Option<oneshot::Sender<()>>,
}

impl OpsTestServer {
    pub(super) async fn start(state: OpsControlState) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback port");
        let addr = listener.local_addr().expect("local addr");
        let app = ops_control_router(state.clone());
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });
        Self {
            addr,
            state,
            shutdown: Some(tx),
        }
    }

    pub(super) async fn send(
        &self,
        method: &str,
        path: &str,
        auth_header: Option<&str>,
        body: Option<&[u8]>,
    ) -> (u16, Vec<u8>) {
        let addr = self.addr;
        let method = method.to_owned();
        let path = path.to_owned();
        let auth_header = auth_header.map(str::to_owned);
        let body = body.map(<[u8]>::to_vec);
        tokio::task::spawn_blocking(move || {
            raw_http_call(
                addr,
                &method,
                &path,
                auth_header.as_deref(),
                body.as_deref(),
            )
        })
        .await
        .expect("join blocking http request")
    }
}

impl Drop for OpsTestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

fn raw_http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    auth_header: Option<&str>,
    body: Option<&[u8]>,
) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");

    let payload = body.unwrap_or(&[]);
    let mut req = format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(auth) = auth_header {
        req.push_str(&format!("Authorization: {auth}\r\n"));
    }
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .expect("write request head");
    if !payload.is_empty() {
        stream.write_all(payload).expect("write request body");
    }
    stream.flush().expect("flush request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("http header terminator");
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_ascii_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("parse http status");
    (status, raw[split + 4..].to_vec())
}

pub(super) fn encode_json(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("encode json request")
}
