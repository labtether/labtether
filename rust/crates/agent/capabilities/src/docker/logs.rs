//! Live container log streaming (`docker.logs.start`, `docker.logs.stop` ->
//! `docker.logs.stream`).
//! Ported from Go's `internal/agentcore/docker/logs.go`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use labtether_agent_core::ReplySink;
use labtether_protocol::{
    DockerLogsStartData, DockerLogsStopData, DockerLogsStreamData, MSG_DOCKER_LOGS_STREAM, Message,
};
use tokio::sync::watch;

use super::log_decode::stream_incoming_logs;
use super::transport::EngineEndpoint;

const MAX_LOG_STREAMS: usize = 5;

struct ActiveStream {
    cancel: watch::Sender<bool>,
}

/// Manages up to [`MAX_LOG_STREAMS`] concurrent Docker container log streams.
#[derive(Clone)]
pub(crate) struct DockerLogManager {
    endpoint: EngineEndpoint,
    streams: Arc<Mutex<HashMap<String, Arc<ActiveStream>>>>,
}

impl DockerLogManager {
    pub fn new(endpoint: EngineEndpoint) -> Self {
        Self {
            endpoint,
            streams: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn handle_start(&self, msg: &Message, sink: &dyn ReplySink) {
        let req: DockerLogsStartData = match msg.decode() {
            Ok(req) => req,
            Err(err) => {
                log::warn!("docker-logs: invalid start request: {err}");
                return;
            }
        };
        if req.session_id.is_empty() || req.container_id.is_empty() {
            log::warn!("docker-logs: missing session_id or container_id");
            return;
        }
        if sink.is_closed() {
            return;
        }

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let active = Arc::new(ActiveStream { cancel: cancel_tx });
        {
            let mut map = self.streams.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= MAX_LOG_STREAMS {
                log::warn!("docker-logs: max streams ({MAX_LOG_STREAMS}) reached");
                return;
            }
            if map.contains_key(&req.session_id) {
                return;
            }
            map.insert(req.session_id.clone(), Arc::clone(&active));
        }

        let tail = if req.tail <= 0 { 100 } else { req.tail };
        let endpoint = self.endpoint.clone();
        let streams = Arc::clone(&self.streams);
        let sink = sink.to_arc();
        let session_id = req.session_id.clone();

        let _ = std::thread::Builder::new()
            .name(format!(
                "docker-logs-{}",
                &session_id[..session_id.len().min(12)]
            ))
            .spawn(move || {
                run_log_stream(endpoint, streams, active, cancel_rx, sink, req, tail);
            });
    }

    pub fn handle_stop(&self, msg: &Message) {
        let req: DockerLogsStopData = match msg.decode() {
            Ok(req) => req,
            Err(_) => return,
        };
        let removed = {
            let mut map = self.streams.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&req.session_id)
        };
        if let Some(stream) = removed {
            let _ = stream.cancel.send(true);
        }
    }

    pub fn close_all(&self) {
        let drained: Vec<Arc<ActiveStream>> = {
            let mut map = self.streams.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, s)| s).collect()
        };
        for stream in drained {
            let _ = stream.cancel.send(true);
        }
    }
}

fn run_log_stream(
    endpoint: EngineEndpoint,
    streams: Arc<Mutex<HashMap<String, Arc<ActiveStream>>>>,
    active: Arc<ActiveStream>,
    cancel_rx: watch::Receiver<bool>,
    sink: Arc<dyn ReplySink>,
    req: DockerLogsStartData,
    tail: i64,
) {
    let cleanup = || {
        let mut map = streams.lock().unwrap_or_else(|e| e.into_inner());
        if map
            .get(&req.session_id)
            .is_some_and(|cur| Arc::ptr_eq(cur, &active))
        {
            map.remove(&req.session_id);
        }
    };

    let is_current = || {
        !sink.is_closed()
            && !*cancel_rx.borrow()
            && streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&req.session_id)
                .is_some_and(|cur| Arc::ptr_eq(cur, &active))
    };

    let send_line = |stream_name: &str, content: String| -> Result<(), String> {
        if !is_current() {
            return Err("canceled".to_owned());
        }
        let payload = DockerLogsStreamData {
            session_id: req.session_id.clone(),
            stream: stream_name.to_owned(),
            data: content,
            timestamp: String::new(),
        };
        let msg = Message::with_data(MSG_DOCKER_LOGS_STREAM, &req.session_id, &payload)
            .map_err(|e| e.to_string())?;
        sink.send(&msg).map_err(|e| e.to_string())
    };

    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        cleanup();
        return;
    };

    let mut cancel_wait = cancel_rx.clone();
    let result: Result<(), String> = rt.block_on(async {
        let work = async {
            let tty = endpoint.container_log_tty(&req.container_id).await?;
            let (body, _conn) = endpoint
                .open_container_logs(&req.container_id, tail, req.follow, req.timestamps)
                .await?;
            stream_incoming_logs(body, tty, &|| !is_current(), |stream_name, line| {
                send_line(stream_name, line)
            })
            .await
        };
        tokio::select! {
            res = work => res,
            _ = cancel_wait.wait_for(|v| *v) => Ok(()),
        }
    });

    if let Err(err) = result
        && is_current()
    {
        log::warn!("docker-logs: session {} failed: {err}", req.session_id);
        let _ = send_line(
            "stderr",
            format!("[LabTether] Docker log stream failed: {err}"),
        );
    }

    cleanup();
}
