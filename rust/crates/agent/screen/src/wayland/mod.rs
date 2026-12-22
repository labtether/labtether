//! A session of a Wayland desktop. No program sees the screen or types there by itself: the
//! desktop portal asks the person at the device, each time, and shows that the screen is shared.

mod capture;

use std::ops::Deref;
use std::path::Path;
use std::pin::pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ashpd::desktop::remote_desktop::{
    Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions,
};
use ashpd::desktop::screencast::{
    CursorMode, Screencast, SelectSourcesOptions, SourceType, Stream,
};
use ashpd::desktop::{PersistMode, ResponseError, Session, SessionPortal};
use futures_util::{Stream as Signals, StreamExt};
use labtether_agent_platform::screen::Obstacle;
use labtether_agent_security::screen_stream;
use labtether_rfb::{KeyPress, Rect};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::timeout;

use crate::source::{Hands, Source, Stop};
use capture::Capture;

/// As long as the question that LabTether asks elsewhere.
const ANSWER_TIME: Duration = Duration::from_secs(45);
const ONLY_WATCH: &str =
    "This desktop lets others watch its screen, not control it. Open it as View only.";
const ENDED: &str = "The person at the device ended it.";
const GONE: &str = "The desktop of this device stopped sharing its screen.";
const PLUGINS: [&str; 4] = [
    "/usr/lib/x86_64-linux-gnu/gstreamer-1.0",
    "/usr/lib/aarch64-linux-gnu/gstreamer-1.0",
    "/usr/lib64/gstreamer-1.0",
    "/usr/lib/gstreamer-1.0",
];
const PIPEWIRE_PLUGIN: &str = "libgstpipewire.so";
const LEFT: i32 = 0x110;
const RIGHT: i32 = 0x111;
const MIDDLE: i32 = 0x112;

/// The pictures come over PipeWire, which GStreamer reads.
pub fn obstacle() -> Option<Obstacle> {
    let mut plugins = PLUGINS
        .iter()
        .map(|folder| Path::new(folder).join(PIPEWIRE_PLUGIN));
    let has_tools = Path::new(screen_stream::PROGRAM).exists() && plugins.any(|it| it.exists());
    (!has_tools).then_some(Obstacle::NoTools)
}

pub async fn open(control: bool) -> Result<Source, Stop> {
    let opened = async {
        if !control {
            return open_to_watch().await.map_err(stop);
        }
        let screens = Screencast::new().await.map_err(stop)?;
        // The portal is there and has no part to control: which error says so differs.
        let Ok(portal) = RemoteDesktop::new().await else {
            return Err(Stop(ONLY_WATCH.to_owned()));
        };
        open_to_control(portal, screens).await.map_err(stop)
    };
    let opened = timeout(ANSWER_TIME, opened).await;
    opened.map_err(|_| Stop("Nobody at the device allowed it in time.".to_owned()))?
}

fn stop(error: ashpd::Error) -> Stop {
    match error {
        ashpd::Error::Response(ResponseError::Cancelled) => {
            Stop("The person at the device refused.".to_owned())
        }
        error => Stop::lost(error),
    }
}

fn sources(cursor: CursorMode) -> SelectSourcesOptions {
    SelectSourcesOptions::default()
        .set_cursor_mode(cursor)
        .set_sources(SourceType::MONITOR)
        .set_multiple(true)
        .set_persist_mode(PersistMode::DoNot)
}

async fn open_to_watch() -> Result<Source, ashpd::Error> {
    let portal = Screencast::new().await?;
    let session = Open::new(portal.create_session(Default::default()).await?);
    // The pointer is in the picture.
    let sources = sources(CursorMode::EMBEDDED);
    portal.select_sources(&session, sources).await?.response()?;
    let started = portal.start(&session, None, Default::default()).await?;
    let started = started.response()?;
    let places = places(started.streams());
    let pictures = portal
        .open_pipe_wire_remote(&session, Default::default())
        .await?;
    let end = Arc::new(OnceLock::new());
    let (open, mut done) = mpsc::unbounded_channel();
    let screen = Capture::start(pictures, places, Arc::clone(&end), open)?;
    tokio::spawn(async move {
        let closed = until_closed(session.receive_closed(), portal.receive_owner_changed());
        tokio::select! {
            why = closed => {
                let _ = end.set(why);
            }
            _ = done.recv() => {}
        }
        drop(session);
    });
    screen.first_picture().await?;
    Ok(Source {
        screen: Box::new(screen),
        hands: None,
    })
}

async fn open_to_control(
    portal: RemoteDesktop,
    screens: Screencast,
) -> Result<Source, ashpd::Error> {
    let session = Open::new(portal.create_session(Default::default()).await?);
    let devices = SelectDevicesOptions::default()
        .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
        .set_persist_mode(PersistMode::DoNot);
    portal.select_devices(&session, devices).await?.response()?;
    // The person who moves the pointer has one of their own.
    let sources = sources(CursorMode::HIDDEN);
    screens
        .select_sources(&session, sources)
        .await?
        .response()?;
    let started = portal.start(&session, None, Default::default()).await?;
    let started = started.response()?;
    let places = places(started.streams());
    let pictures = screens
        .open_pipe_wire_remote(&session, Default::default())
        .await?;
    let end = Arc::new(OnceLock::new());
    let (moves, next) = mpsc::unbounded_channel();
    let monitors = places.clone();
    let screen = Capture::start(pictures, places, Arc::clone(&end), moves.clone())?;
    tokio::spawn(async move {
        let closed = until_closed(session.receive_closed(), portal.receive_owner_changed());
        tokio::select! {
            why = closed => {
                let _ = end.set(why);
            }
            () = act(&portal, &session, next, &monitors) => {}
        }
        drop(session);
    });
    screen.first_picture().await?;
    let hands = Remote { moves, buttons: 0 };
    Ok(Source {
        screen: Box::new(screen),
        hands: Some(Box::new(hands)),
    })
}

/// A session of the desktop. It ends with this, also while the desktop still asks the person:
/// their answer would share the screen with nobody.
struct Open<T: SessionPortal + Send + Sync + 'static>(Option<Session<T>>);

impl<T: SessionPortal + Send + Sync + 'static> Open<T> {
    fn new(session: Session<T>) -> Self {
        Self(Some(session))
    }
}

impl<T: SessionPortal + Send + Sync + 'static> Deref for Open<T> {
    type Target = Session<T>;

    fn deref(&self) -> &Session<T> {
        self.0.as_ref().expect("it is there until the end")
    }
}

impl<T: SessionPortal + Send + Sync + 'static> Drop for Open<T> {
    fn drop(&mut self) {
        // Without a runtime the helper ends, and the desktop notices that.
        if let (Some(session), Ok(runtime)) = (self.0.take(), Handle::try_current()) {
            runtime.spawn(async move {
                let _ = session.close().await;
            });
        }
    }
}

/// Waits until the person at the device ends it with the means of the desktop, or the desktop or
/// its portal is gone, and says which. PipeWire may go on with the picture without the portal, but
/// nobody could end it then.
async fn until_closed<C: Signals, G: Signals>(
    closed: impl Future<Output = Result<C, ashpd::Error>>,
    gone: impl Future<Output = Result<G, ashpd::zbus::Error>>,
) -> &'static str {
    if let (Ok(closed), Ok(gone)) = (closed.await, gone.await) {
        let (mut closed, mut gone) = (pin!(closed), pin!(gone));
        tokio::select! {
            _ = closed.next() => return ENDED,
            _ = gone.next() => {}
        }
    }
    GONE
}

/// One monitor: its number in PipeWire and where it lies on the picture.
#[derive(Clone, Copy)]
pub struct Monitor {
    pub node: u32,
    pub place: Rect,
}

fn places(streams: &[Stream]) -> Vec<Monitor> {
    let positions = streams
        .iter()
        .map(|stream| stream.position().unwrap_or((0, 0)));
    let (left, top) = positions.fold((i32::MAX, i32::MAX), |(left, top), (x, y)| {
        (left.min(x), top.min(y))
    });
    let monitors = streams.iter().map(|stream| {
        let (x, y) = stream.position().unwrap_or((0, 0));
        let (width, height) = stream.size().unwrap_or((0, 0));
        let place = Rect {
            x: x.saturating_sub(left).max(0) as u32,
            y: y.saturating_sub(top).max(0) as u32,
            width: width.max(0) as u32,
            height: height.max(0) as u32,
        };
        Monitor {
            node: stream.pipe_wire_node_id(),
            place,
        }
    });
    let mut monitors: Vec<Monitor> = monitors.filter(|it| !it.place.is_empty()).collect();
    monitors.sort_by_key(|monitor| (monitor.place.x, monitor.place.y));
    monitors
}

/// What the person who controls the device does.
pub enum Act {
    Key(KeyPress),
    Point { x: u32, y: u32 },
    Button { button: i32, down: bool },
    Wheel { axis: Axis, steps: i32 },
}

struct Remote {
    moves: UnboundedSender<Act>,
    buttons: u8,
}

impl Hands for Remote {
    fn press(&mut self, key: KeyPress) {
        let _ = self.moves.send(Act::Key(key));
    }

    fn point(&mut self, buttons: u8, x: u32, y: u32) {
        let _ = self.moves.send(Act::Point { x, y });
        let changed = buttons ^ self.buttons;
        self.buttons = buttons;
        for (index, button) in [LEFT, MIDDLE, RIGHT].into_iter().enumerate() {
            if changed >> index & 1 == 1 {
                let down = buttons >> index & 1 == 1;
                let _ = self.moves.send(Act::Button { button, down });
            }
        }
        let wheel = [
            (3, Axis::Vertical, -1),
            (4, Axis::Vertical, 1),
            (5, Axis::Horizontal, -1),
            (6, Axis::Horizontal, 1),
        ];
        for (index, axis, steps) in wheel {
            if (changed & buttons) >> index & 1 == 1 {
                let _ = self.moves.send(Act::Wheel { axis, steps });
            }
        }
    }
}

/// Passes on what the person does, until they and the picture are gone. The desktop releases
/// what is still down when the session closes.
async fn act(
    portal: &RemoteDesktop,
    session: &Session<RemoteDesktop>,
    mut next: UnboundedReceiver<Act>,
    monitors: &[Monitor],
) {
    let state = |down: bool| {
        if down {
            KeyState::Pressed
        } else {
            KeyState::Released
        }
    };
    while let Some(act) = next.recv().await {
        let done = match act {
            Act::Key(KeyPress { keysym, down }) => {
                let keysym = keysym as i32;
                portal
                    .notify_keyboard_keysym(session, keysym, state(down), Default::default())
                    .await
            }
            Act::Point { x, y } => {
                let is_under = |monitor: &&Monitor| {
                    let place = monitor.place;
                    (place.x..place.right()).contains(&x) && (place.y..place.bottom()).contains(&y)
                };
                let Some(Monitor { node, place }) = monitors.iter().find(is_under) else {
                    continue;
                };
                let (x, y) = (f64::from(x - place.x), f64::from(y - place.y));
                portal
                    .notify_pointer_motion_absolute(session, *node, x, y, Default::default())
                    .await
            }
            Act::Button { button, down } => {
                portal
                    .notify_pointer_button(session, button, state(down), Default::default())
                    .await
            }
            Act::Wheel { axis, steps } => {
                portal
                    .notify_pointer_axis_discrete(session, axis, steps, Default::default())
                    .await
            }
        };
        if let Err(error) = done {
            log::warn!("the desktop did not take a key or a click: {error}");
        }
    }
}
