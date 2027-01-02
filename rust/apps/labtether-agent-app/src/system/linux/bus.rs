//! The connection to the session bus: one app for each person, and the icon.

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::future::{Either, select};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::names::{BusName, WellKnownName};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, Proxy};

use super::super::{Look, TrayEvent};
use super::item::{self, Item, Shown};
use super::menu::{self, Menu};
use crate::IN_BACKGROUND;

const APP: &str = "com.labtether.agent.app";
const APP_PATH: &str = "/com/labtether/agent/app";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
/// How long the start of the app waits for the desktop.
const PATIENCE: Duration = Duration::from_millis(900);
const CALL_TIME: Duration = Duration::from_millis(600);
const NO_BUS: &str = "the session has no D-Bus";

/// What the app asks of the thread with the connection.
enum Ask {
    Icon(UnboundedSender<TrayEvent>, Sender<Result<(), String>>),
    Changed { icon: bool },
}

static BUS: OnceLock<UnboundedSender<Ask>> = OnceLock::new();

fn is_background() -> bool {
    std::env::args().any(|arg| arg == IN_BACKGROUND)
}

/// A session without a bus cannot say whether the app runs already, so it starts.
pub fn only_one() -> bool {
    let (asks, inbox) = unbounded_channel();
    let (answer, first) = channel();
    let thread = std::thread::Builder::new().name("desktop-bus".to_owned());
    let started = thread.spawn(move || zbus::block_on(serve(inbox, answer)));
    if let Err(error) = started {
        eprintln!("cannot reach the desktop: {error}");
        return true;
    }
    let _ = BUS.set(asks);
    first.recv_timeout(PATIENCE).unwrap_or(true)
}

/// The same name for the second start of the app, which only says that it was there.
struct Running {
    events: Arc<Mutex<Option<UnboundedSender<TrayEvent>>>>,
}

#[zbus::interface(name = "com.labtether.agent.app", introspection_docs = false)]
impl Running {
    fn show(&self) {
        let events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(events) = &*events {
            let _ = events.send(TrayEvent::Panel(None));
        }
    }
}

async fn serve(inbox: UnboundedReceiver<Ask>, first: Sender<bool>) {
    let events = Arc::new(Mutex::new(None));
    let running = Running {
        events: events.clone(),
    };
    let connection = match connect(running).await {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("{NO_BUS}: {error}");
            return;
        }
    };
    match take_name(&connection).await {
        Ok(true) => {}
        Ok(false) => {
            if !is_background() {
                let shown = connection
                    .call_method(Some(APP), APP_PATH, Some(APP), "Show", &())
                    .await;
                if let Err(error) = shown {
                    eprintln!("cannot open the app that runs already: {error}");
                }
            }
            let _ = first.send(false);
            return;
        }
        Err(error) => eprintln!("cannot tell whether the app runs already: {error}"),
    }
    let _ = first.send(true);
    if let Err(error) = follow(&connection, inbox, &events).await {
        eprintln!("the icon is gone: {error}");
    }
}

async fn connect(running: Running) -> zbus::Result<Connection> {
    zbus::connection::Builder::session()
        .method_timeout(CALL_TIME)
        .serve_at(APP_PATH, running)
        .build()
        .await
}

async fn take_name(connection: &Connection) -> zbus::Result<bool> {
    let bus = DBusProxy::new(connection).await?;
    let name = WellKnownName::try_from(APP)?;
    let reply = bus
        .request_name(name, RequestNameFlags::DO_NOT_QUEUE)
        .await?;
    Ok(reply != RequestNameReply::Exists)
}

/// Lives as long as the app: puts the icon there when asked, tells the bar when it changes, and
/// puts it there again when the bar starts again.
async fn follow(
    connection: &Connection,
    mut inbox: UnboundedReceiver<Ask>,
    events: &Mutex<Option<UnboundedSender<TrayEvent>>>,
) -> zbus::Result<()> {
    let bus = DBusProxy::new(connection).await?;
    let mut bars = bus
        .receive_name_owner_changed_with_args(&[(0, WATCHER)])
        .await?;
    let emitter = SignalEmitter::new(connection, item::PATH)?;
    let mut has_icon = false;
    loop {
        let next = {
            let ask = std::pin::pin!(inbox.recv());
            match select(ask, bars.next()).await {
                Either::Left((ask, _)) => Either::Left(ask),
                Either::Right((bar, _)) => Either::Right(bar),
            }
        };
        match next {
            Either::Left(Some(Ask::Icon(sender, answer))) => {
                *events.lock().unwrap_or_else(PoisonError::into_inner) = Some(sender.clone());
                let put = put_icon(connection, &bus, sender).await;
                has_icon = put.is_ok();
                let _ = answer.send(put);
            }
            Either::Left(Some(Ask::Changed { icon })) => {
                if icon {
                    Item::new_icon(&emitter).await?;
                }
                Item::new_tool_tip(&emitter).await?;
            }
            Either::Right(Some(change)) => {
                let is_there = change.args()?.new_owner().is_some();
                if has_icon
                    && is_there
                    && let Err(error) = register(connection).await
                {
                    eprintln!("the bar did not take the icon: {error}");
                }
            }
            Either::Left(None) | Either::Right(None) => return Ok(()),
        }
    }
}

static SHOWN: OnceLock<Arc<Mutex<Shown>>> = OnceLock::new();

fn shown() -> &'static Arc<Mutex<Shown>> {
    SHOWN.get_or_init(|| {
        Arc::new(Mutex::new(Shown {
            look: Look::Waiting,
            words: "LabTether".to_owned(),
        }))
    })
}

async fn put_icon(
    connection: &Connection,
    bus: &DBusProxy<'_>,
    events: UnboundedSender<TrayEvent>,
) -> Result<(), String> {
    let has_bar = has_bar(connection, bus).await;
    // The app that starts with the session is often there before the bar, so it waits for it.
    if !has_bar && !is_background() {
        return Err("the desktop has no place for icons".to_owned());
    }
    let item = Item {
        shown: shown().clone(),
        events: events.clone(),
    };
    let server = connection.object_server();
    let served = async {
        server.at(item::PATH, item).await?;
        server.at(menu::PATH, Menu { events }).await?;
        if has_bar {
            register(connection).await?;
        }
        zbus::Result::Ok(())
    };
    served.await.map_err(|error| error.to_string())
}

/// Some desktops run the watcher and have nothing that shows the icons.
async fn has_bar(connection: &Connection, bus: &DBusProxy<'_>) -> bool {
    let Ok(name) = BusName::try_from(WATCHER) else {
        return false;
    };
    if !bus.name_has_owner(name).await.unwrap_or(false) {
        return false;
    }
    let asked = async {
        let watcher = Proxy::new(connection, WATCHER, WATCHER_PATH, WATCHER).await?;
        watcher
            .get_property::<bool>("IsStatusNotifierHostRegistered")
            .await
    };
    asked.await.unwrap_or(true)
}

async fn register(connection: &Connection) -> zbus::Result<()> {
    let Some(name) = connection.unique_name() else {
        return Ok(());
    };
    connection
        .call_method(
            Some(WATCHER),
            WATCHER_PATH,
            Some(WATCHER),
            "RegisterStatusNotifierItem",
            &name.as_str(),
        )
        .await?;
    Ok(())
}

pub struct Tray {
    asks: UnboundedSender<Ask>,
}

impl Tray {
    /// Answers within a second. Started with the session, the app is patient: the icon comes as
    /// soon as there is a bar for it.
    pub fn new(events: UnboundedSender<TrayEvent>) -> Result<Self, String> {
        let asks = BUS.get().ok_or(NO_BUS)?.clone();
        let (answer, answered) = channel();
        asks.send(Ask::Icon(events, answer))
            .map_err(|_| NO_BUS.to_owned())?;
        answered
            .recv_timeout(PATIENCE)
            .map_err(|_| "the desktop did not answer".to_owned())??;
        Ok(Self { asks })
    }

    pub fn show(&self, look: Look, words: &str) {
        let icon = {
            let mut shown = shown().lock().unwrap_or_else(PoisonError::into_inner);
            let is_new = shown.look != look;
            *shown = Shown {
                look,
                words: words.to_owned(),
            };
            is_new
        };
        let _ = self.asks.send(Ask::Changed { icon });
    }
}
