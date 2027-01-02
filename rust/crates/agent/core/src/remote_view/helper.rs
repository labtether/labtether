//! The helper in the session of the person who is signed in, see
//! [`labtether_agent_platform::screen`].

use std::sync::Arc;
use std::time::Duration;

use futures_util::SinkExt;
use labtether_agent_platform::own_status::Screen;
use labtether_agent_platform::screen::{
    Ask, DATA, HEAD_BYTES, MAX_LINE_BYTES, Obstacle, Order, State, helper, read_part_head,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use super::{CHUNK_BYTES, ToHub, Viewer};

/// The helper only looks at the state of the screen before it answers.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(unix)]
pub type Stream = tokio::net::UnixStream;
#[cfg(windows)]
pub type Stream = tokio::net::windows::named_pipe::NamedPipeClient;

/// What the helper says about the screen now. An error is why there is no answer.
pub async fn state() -> Result<State, Obstacle> {
    let (_, state) = ask(&Ask::State).await?;
    Ok(state)
}

pub async fn open(order: Order) -> Result<Stream, Obstacle> {
    let (stream, state) = ask(&Ask::Open(order)).await?;
    state.obstacle.map_or(Ok(stream), Err)
}

async fn ask(question: &Ask) -> Result<(Stream, State), Obstacle> {
    let mut line = serde_json::to_vec(question).unwrap_or_default();
    line.push(b'\n');
    let answer = async {
        let mut stream = connect().await?;
        let written = stream.write_all(&line).await;
        written.map_err(|_| Obstacle::NoHelper)?;
        let state = read_state(&mut stream).await.ok_or(Obstacle::NoHelper)?;
        Ok((stream, state))
    };
    let answer = timeout(ANSWER_TIMEOUT, answer).await;
    answer.unwrap_or(Err(Obstacle::NoHelper))
}

/// Only as far as the end of the line: what follows belongs to the viewer.
async fn read_state(stream: &mut Stream) -> Option<State> {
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

#[cfg(unix)]
async fn connect() -> Result<Stream, Obstacle> {
    let helper = helper()?;
    let stream = Stream::connect(&helper.socket).await;
    let stream = stream.map_err(|_| Obstacle::NoHelper)?;
    // The person could have put another door where the socket is expected.
    let is_theirs = stream.peer_cred().is_ok_and(|it| it.uid() == helper.uid);
    is_theirs.then_some(stream).ok_or(Obstacle::NoHelper)
}

/// tokio connects so that the helper cannot act in the name of the agent.
#[cfg(windows)]
async fn connect() -> Result<Stream, Obstacle> {
    use std::os::windows::io::AsHandle;

    use labtether_agent_platform::screen::is_helper_pipe;
    use tokio::net::windows::named_pipe::ClientOptions;

    const PIPE_BUSY: i32 = 231;
    const AGAIN: Duration = Duration::from_millis(50);

    let helper = helper()?;
    let stream = loop {
        match ClientOptions::new().open(&helper.pipe) {
            Ok(stream) => break stream,
            Err(error) if error.raw_os_error() == Some(PIPE_BUSY) => {
                tokio::time::sleep(AGAIN).await;
            }
            Err(_) => return Err(Obstacle::NoHelper),
        }
    };
    let is_theirs = is_helper_pipe(stream.as_handle());
    is_theirs.then_some(stream).ok_or(Obstacle::NoHelper)
}

/// Passes on each part until the helper says why the screen closes.
///
/// The first part only greets the viewer. The next one comes after the person at the device
/// allowed it, and from then on somebody sees the screen.
pub async fn pass_to_hub(
    mut from: impl AsyncRead + Unpin,
    to_hub: &mut ToHub,
    screen: &Arc<watch::Sender<Screen>>,
) -> Option<String> {
    let mut chunk = vec![0_u8; CHUNK_BYTES];
    let mut is_greeted = false;
    let mut viewer = None;
    loop {
        let mut head = [0_u8; HEAD_BYTES];
        from.read_exact(&mut head).await.ok()?;
        let (kind, mut left) = read_part_head(head)?;
        if kind != DATA {
            let mut reason = vec![0_u8; left.min(MAX_LINE_BYTES)];
            from.read_exact(&mut reason).await.ok()?;
            return String::from_utf8(reason).ok();
        }
        if is_greeted {
            viewer.get_or_insert_with(|| Viewer::of(screen));
        }
        is_greeted = true;
        while left > 0 {
            let most = left.min(CHUNK_BYTES);
            let count = from.read(&mut chunk[..most]).await.ok()?;
            if count == 0 {
                return None;
            }
            left -= count;
            let message = Message::binary(chunk[..count].to_vec());
            to_hub.send(message).await.ok()?;
        }
    }
}
