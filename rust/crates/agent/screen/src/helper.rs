//! Runs for as long as the person is signed in and waits for the agent.

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use labtether_agent_platform::screen::{Ask, MAX_LINE_BYTES, Obstacle, State};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::task::JoinSet;
use tokio::time::{interval, sleep, timeout};

use crate::clipboard::Board;
use crate::door::{Door, Stream};
use crate::lock::Lock;
use crate::notice::{self, Notices};
use crate::program::Program;
use crate::{session, source};

const ASK_TIME: Duration = Duration::from_secs(5);
/// After an error, so that it does not come again at once.
const PAUSE: Duration = Duration::from_secs(1);
/// How soon the helper notices an update of the agent.
const PROGRAM_CHECK: Duration = Duration::from_secs(5);

/// What each open screen needs.
#[derive(Clone)]
pub struct Shared {
    pub notices: Notices,
    pub board: Arc<Board>,
}

/// Has to run on the main thread, where macOS wants its windows. It ends with the session of
/// the person.
pub fn run() -> ExitCode {
    let program = Program::running().inspect_err(|error| {
        log::warn!("the screen helper will not notice an update: {error}");
    });
    let program = program.ok().map(Arc::new);
    if source::misses_library() {
        // It says so to everybody who wants to see the screen.
        log::error!("{}", Obstacle::NoLibrary.say());
        return match (listen(None, program.as_deref()), program) {
            (Ok(()), Some(program)) => program.start_again(),
            (Ok(()), None) => ExitCode::SUCCESS,
            (Err(error), _) => {
                log::error!("the screen helper stops: {error}");
                ExitCode::FAILURE
            }
        };
    }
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
    let is_replaced = Arc::new(AtomicBool::new(false));
    let (own, replaced) = (program.clone(), Arc::clone(&is_replaced));
    let work = thread::Builder::new()
        .name("labtether-screen".to_owned())
        .spawn(move || {
            let notices = shared.notices.clone();
            match listen(Some(shared), own.as_deref()) {
                Ok(()) => replaced.store(true, Ordering::Release),
                Err(error) => log::error!("the screen helper stops: {error}"),
            }
            notices.quit();
        });
    if work.is_err() {
        return ExitCode::FAILURE;
    }
    let ended = windows.run();
    match program {
        Some(program) if is_replaced.load(Ordering::Acquire) => program.start_again(),
        _ => ended,
    }
}

/// Until the program was replaced, or something fails. Without `shared` no screen opens.
fn listen(shared: Option<Shared>, program: Option<&Program>) -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(serve(shared, program))
}

async fn serve(shared: Option<Shared>, program: Option<&Program>) -> std::io::Result<()> {
    let mut door = Door::open()?;
    log::info!("the screen helper is ready");
    let mut open = JoinSet::new();
    let mut check = interval(PROGRAM_CHECK);
    loop {
        tokio::select! {
            next = door.next() => match next {
                Ok(stream) => {
                    open.spawn(answer(stream, shared.clone()));
                }
                Err(error) => {
                    log::warn!("the agent could not connect: {error}");
                    sleep(PAUSE).await;
                }
            },
            _ = check.tick() => {
                while open.try_join_next().is_some() {}
                // An open screen goes on, and the next one comes from the new program.
                if open.is_empty() && program.is_some_and(Program::is_replaced) {
                    log::info!("the agent was updated, so the screen helper starts again");
                    return Ok(());
                }
            }
        }
    }
}

async fn answer(mut stream: Stream, shared: Option<Shared>) {
    let Ok(Some(ask)) = timeout(ASK_TIME, read_ask(&mut stream)).await else {
        return;
    };
    // The agent offers the screen of a locked device, too: the person will come back.
    let obstacle = match (source::obstacle(), &ask) {
        (None, Ask::Open(_)) if Lock::new().await.is_locked().await => Some(Obstacle::Locked),
        (obstacle, _) => obstacle,
    };
    let asks = source::asks_by_itself();
    let state = State {
        obstacle,
        asks,
        control: source::may_control(),
    };
    if !tell(&mut stream, state).await {
        return;
    }
    if let (Ask::Open(order), None, Some(shared)) = (ask, obstacle, shared) {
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
