//! Read-only Docker Engine API helpers, event streaming, blocking collector
//! wrapper, and endpoint reachability probes.

use std::cell::RefCell;
use std::future::Future;
use std::time::Duration;

use http::Method;
use http_body_util::BodyExt;
use hyper::body::Incoming;
use labtether_agent_core::{OnStop, Stop};
use labtether_agent_security::outbound::Outbound;
use tokio::sync::watch;

use super::raw::{self, Event};
use super::transport::{Connection, EngineEndpoint};

/// Go's `http.Client.Timeout` for the collector.
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Go's `net.DialTimeout` for Docker connections.
pub(crate) const DIAL_TIMEOUT: Duration = Duration::from_secs(5);
/// Go's `io.LimitReader` on a reply.
pub(crate) const BODY_LIMIT: usize = 10 * 1024 * 1024;

/// Why an Engine API call failed.
#[derive(Debug)]
pub(crate) enum EngineError {
    Io(std::io::Error),
    Http(hyper::Error),
    Timeout,
    Status {
        path: String,
        code: u16,
        body: String,
    },
    Json(serde_json::Error),
    Stopped,
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Http(error) => write!(f, "{error}"),
            Self::Timeout => f.write_str("timed out"),
            Self::Status { path, code, body } => {
                write!(f, "docker API {path} returned {code}: {body}")
            }
            Self::Json(error) => write!(f, "{error}"),
            Self::Stopped => f.write_str("the agent is stopping"),
        }
    }
}

#[derive(Debug)]
pub(crate) enum ComposeLookupError {
    NoContainers,
    Other(String),
}

impl std::fmt::Display for ComposeLookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoContainers => {
                f.write_str("Compose selection inventory is missing or incomplete")
            }
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

/// Read-only Engine API interface used by collector and fixture tests.
pub(crate) trait EngineApi {
    fn get(&self, path: &str) -> Result<Vec<u8>, EngineError>;
}

pub(crate) fn version(api: &dyn EngineApi) -> Result<raw::Version, EngineError> {
    raw::parse(&api.get("/version")?).map_err(EngineError::Json)
}

pub(crate) fn containers(api: &dyn EngineApi) -> Result<Vec<raw::Container>, EngineError> {
    raw::parse_list(&api.get("/containers/json?all=1")?).map_err(EngineError::Json)
}

pub(crate) fn images(api: &dyn EngineApi) -> Result<Vec<raw::Image>, EngineError> {
    raw::parse_list(&api.get("/images/json")?).map_err(EngineError::Json)
}

pub(crate) fn networks(api: &dyn EngineApi) -> Result<Vec<raw::Network>, EngineError> {
    raw::parse_list(&api.get("/networks")?).map_err(EngineError::Json)
}

pub(crate) fn volumes(api: &dyn EngineApi) -> Result<Vec<raw::Volume>, EngineError> {
    raw::parse::<Option<raw::Volumes>>(&api.get("/volumes")?)
        .map(|found| found.unwrap_or_default().volumes)
        .map_err(EngineError::Json)
}

pub(crate) fn stats(api: &dyn EngineApi, id: &str) -> Result<raw::Stats, EngineError> {
    let path = format!("/containers/{}/stats?stream=false", path_segment(id.trim()));
    raw::parse(&api.get(&path)?).map_err(EngineError::Json)
}

/// Go's `url.PathEscape`.
pub(crate) fn path_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~$&+=:@".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Go's `url.QueryEscape`.
pub(crate) fn query_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else if byte == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

impl EngineEndpoint {
    /// Go's `streamEvents`: `GET /events` decoded as a JSON value stream.
    pub async fn events(&self) -> Result<EventStream, EngineError> {
        let (response, connection) = self
            .open_request(Method::GET, "/events", None, None)
            .await?;
        Ok(EventStream {
            body: response.into_body(),
            buffer: Vec::new(),
            _connection: connection,
        })
    }
}

/// The engine's event stream.
pub(crate) struct EventStream {
    body: Incoming,
    buffer: Vec<u8>,
    _connection: Connection,
}

impl EventStream {
    pub async fn next(&mut self) -> Result<Option<Event>, EngineError> {
        loop {
            let mut values =
                serde_json::Deserializer::from_slice(&self.buffer).into_iter::<Event>();
            match values.next() {
                Some(Ok(event)) => {
                    let used = values.byte_offset();
                    self.buffer.drain(..used);
                    return Ok(Some(event));
                }
                Some(Err(error)) if !error.is_eof() => return Err(EngineError::Json(error)),
                Some(Err(_)) if self.buffer.len() > BODY_LIMIT => {
                    return Err(EngineError::Io(std::io::Error::other("event over 10 MiB")));
                }
                Some(Err(_)) => {}
                None => self.buffer.clear(),
            }
            match self.body.frame().await {
                None => return Ok(None),
                Some(frame) => {
                    if let Ok(chunk) = frame.map_err(EngineError::Http)?.into_data() {
                        self.buffer.extend_from_slice(&chunk);
                    }
                }
            }
        }
    }
}

/// An engine for one collector thread: requests run on the thread's own
/// runtime and end with [`EngineError::Stopped`] when the agent stops.
pub(crate) struct Blocking {
    pub socket: EngineEndpoint,
    runtime: tokio::runtime::Runtime,
    stopped: watch::Receiver<bool>,
    _hook: OnStop,
}

impl Blocking {
    pub fn new(socket: EngineEndpoint, stop: &Stop) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (stopping, stopped) = watch::channel(false);
        let hook = stop.on_stop(move || {
            let _ = stopping.send(true);
        });
        Ok(Self {
            socket,
            runtime,
            stopped,
            _hook: hook,
        })
    }

    pub fn run<T>(
        &self,
        work: impl Future<Output = Result<T, EngineError>>,
    ) -> Result<T, EngineError> {
        let mut stopped = self.stopped.clone();
        self.runtime.block_on(async move {
            tokio::select! {
                result = work => result,
                _ = stopped.wait_for(|stopped| *stopped) => Err(EngineError::Stopped),
            }
        })
    }
}

impl EngineApi for Blocking {
    fn get(&self, path: &str) -> Result<Vec<u8>, EngineError> {
        self.run(self.socket.get(path))
    }
}

std::thread_local! {
    static BLOCKING_RUNTIME: RefCell<Option<tokio::runtime::Runtime>> = const { RefCell::new(None) };
}

/// Runs `future` synchronously without creating a fresh Tokio runtime per call:
/// reuses the ambient runtime when called from a blocking pool thread
/// (`spawn_blocking`), or a thread-local current-thread runtime on plain OS
/// threads.
fn run_blocking<T>(future: impl Future<Output = T>) -> std::io::Result<T> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return Ok(handle.block_on(future));
    }
    BLOCKING_RUNTIME.with(|cell| {
        let mut slot = cell.borrow_mut();
        let runtime = match slot.as_mut() {
            Some(runtime) => runtime,
            None => {
                let built = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                slot.insert(built)
            }
        };
        Ok(runtime.block_on(future))
    })
}

/// Runs a single-shot async future using the shared blocking runtime helper.
pub(crate) fn block_on_once<T>(future: impl Future<Output = T>) -> Result<T, String> {
    run_blocking(future).map_err(|e| format!("failed to create runtime: {e}"))
}

/// How many containers run now, or `None` when Docker gives no answer within `limit`.
pub(crate) fn running_containers(endpoint: &EngineEndpoint, limit: Duration) -> Option<u32> {
    let list = async { tokio::time::timeout(limit, endpoint.get("/containers/json")).await };
    let bytes = block_on_once(list).ok()?.ok()?.ok()?;
    let running = raw::parse_list::<raw::Container>(&bytes).ok()?;
    u32::try_from(running.len()).ok()
}

/// Go's `PingDockerEndpoint`: `GET /_ping` within `limit`.
pub(crate) fn ping(endpoint: &EngineEndpoint, limit: Duration) -> bool {
    check_endpoint_with(endpoint, limit).is_ok()
}

/// Probes `endpoint` with `GET /_ping` within `limit`.
pub(crate) fn check_endpoint_with(
    endpoint: &EngineEndpoint,
    limit: Duration,
) -> Result<(), EngineError> {
    run_blocking(async {
        match tokio::time::timeout(limit, endpoint.get("/_ping")).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(EngineError::Timeout),
        }
    })
    .map_err(EngineError::Io)?
}

/// Parses and probes a raw Docker endpoint string using `outbound` policy.
pub(crate) fn check_endpoint(
    raw: &str,
    outbound: &Outbound,
    limit: Duration,
) -> Result<(), EngineError> {
    let endpoint = EngineEndpoint::parse(raw, outbound)
        .map_err(|msg| EngineError::Io(std::io::Error::other(msg)))?;
    if !endpoint.exists_if_unix() {
        return Err(EngineError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "docker socket does not exist",
        )));
    }
    check_endpoint_with(&endpoint, limit)
}
