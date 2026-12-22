//! A WebSocket of the browser with the same shape as the one on the desktop.
//!
//! The browser sends the session cookie and the address of the page along, which is what the Hub
//! checks. It does not say why a connection failed.

use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::{Sink, Stream};
use js_sys::{ArrayBuffer, Uint8Array};
use tokio::sync::mpsc;
use url::Url;
use wasm_bindgen::JsCast;
use web_sys::{BinaryType, CloseEvent, MessageEvent, WebSocket};

use super::{Listener, on_event};
use crate::live_events::{Refusal, events_url};

/// How to reach the event stream of the Hub. The cookie stands in for the token.
#[derive(Clone)]
pub(crate) struct EventStream(Url);

impl EventStream {
    pub(crate) fn new(hub_url: &str, _: Option<&str>, (): (), _strict_pq: bool) -> Option<Self> {
        events_url(hub_url).map(Self)
    }

    pub(crate) async fn open(&self) -> Result<Socket, Refusal> {
        Socket::open(self.0.as_str()).await.ok_or(Refusal::ForNow)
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
    pub(crate) async fn open(url: &str) -> Option<Self> {
        let socket = WebSocket::new(url).ok()?;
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
