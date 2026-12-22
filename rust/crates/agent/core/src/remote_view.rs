//! Shows the screen of this device: joins the VNC server that runs on it with the Hub.
//!
//! The address of the VNC server comes only from the settings of this device and must be on
//! this device. The Hub can ask to open it and cannot say where to connect.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use crate::net::HubStream;
use crate::ws_transport::{WsTransportConfig, open_remote_view_socket};

/// The word that tells the Hub and the apps that this device can show its screen.
pub const CAPABILITY: &str = "remote_view";

const GREETING: &[u8] = b"RFB ";
const MAX_SCREENS: usize = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// The Hub sends a ping every 20 seconds.
const SILENCE: Duration = Duration::from_secs(65);
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// A VNC server counts each connection without a sign-in and closes its door after a few.
const GREET_EVERY: Duration = Duration::from_secs(60);
const CHUNK_BYTES: usize = 64 * 1024;

type ToHub = SplitSink<WebSocketStream<HubStream>, Message>;
type FromHub = SplitStream<WebSocketStream<HubStream>>;

/// Reads the setting: a port, or an address of this device with a port.
pub fn screen_server(setting: &str) -> Result<SocketAddr, String> {
    let text = setting.trim().to_ascii_lowercase();
    let text = match text.strip_prefix("localhost:") {
        Some(port) => port.to_owned(),
        None => text,
    };
    let address = match text.parse::<u16>() {
        Ok(port) => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
        Err(_) => text
            .parse()
            .map_err(|_| format!("{setting:?} is not an address such as 127.0.0.1:5900"))?,
    };
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err(format!(
            "{setting:?} is not on this device; use an address such as 127.0.0.1:5900"
        ));
    }
    Ok(address)
}

/// The VNC server of this device.
pub struct RemoteView {
    server: SocketAddr,
    hub: WsTransportConfig,
    answers: AtomicBool,
    screens: Arc<Semaphore>,
}

impl RemoteView {
    pub fn new(server: SocketAddr, hub: WsTransportConfig) -> Self {
        Self {
            server,
            hub,
            answers: AtomicBool::new(false),
            screens: Arc::new(Semaphore::new(MAX_SCREENS)),
        }
    }

    /// Whether a VNC server answered. Only then does the device offer its screen.
    pub fn is_available(&self) -> bool {
        self.answers.load(Ordering::Relaxed)
    }

    fn set_available(&self, answers: bool) {
        if self.answers.swap(answers, Ordering::Relaxed) != answers {
            let state = if answers {
                "answers"
            } else {
                "does not answer"
            };
            log::info!("the VNC server at {} {state}", self.server);
        }
    }

    /// Finds out whether the VNC server runs, for as long as the agent does.
    pub async fn watch(self: Arc<Self>) {
        let mut greeted: Option<Instant> = None;
        loop {
            if !is_listening(self.server.port()) {
                self.set_available(false);
                greeted = None;
            } else if !self.is_available()
                && greeted.is_none_or(|last| last.elapsed() >= GREET_EVERY)
            {
                self.set_available(greets(self.server).await);
                greeted = Some(Instant::now());
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }

    /// Connects to the VNC server and then to the Hub, and passes on what each one sends until
    /// one of them ends it. `secret` proves to the Hub that this is the device it asked.
    /// An error is in words for the person who wants to see the screen.
    pub async fn open(&self, secret: &str) -> Result<(), String> {
        let place = Arc::clone(&self.screens)
            .try_acquire_owned()
            .map_err(|_| "The screen of this device is open 4 times already.".to_owned())?;
        let connect = TcpStream::connect(self.server);
        let Ok(Ok(server)) = timeout(CONNECT_TIMEOUT, connect).await else {
            self.set_available(false);
            return Err("The VNC server on this device does not answer.".to_owned());
        };
        let _ = server.set_nodelay(true);
        let hub = open_remote_view_socket(&self.hub, secret)
            .await
            .map_err(|error| {
                log::warn!("no connection to the Hub for Remote View: {error}");
                "The device could not open a connection to the Hub for its screen.".to_owned()
            })?;
        log::info!("Remote View opened");
        tokio::spawn(async move {
            join(server, hub).await;
            log::info!("Remote View closed");
            drop(place);
        });
        Ok(())
    }
}

/// Linux says which ports are open. Elsewhere a server that answered once counts as running
/// until a connection fails.
#[cfg(target_os = "linux")]
fn is_listening(port: u16) -> bool {
    labtether_agent_platform::proc_net::read_listening_tcp_ports("/proc".as_ref()).contains(&port)
}

#[cfg(not(target_os = "linux"))]
const fn is_listening(_port: u16) -> bool {
    true
}

/// A VNC server speaks first and starts with "RFB ".
async fn greets(server: SocketAddr) -> bool {
    let greeting = async {
        let mut stream = TcpStream::connect(server).await?;
        let mut start = [0_u8; GREETING.len()];
        stream.read_exact(&mut start).await?;
        std::io::Result::Ok(start == GREETING)
    };
    matches!(timeout(CONNECT_TIMEOUT, greeting).await, Ok(Ok(true)))
}

async fn join(server: TcpStream, hub: WebSocketStream<HubStream>) {
    let (mut from_server, mut to_server) = server.into_split();
    let (mut to_hub, mut from_hub) = hub.split();
    tokio::select! {
        () = pass_to_hub(&mut from_server, &mut to_hub) => {}
        () = pass_to_server(&mut from_hub, &mut to_server) => {}
    }
    // Tells the Hub that this was no accident.
    let _ = timeout(WRITE_TIMEOUT, to_hub.send(Message::Close(None))).await;
}

/// Waits for the Hub to take each part, so a slow connection slows the VNC server down.
async fn pass_to_hub(from_server: &mut OwnedReadHalf, to_hub: &mut ToHub) {
    let mut chunk = vec![0_u8; CHUNK_BYTES];
    while let Ok(count @ 1..) = from_server.read(&mut chunk).await {
        let message = Message::binary(chunk[..count].to_vec());
        if to_hub.send(message).await.is_err() {
            return;
        }
    }
}

async fn pass_to_server(from_hub: &mut FromHub, to_server: &mut OwnedWriteHalf) {
    while let Ok(Some(Ok(message))) = timeout(SILENCE, from_hub.next()).await {
        match message {
            Message::Binary(bytes) => {
                let write = timeout(WRITE_TIMEOUT, to_server.write_all(&bytes)).await;
                if !matches!(write, Ok(Ok(()))) {
                    return;
                }
            }
            Message::Close(_) => return,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    use super::*;

    fn hub_at(port: u16) -> WsTransportConfig {
        WsTransportConfig {
            url: format!("ws://127.0.0.1:{port}/api/v2/agents/ws"),
            agent_token: "credential".to_owned(),
            asset_id: "nas01".to_owned(),
            hostname: "nas01".to_owned(),
            platform: "linux".to_owned(),
            capabilities: Vec::new(),
            ca_pem: None,
            strict_pq: true,
            connect_timeout: Duration::from_secs(5),
        }
    }

    async fn listener() -> (TcpListener, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        (listener, port)
    }

    /// Risk: a setting turns the agent into a way to other machines in the network.
    #[test]
    fn only_a_server_on_this_device_can_be_set() {
        for (setting, address) in [
            ("5900", "127.0.0.1:5900"),
            (" localhost:5901 ", "127.0.0.1:5901"),
            ("[::1]:5900", "[::1]:5900"),
        ] {
            let address = address.parse().expect("address");
            assert_eq!(screen_server(setting), Ok(address), "{setting}");
        }
        for setting in ["192.0.2.10:5900", "0.0.0.0:5900", "nas02:5900", "0", ""] {
            assert!(screen_server(setting).is_err(), "{setting}");
        }
    }

    /// Risk: the device offers its screen while something else, or nothing, answers there.
    #[tokio::test]
    async fn only_a_vnc_server_counts() {
        for (greeting, expected) in [
            (b"RFB 003.008\n".as_slice(), true),
            (b"SSH-2.0-OpenSSH\r\n".as_slice(), false),
        ] {
            let (server, port) = listener().await;
            tokio::spawn(async move {
                let (mut stream, _) = server.accept().await.expect("accept");
                stream.write_all(greeting).await.expect("greet");
            });
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            assert_eq!(greets(address).await, expected);
        }
        let (server, port) = listener().await;
        drop(server);
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        assert!(!greets(address).await);
    }

    /// Risk: keys do not reach the VNC server or the picture does not reach the Hub, or the
    /// Hub never hears that the VNC server stopped.
    #[tokio::test]
    async fn the_screen_and_the_hub_are_joined_until_one_ends_it() {
        let (server, server_port) = listener().await;
        let (hub, hub_port) = listener().await;
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, server_port));
        let remote = RemoteView::new(address, hub_at(hub_port));
        let accept = async {
            let (stream, _) = hub.accept().await.expect("accept");
            let check = |request: &Request, answer: Response| {
                assert_eq!(request.uri().path(), "/api/v2/agents/remote-view/ws");
                assert_eq!(request.headers()["authorization"], "Bearer one-time");
                Ok(answer)
            };
            accept_hdr_async(stream, check).await.expect("upgrade")
        };
        let (opened, mut hub_side) = tokio::join!(remote.open("one-time"), accept);
        opened.expect("open");
        let (mut screen, _) = server.accept().await.expect("agent connects");

        screen.write_all(b"RFB 003.008\n").await.expect("greet");
        let picture = hub_side.next().await.expect("open").expect("message");
        assert_eq!(picture, Message::binary(b"RFB 003.008\n".to_vec()));
        let key = Message::binary(vec![4, 1, 0, 0, 0, 0, 0, 97]);
        hub_side.send(key).await.expect("send");
        let mut arrived = [0; 8];
        screen.read_exact(&mut arrived).await.expect("key");
        assert_eq!(arrived, [4, 1, 0, 0, 0, 0, 0, 97]);

        drop(screen);
        let end = hub_side.next().await.expect("open").expect("message");
        assert!(matches!(end, Message::Close(_)), "{end:?}");
    }

    /// Risk: a person waits for a screen that cannot come.
    #[tokio::test]
    async fn a_stopped_server_is_named_and_not_offered_any_more() {
        let (server, port) = listener().await;
        drop(server);
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let remote = RemoteView::new(address, hub_at(port));
        remote.set_available(true);
        let refusal = remote.open("one-time").await.expect_err("nothing there");
        assert_eq!(refusal, "The VNC server on this device does not answer.");
        assert!(!remote.is_available());
    }
}
