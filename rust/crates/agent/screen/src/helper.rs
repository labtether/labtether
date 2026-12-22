//! Runs for as long as the person is signed in and waits for the agent.

use std::process::ExitCode;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use labtether_agent_platform::screen::{Ask, MAX_LINE_BYTES, Obstacle, State};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use crate::clipboard::Board;
use crate::door::{Door, Stream};
use crate::lock::Lock;
use crate::notice::{self, Notices};
use crate::{session, source};

const ASK_TIME: Duration = Duration::from_secs(5);
/// After an error, so that it does not come again at once.
const PAUSE: Duration = Duration::from_secs(1);

/// What each open screen needs.
#[derive(Clone)]
pub struct Shared {
    pub notices: Notices,
    pub board: Arc<Board>,
}

/// Has to run on the main thread, where macOS wants its windows. It ends with the session of
/// the person.
pub fn run() -> ExitCode {
    // The question and the line that says who is watching need windows. Without them there is no
    // helper, and so the device does not offer its screen.
    let windows = match notice::prepare() {
        Ok(windows) => windows,
        Err(error) => {
            log::error!("cannot open windows in this session: {error}");
            return ExitCode::FAILURE;
        }
    };
    let shared = Shared {
        notices: windows.notices(),
        board: Arc::default(),
    };
    let work = thread::Builder::new()
        .name("labtether-screen".to_owned())
        .spawn(move || {
            let notices = shared.notices.clone();
            if let Err(error) = listen(shared) {
                log::error!("the screen helper stops: {error}");
            }
            notices.quit();
        });
    match work {
        Ok(_) => windows.run(),
        Err(_) => ExitCode::FAILURE,
    }
}

fn listen(shared: Shared) -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(serve(shared))
}

async fn serve(shared: Shared) -> std::io::Result<()> {
    let mut door = Door::open()?;
    log::info!("the screen helper is ready");
    loop {
        match door.next().await {
            Ok(stream) => {
                tokio::spawn(answer(stream, shared.clone()));
            }
            Err(error) => {
                log::warn!("the agent could not connect: {error}");
                tokio::time::sleep(PAUSE).await;
            }
        }
    }
}

async fn answer(mut stream: Stream, shared: Shared) {
    let Ok(Some(ask)) = timeout(ASK_TIME, read_ask(&mut stream)).await else {
        return;
    };
    // The agent offers the screen of a locked device, too: the person will come back.
    let obstacle = match (source::obstacle(), &ask) {
        (None, Ask::Open(_)) if Lock::new().await.is_locked().await => Some(Obstacle::Locked),
        (obstacle, _) => obstacle,
    };
    let asks = source::asks_by_itself();
    if !tell(&mut stream, State { obstacle, asks }).await {
        return;
    }
    if let (Ask::Open(order), None) = (ask, obstacle) {
        session::run(stream, order, shared).await;
    }
}

async fn read_ask(stream: &mut (impl AsyncRead + Unpin)) -> Option<Ask> {
    let mut line = Vec::new();
    loop {
        match stream.read_u8().await.ok()? {
            b'\n' => return serde_json::from_slice(&line).ok(),
            byte => line.push(byte),
        }
        if line.len() > MAX_LINE_BYTES {
            return None;
        }
    }
}

async fn tell(stream: &mut (impl AsyncWrite + Unpin), state: State) -> bool {
    let mut line = serde_json::to_vec(&state).unwrap_or_default();
    line.push(b'\n');
    matches!(timeout(ASK_TIME, stream.write_all(&line)).await, Ok(Ok(())))
}
