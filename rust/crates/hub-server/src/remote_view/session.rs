//! One open screen: the WebSocket of the person on one side and of the agent on the other.

use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, close_code};
use data_encoding::BASE64URL_NOPAD;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use labtether_protocol::CommandRequestData;
use labtether_rfb::{Gate, Mode};
use tokio::sync::oneshot;
use tokio::time::{Instant, interval, timeout};

use super::limits::Place;
use super::recorder::ScreenRecorder;
use super::{CONTROL_SCOPE, RemoteViewState};
use crate::access::Standing;
use crate::ws_broker::{BrokerError, WRITE_TIMEOUT};

const OPEN_COMMAND: &str = "sysop.remote_view.open";
/// The agent connects to its screen server and then to the Hub before it answers.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
/// How long both sides have to read why a screen closed.
const GOODBYE_TIMEOUT: Duration = Duration::from_secs(2);
const ACCESS_CHECK: Duration = Duration::from_secs(5);
const PING: Duration = Duration::from_secs(20);
const SILENCE: Duration = Duration::from_secs(65);
const LONGEST: Duration = Duration::from_secs(8 * 60 * 60);
/// The most that fits into the frame that closes a WebSocket.
const MAX_REASON_BYTES: usize = 123;

type Sender = SplitSink<WebSocket, Message>;
type Receiver = SplitStream<WebSocket>;

/// Why a screen is not open any more.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    PersonLeft,
    ScreenServerLeft,
    DeviceOffline,
    AccessEnded,
    NotVnc,
    TooLong,
    /// The device could not show its screen, or closed it, in its own words.
    Refused(String),
}

impl End {
    fn say(&self) -> &str {
        match self {
            Self::PersonLeft => "Disconnected.",
            Self::ScreenServerLeft => "The VNC server on the device ended the connection.",
            Self::DeviceOffline => "The device went offline.",
            Self::AccessEnded => "Your access ended.",
            Self::NotVnc => "The app sent something that is not VNC.",
            Self::TooLong => "This screen was open for 8 hours. Connect again.",
            Self::Refused(words) => words,
        }
    }

    const fn code(&self) -> u16 {
        match self {
            Self::PersonLeft => close_code::NORMAL,
            Self::AccessEnded | Self::NotVnc => close_code::POLICY,
            _ => close_code::AWAY,
        }
    }
}

pub(super) struct Session {
    pub state: RemoteViewState,
    pub actor: String,
    pub device: String,
    pub mode: Mode,
    pub is_recorded: bool,
    /// `None` when the routes run without the check in front of them, as in a test.
    pub standing: Option<Standing>,
    pub place: Option<Place>,
}

impl Session {
    pub async fn run(mut self, viewer: WebSocket) {
        let (mut to_viewer, mut from_viewer) = viewer.split();
        let mut opened = None;
        let recorder = ScreenRecorder::default();
        let mut device = None;
        let end = match self.reach_agent().await {
            Ok(agent) => {
                let (to_agent, from_agent) = device.insert(agent.split());
                let end = tokio::select! {
                    end = self.input(&mut from_viewer, to_agent, &mut opened, &recorder) => end,
                    end = self.picture(from_agent, &mut to_viewer, &recorder) => end,
                    end = self.watch() => end,
                };
                close(to_agent, &End::PersonLeft).await;
                end
            }
            Err(end) => end,
        };
        drop(recorder);
        close(&mut to_viewer, &end).await;
        // Before the audit log, which may have to wait for the database.
        self.place.take();
        self.record_end(opened, &end).await;
        // Input that nobody reads makes the system cut the connection, and the reason is lost.
        let _ = timeout(GOODBYE_TIMEOUT, async {
            let device = device.as_mut().map(|(_, from_agent)| from_agent);
            tokio::join!(hear_out(&mut from_viewer), async {
                if let Some(from_agent) = device {
                    hear_out(from_agent).await;
                }
            })
        })
        .await;
    }

    /// Asks the agent for a WebSocket and waits for it.
    async fn reach_agent(&self) -> Result<WebSocket, End> {
        let (session, agent) = oneshot::channel();
        let expected = &self.state.expected;
        let secret = expected
            .issue(session, OPEN_TIMEOUT)
            .ok_or_else(|| End::Refused("The Hub is busy. Try again.".to_owned()))?;
        let request = CommandRequestData {
            command: self.open_command(&secret),
            timeout: OPEN_TIMEOUT.as_secs() as i64,
            ..CommandRequestData::default()
        };
        let agents = &self.state.agents;
        let answer = agents
            .dispatch_command(&self.device, request, OPEN_TIMEOUT)
            .await;
        // Not usable any more, whatever the answer was.
        expected.redeem(&secret);
        match answer {
            Ok(reply) if reply.status == "ok" => match timeout(WRITE_TIMEOUT, agent).await {
                Ok(Ok(agent)) => Ok(agent),
                _ => Err(End::DeviceOffline),
            },
            Ok(reply) => Err(End::Refused(reply.output)),
            Err(BrokerError::CommandTimeout { .. }) => {
                Err(End::Refused("The device did not answer.".to_owned()))
            }
            Err(_) => Err(End::DeviceOffline),
        }
    }

    /// Also says who wants to see the screen, for the person at the device.
    fn open_command(&self, secret: &str) -> String {
        let mode = match self.mode {
            Mode::ViewOnly => "view",
            Mode::Control => "control",
        };
        let person = BASE64URL_NOPAD.encode(self.actor.as_bytes());
        format!("{OPEN_COMMAND}:{secret}:{mode}:{person}")
    }

    /// Passes on what the person sends, as far as they may.
    async fn input(
        &self,
        from_viewer: &mut Receiver,
        to_agent: &mut Sender,
        opened: &mut Option<Instant>,
        recorder: &ScreenRecorder,
    ) -> End {
        let mut gate = Gate::new(self.mode);
        let mut ping = interval(PING);
        let mut heard = Instant::now();
        loop {
            let message = tokio::select! {
                message = from_viewer.next() => message,
                _ = ping.tick() => {
                    if heard.elapsed() > SILENCE {
                        return End::PersonLeft;
                    }
                    if !send(to_agent, Message::Ping(Vec::new().into())).await {
                        return End::ScreenServerLeft;
                    }
                    continue;
                }
            };
            heard = Instant::now();
            let bytes = match message {
                Some(Ok(Message::Binary(bytes))) => bytes,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(Message::Text(_))) => return End::NotVnc,
                Some(Ok(Message::Close(_)) | Err(_)) | None => return End::PersonLeft,
            };
            if !self.has_access() {
                return End::AccessEnded;
            }
            let Ok(allowed) = gate.pass(&bytes) else {
                return End::NotVnc;
            };
            if opened.is_none() && gate.signed_in() {
                *opened = Some(Instant::now());
                self.record("remote_view.open", "succeeded", self.kind())
                    .await;
                // The description of the screen follows what is sent next.
                recorder.start(self).await;
            }
            if !allowed.is_empty() && !send(to_agent, Message::Binary(allowed.into())).await {
                return End::ScreenServerLeft;
            }
        }
    }

    /// Passes on what the screen server sends. A person with a slow connection gets fewer
    /// pictures, not older ones: their app asks for the next one when it has the last.
    async fn picture(
        &self,
        from_agent: &mut Receiver,
        to_viewer: &mut Sender,
        recorder: &ScreenRecorder,
    ) -> End {
        let mut ping = interval(PING);
        let mut heard = Instant::now();
        loop {
            let message = tokio::select! {
                message = from_agent.next() => message,
                _ = ping.tick() => {
                    if heard.elapsed() > SILENCE {
                        return End::DeviceOffline;
                    }
                    if !send(to_viewer, Message::Ping(Vec::new().into())).await {
                        return End::PersonLeft;
                    }
                    continue;
                }
            };
            heard = Instant::now();
            match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if !self.has_access() {
                        return End::AccessEnded;
                    }
                    recorder.picture(&bytes);
                    if !send(to_viewer, Message::Binary(bytes)).await {
                        return End::PersonLeft;
                    }
                }
                Some(Ok(Message::Close(frame))) => return closed_by_device(frame.as_ref()),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return End::DeviceOffline,
            }
        }
    }

    /// Ends a screen on which nothing moves, too.
    async fn watch(&self) -> End {
        let start = Instant::now();
        let mut check = interval(ACCESS_CHECK);
        loop {
            check.tick().await;
            if !self.has_access() {
                return End::AccessEnded;
            }
            if !self.state.is_connected(&self.device) {
                return End::DeviceOffline;
            }
            if start.elapsed() > LONGEST {
                return End::TooLong;
            }
        }
    }

    fn has_access(&self) -> bool {
        let Some(standing) = &self.standing else {
            return true;
        };
        standing.holds() && (self.mode == Mode::ViewOnly || standing.may(CONTROL_SCOPE))
    }

    const fn kind(&self) -> &'static str {
        match self.mode {
            Mode::ViewOnly => "view only",
            Mode::Control => "control",
        }
    }

    async fn record_end(&self, opened: Option<Instant>, end: &End) {
        let Some(opened) = opened else {
            // Also when the person gave up, or did not know the password.
            let detail = match end {
                End::PersonLeft => self.kind().to_owned(),
                _ => format!("{}: {}", self.kind(), end.say()),
            };
            return self.record("remote_view.open", "failed", &detail).await;
        };
        let minutes = opened.elapsed().as_secs() / 60;
        let detail = format!("after {minutes} min: {}", end.say());
        self.record("remote_view.close", "succeeded", &detail).await;
    }

    async fn record(&self, action: &str, outcome: &str, detail: &str) {
        let audit = &self.state.audit;
        audit
            .record_for(&self.actor, action, &self.device, outcome, detail)
            .await;
    }
}

/// The agent says why it closed its own picture. A VNC server gives no reason.
fn closed_by_device(frame: Option<&CloseFrame>) -> End {
    let words = frame.map_or("", |frame| frame.reason.as_str());
    let words: String = words.chars().filter(|it| !it.is_control()).collect();
    if words.trim().is_empty() {
        End::ScreenServerLeft
    } else {
        End::Refused(words)
    }
}

async fn send(to: &mut Sender, message: Message) -> bool {
    matches!(timeout(WRITE_TIMEOUT, to.send(message)).await, Ok(Ok(())))
}

async fn hear_out(from: &mut Receiver) {
    while let Some(Ok(_)) = from.next().await {}
}

async fn close(to: &mut Sender, end: &End) {
    let mut reason = end.say().to_owned();
    while reason.len() > MAX_REASON_BYTES {
        reason.pop();
    }
    let frame = CloseFrame {
        code: end.code(),
        reason: Utf8Bytes::from(reason),
    };
    send(to, Message::Close(Some(frame))).await;
}
