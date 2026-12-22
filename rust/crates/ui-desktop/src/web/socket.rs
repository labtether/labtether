//! A WebSocket of the browser with the same shape as the one on the desktop.
//!
//! The browser sends the session cookie and the address of the page along, which is what the Hub
//! checks. It does not say why a connection failed.

use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::{Sink, Stream};
use js_sys::{Array, ArrayBuffer, Uint8Array};
use labtether_client_core::remote_view::{SCREEN_PROTOCOL, TICKET_PROTOCOL};
use tokio::sync::mpsc;
use url::Url;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{BinaryType, CloseEvent, MessageEvent, WebSocket};

use super::{Listener, on_event};
use crate::live_events::{Refusal, events_url};

/// How to open a WebSocket on the Hub, first of all its event stream. The cookie stands in for
/// the token.
#[derive(Clone)]
pub(crate) struct EventStream {
    pub(crate) url: Url,
    /// What a page can send along, because it cannot send headers.
    protocols: Vec<String>,
}

impl EventStream {
    pub(crate) fn new(hub_url: &str, _: Option<&str>, (): (), _strict_pq: bool) -> Option<Self> {
        let url = events_url(hub_url)?;
        let protocols = Vec::new();
        Some(Self { url, protocols })
    }

    /// The same with the ticket for a screen.
    pub(crate) fn with_ticket(mut self, ticket: &str) -> Option<Self> {
        let ticket = format!("{TICKET_PROTOCOL}{ticket}");
        self.protocols = vec![SCREEN_PROTOCOL.to_owned(), ticket];
        Some(self)
    }

    pub(crate) async fn open(&self, url: &Url) -> Result<Socket, Refusal> {
        let socket = Socket::open(url.as_str(), &self.protocols).await;
        socket.ok_or(Refusal::ForNow)
    }
}

/// The parts of a tungstenite message that LabTether uses. The browser answers pings itself and
/// does not show them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<CloseFrame>),
}

impl Message {
    pub(crate) const fn text(text: String) -> Self {
        Self::Text(text)
    }

    pub(crate) const fn binary(bytes: Vec<u8>) -> Self {
        Self::Binary(bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct CloseFrame {
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lost;

impl fmt::Display for Lost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the connection was lost")
    }
}

enum Heard {
    Open,
    Message(Message),
}

/// An open connection. Dropping it closes it.
pub(crate) struct Socket {
    socket: WebSocket,
    heard: mpsc::UnboundedReceiver<Heard>,
    _listeners: [Listener; 3],
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = self.socket.close();
    }
}

impl Socket {
    /// Connects to `url`. `None` when that did not work.
    async fn open(url: &str, protocols: &[String]) -> Option<Self> {
        let offered = Array::new();
        for protocol in protocols {
            offered.push(&JsValue::from_str(protocol));
        }
        let socket = WebSocket::new_with_str_sequence(url, &offered).ok()?;
        socket.set_binary_type(BinaryType::Arraybuffer);
        let (tell, heard) = mpsc::unbounded_channel();
        let opened = {
            let tell = tell.clone();
            on_event(&socket, "open", move |_| {
                let _ = tell.send(Heard::Open);
            })
        };
        let message = {
            let tell = tell.clone();
            on_event(&socket, "message", move |event| {
                let data = event.unchecked_into::<MessageEvent>().data();
                let message = match data.dyn_into::<ArrayBuffer>() {
                    Ok(bytes) => Message::Binary(Uint8Array::new(&bytes).to_vec()),
                    Err(text) => Message::Text(text.as_string().unwrap_or_default()),
                };
                let _ = tell.send(Heard::Message(message));
            })
        };
        let mut tell = Some(tell);
        let closed = on_event(&socket, "close", move |event| {
            let reason = event.unchecked_into::<CloseEvent>().reason();
            // The other listeners hold a sender each, so the end needs a word of its own.
            if let Some(tell) = tell.take() {
                let _ = tell.send(Heard::Message(Message::Close(Some(CloseFrame { reason }))));
            }
        });
        let mut socket = Self {
            socket,
            heard,
            _listeners: [opened, message, closed],
        };
        match socket.heard.recv().await {
            Some(Heard::Open) => Some(socket),
            _ => None,
        }
    }
}

impl Stream for Socket {
    type Item = Result<Message, Lost>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            return match self.heard.poll_recv(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(None) => Poll::Ready(None),
                Poll::Ready(Some(Heard::Open)) => continue,
                Poll::Ready(Some(Heard::Message(message))) => {
                    if matches!(message, Message::Close(_)) {
                        self.heard.close();
                    }
                    Poll::Ready(Some(Ok(message)))
                }
            };
        }
    }
}

impl Sink<Message> for Socket {
    type Error = Lost;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Lost>> {
        Poll::Ready(match self.socket.ready_state() {
            WebSocket::OPEN => Ok(()),
            _ => Err(Lost),
        })
    }

    fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), Lost> {
        let sent = match message {
            Message::Text(text) => self.socket.send_with_str(&text),
            Message::Binary(bytes) => self.socket.send_with_u8_array(&bytes),
            Message::Ping(_) | Message::Pong(_) => Ok(()),
            Message::Close(_) => self.socket.close(),
        };
        sent.map_err(|_| Lost)
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Lost>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Lost>> {
        Poll::Ready(self.socket.close().map_err(|_| Lost))
    }
}
