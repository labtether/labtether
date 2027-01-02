//! Shows the screen of this device: joins what shows it here with the Hub.
//!
//! There are two ways. The helper of the agent captures the screen itself, see
//! [`labtether_agent_platform::screen`], or a VNC server on this device shows it. Which of them
//! may be used comes only from the settings of this device. The Hub can ask to open the screen
//! and cannot say where to connect.

mod helper;
mod server;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use data_encoding::BASE64URL_NOPAD;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use labtether_agent_platform::own_status::{Screen, ScreenSetting};
use labtether_agent_platform::screen::{Obstacle, Order, State};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedReadHalf;
use tokio::sync::{Semaphore, watch};
use tokio::time::{Instant, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::net::HubStream;
use crate::ws_transport::{WsTransportConfig, open_remote_view_socket};
pub use server::screen_server;

/// The word that tells the Hub and the apps that this device can show its screen now.
const CAPABILITY: &str = "remote_view";
/// Also, the agent shows it by itself, so there is no VNC password.
const DIRECT: &str = "remote_view.direct";
/// Also, somebody at the device has to allow it each time.
const ASKS: &str = "remote_view.asks";

const MAX_SCREENS: usize = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// The Hub sends a ping every 20 seconds.
const SILENCE: Duration = Duration::from_secs(65);
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// A VNC server counts each connection without a sign-in and closes its door after a few.
const GREET_EVERY: Duration = Duration::from_secs(60);
const CHUNK_BYTES: usize = 64 * 1024;
const MAX_NAME: usize = 64;
const HELPER_STOPPED: &str = "The screen helper on the device stopped.";
/// The most that fits into the frame that closes a WebSocket.
const MAX_REASON_BYTES: usize = 123;

type ToHub = SplitSink<WebSocketStream<HubStream>, Message>;
type FromHub = SplitStream<WebSocketStream<HubStream>>;

/// `LABTETHER_REMOTE_VIEW`: whether the agent itself may show the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnScreen {
    /// The person at the device allows it each time.
    Ask,
    On,
}

impl OwnScreen {
    /// `None` for a screen that stays closed.
    pub fn read(setting: &str) -> Result<Option<Self>, String> {
        match setting.trim().to_ascii_lowercase().as_str() {
            "" | "off" => Ok(None),
            "ask" => Ok(Some(Self::Ask)),
            "on" => Ok(Some(Self::On)),
            _ => Err(format!("{setting:?} is not off, ask or on")),
        }
    }
}

/// What the device offers right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Offer {
    Nothing,
    Own(OwnScreen),
    Server(SocketAddr),
    /// The agent may show the screen and cannot.
    Blocked(Obstacle),
}

/// The screen of this device.
pub struct RemoteView {
    own: Option<OwnScreen>,
    server: Option<SocketAddr>,
    hub: WsTransportConfig,
    offer: Mutex<Offer>,
    server_answers: AtomicBool,
    screens: Arc<Semaphore>,
    /// What the people at the device are told.
    told: Arc<watch::Sender<Screen>>,
}

/// Somebody who sees the screen, for as long as this lives.
struct Viewer(Arc<watch::Sender<Screen>>);

impl Viewer {
    fn of(screen: &Arc<watch::Sender<Screen>>) -> Self {
        screen.send_modify(|screen| screen.viewers += 1);
        Self(Arc::clone(screen))
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.0.send_modify(|screen| screen.viewers -= 1);
    }
}

impl RemoteView {
    pub fn new(own: Option<OwnScreen>, server: Option<SocketAddr>, hub: WsTransportConfig) -> Self {
        let setting = match own {
            None => ScreenSetting::Off,
            Some(OwnScreen::Ask) => ScreenSetting::Ask,
            Some(OwnScreen::On) => ScreenSetting::On,
        };
        let told = Screen {
            setting,
            ..Screen::default()
        };
        Self {
            told: Arc::new(watch::Sender::new(told)),
            own,
            server,
            hub,
            offer: Mutex::new(Offer::Nothing),
            server_answers: AtomicBool::new(false),
            screens: Arc::new(Semaphore::new(MAX_SCREENS)),
        }
    }

    /// What the device tells the Hub about its screen. An app that knows only the first word
    /// offers the screen; the others say why there is none.
    pub fn capabilities(&self) -> Vec<String> {
        match self.offer() {
            Offer::Nothing => Vec::new(),
            Offer::Own(own) => {
                let asks = (own == OwnScreen::Ask).then_some(ASKS);
                let words = [Some(CAPABILITY), Some(DIRECT), asks];
                words.into_iter().flatten().map(str::to_owned).collect()
            }
            Offer::Server(_) => vec![CAPABILITY.to_owned()],
            Offer::Blocked(obstacle) => vec![format!("{CAPABILITY}.{}", obstacle.word())],
        }
    }

    /// How many people see the screen now.
    pub fn open_screens(&self) -> usize {
        MAX_SCREENS - self.screens.available_permits()
    }

    /// Follows what the people at the device are told.
    pub fn follow(&self) -> watch::Receiver<Screen> {
        self.told.subscribe()
    }

    fn tell(&self, helper: Result<State, Obstacle>) {
        let (obstacle, control) = match helper {
            Ok(state) => (state.obstacle, state.control),
            Err(obstacle) => (Some(obstacle), None),
        };
        self.told.send_if_modified(|screen| {
            let is_new = (screen.obstacle, screen.control) != (obstacle, control);
            (screen.obstacle, screen.control) = (obstacle, control);
            is_new
        });
    }

    fn offer(&self) -> Offer {
        *self.offer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_offer(&self, offer: Offer) {
        let mut now = self.offer.lock().unwrap_or_else(PoisonError::into_inner);
        if *now == offer {
            return;
        }
        *now = offer;
        match offer {
            Offer::Nothing => log::info!("the VNC server does not answer"),
            Offer::Own(_) => log::info!("the screen of this device can be shown"),
            Offer::Server(address) => log::info!("the VNC server at {address} answers"),
            Offer::Blocked(obstacle) => log::warn!("no Remote View: {}", obstacle.say()),
        }
    }

    /// Finds out what can show the screen, for as long as the agent runs.
    pub async fn watch(self: Arc<Self>) {
        let mut greeted: Option<Instant> = None;
        loop {
            if let Some(server) = self.server {
                self.look_at_server(server, &mut greeted).await;
            }
            let helper = match self.own {
                Some(_) => {
                    let state = helper::state().await;
                    self.tell(state);
                    state.and_then(|state| state.obstacle.map_or(Ok(state.asks), Err))
                }
                None => Err(Obstacle::NoHelper),
            };
            self.set_offer(self.choose(helper));
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }

    /// The agent's own picture comes first: it needs no second password, and the person at the
    /// device sees who watches. `helper` says whether the system itself asks that person.
    fn choose(&self, helper: Result<bool, Obstacle>) -> Offer {
        let server = self
            .server
            .filter(|_| self.server_answers.load(Ordering::Relaxed));
        match (self.own, helper, server) {
            (Some(_), Ok(true), _) => Offer::Own(OwnScreen::Ask),
            (Some(own), Ok(false), _) => Offer::Own(own),
            (_, _, Some(server)) => Offer::Server(server),
            (Some(_), Err(obstacle), None) => Offer::Blocked(obstacle),
            (None, _, None) => Offer::Nothing,
        }
    }

    async fn look_at_server(&self, server: SocketAddr, greeted: &mut Option<Instant>) {
        let answers = &self.server_answers;
        if !server::is_listening(server.port()) {
            answers.store(false, Ordering::Relaxed);
            *greeted = None;
        } else if !answers.load(Ordering::Relaxed)
            && greeted.is_none_or(|last| last.elapsed() >= GREET_EVERY)
        {
            answers.store(server::greets(server).await, Ordering::Relaxed);
            *greeted = Some(Instant::now());
        }
    }

    /// Opens the screen for the person in `request` and passes it to the Hub until one of them
    /// ends it. An error is in words for the person who wants to see the screen.
    pub async fn open(&self, request: &str) -> Result<(), String> {
        let request = Request::read(request).ok_or("The Hub and the agent do not fit together.")?;
        let place = Arc::clone(&self.screens)
            .try_acquire_owned()
            .map_err(|_| "The screen of this device is open 4 times already.".to_owned())?;
        let source = match self.offer() {
            Offer::Own(own) => {
                let order = Order {
                    person: request.person,
                    control: request.control,
                    ask: own == OwnScreen::Ask,
                };
                let opened = helper::open(order).await;
                Source::Own(opened.map_err(|obstacle| obstacle.say().to_owned())?)
            }
            Offer::Server(address) => {
                let connect = TcpStream::connect(address);
                let Ok(Ok(server)) = timeout(CONNECT_TIMEOUT, connect).await else {
                    self.server_answers.store(false, Ordering::Relaxed);
                    self.set_offer(self.choose(Err(Obstacle::NoHelper)));
                    return Err("The VNC server on this device does not answer.".to_owned());
                };
                let _ = server.set_nodelay(true);
                Source::Server(server)
            }
            Offer::Blocked(obstacle) => return Err(obstacle.say().to_owned()),
            Offer::Nothing => return Err("This device does not offer its screen now.".to_owned()),
        };
        let hub = open_remote_view_socket(&self.hub, request.secret)
            .await
            .map_err(|error| {
                log::warn!("no connection to the Hub for Remote View: {error}");
                "The device could not open a connection to the Hub for its screen.".to_owned()
            })?;
        log::info!("Remote View opened");
        let told = Arc::clone(&self.told);
        tokio::spawn(async move {
            match source {
                Source::Own(helper) => {
                    let (from, to) = tokio::io::split(helper);
                    join(hub, Picture::Own(from), to, &told).await;
                }
                Source::Server(server) => {
                    let (from, to) = server.into_split();
                    join(hub, Picture::Server(from), to, &told).await;
                }
            }
            log::info!("Remote View closed");
            drop(place);
        });
        Ok(())
    }
}

enum Source {
    Own(helper::Stream),
    Server(TcpStream),
}

/// The side of a [`Source`] that gives the picture.
enum Picture {
    Own(ReadHalf<helper::Stream>),
    Server(OwnedReadHalf),
}

/// What the Hub sends with its command: a secret that proves to the Hub that this is the device
/// it asked, `view` or `control`, and the name of the person in base64url.
struct Request<'a> {
    secret: &'a str,
    control: bool,
    person: String,
}

impl<'a> Request<'a> {
    fn read(text: &'a str) -> Option<Self> {
        let mut parts = text.split(':');
        let (secret, mode, person) = (parts.next()?, parts.next()?, parts.next()?);
        let control = match mode {
            "view" => false,
            "control" => true,
            _ => return None,
        };
        let person = BASE64URL_NOPAD.decode(person.as_bytes()).ok()?;
        let person = String::from_utf8_lossy(&person);
        let letters = person.chars().filter(|letter| !letter.is_control());
        let person: String = letters.take(MAX_NAME).collect();
        let is_complete = parts.next().is_none() && !secret.is_empty() && !person.trim().is_empty();
        is_complete.then_some(Self {
            secret,
            control,
            person,
        })
    }
}

async fn join(
    hub: WebSocketStream<HubStream>,
    picture: Picture,
    mut to_screen: impl AsyncWrite + Unpin,
    told: &Arc<watch::Sender<Screen>>,
) {
    let (mut to_hub, mut from_hub) = hub.split();
    // The helper says why it closes the screen. A VNC server does not.
    let reason = tokio::select! {
        reason = async {
            match picture {
                Picture::Own(from) => {
                    let reason = helper::pass_to_hub(from, &mut to_hub, told).await;
                    reason.or_else(|| Some(HELPER_STOPPED.to_owned()))
                }
                Picture::Server(from) => {
                    let _viewer = Viewer::of(told);
                    pass_to_hub(from, &mut to_hub).await;
                    None
                }
            }
        } => reason,
        () = pass_to_screen(&mut from_hub, &mut to_screen) => None,
    };
    let frame = reason.map(|reason| CloseFrame {
        code: CloseCode::Away,
        reason: reason[..reason.floor_char_boundary(MAX_REASON_BYTES)].into(),
    });
    // Tells the Hub that this was no accident.
    let _ = timeout(WRITE_TIMEOUT, to_hub.send(Message::Close(frame))).await;
}

/// Waits for the Hub to take each part, so a slow connection slows the VNC server down.
async fn pass_to_hub(mut from_server: OwnedReadHalf, to_hub: &mut ToHub) {
    let mut chunk = vec![0_u8; CHUNK_BYTES];
    while let Ok(count @ 1..) = from_server.read(&mut chunk).await {
        let message = Message::binary(chunk[..count].to_vec());
        if to_hub.send(message).await.is_err() {
            return;
        }
    }
}

async fn pass_to_screen(from_hub: &mut FromHub, to_screen: &mut (impl AsyncWrite + Unpin)) {
    while let Ok(Some(Ok(message))) = timeout(SILENCE, from_hub.next()).await {
        match message {
            Message::Binary(bytes) => {
                let write = timeout(WRITE_TIMEOUT, to_screen.write_all(&bytes)).await;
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
mod tests;
