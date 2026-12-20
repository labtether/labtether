//! Docker container log stream decoder (both TTY text and multiplexed 8-byte
//! binary frame format) and bounded one-shot log collector.
//! Ported from Go's `internal/agentcore/docker/{log_decode.go,log_action.go}`.

use std::time::Duration;

use http_body_util::BodyExt;
use hyper::body::Incoming;

use super::transport::EngineEndpoint;

pub(crate) const MAX_DOCKER_LOG_LINE_BYTES: usize = 64 * 1024;
pub(crate) const MAX_DOCKER_ACTION_LOG_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
struct LineBuffer {
    data: Vec<u8>,
    sequence: u64,
}

/// Decodes Docker container logs from an async hyper [`Incoming`] body (either
/// TTY line-delimited text or Docker's 8-byte multiplexed binary framing).
pub(crate) async fn stream_incoming_logs<F>(
    mut body: Incoming,
    tty: bool,
    is_cancelled: &dyn Fn() -> bool,
    mut emit: F,
) -> Result<(), String>
where
    F: FnMut(&str, String) -> Result<(), String>,
{
    let mut decoder = LogDecoder::new(tty);
    while let Some(frame) = body.frame().await {
        if is_cancelled() {
            return Err("canceled".to_owned());
        }
        let frame = frame.map_err(|e| format!("read Docker logs: {e}"))?;
        if let Ok(chunk) = frame.into_data()
            && !chunk.is_empty()
        {
            decoder.push(&chunk, &mut emit)?;
        }
    }
    if is_cancelled() {
        return Err("canceled".to_owned());
    }
    decoder.finish(&mut emit)
}

/// Incremental Docker log decoder supporting both TTY and multiplexed modes.
pub(crate) struct LogDecoder {
    tty: bool,
    raw_buf: Vec<u8>,
    // Multiplexed state:
    state: MuxState,
    stdout: LineBuffer,
    stderr: LineBuffer,
    sequence: u64,
}

enum MuxState {
    Header { buf: [u8; 8], filled: usize },
    Payload { stream: u8, remaining: usize },
    DaemonError { remaining: usize, captured: Vec<u8> },
}

impl LogDecoder {
    pub fn new(tty: bool) -> Self {
        Self {
            tty,
            raw_buf: Vec::new(),
            state: MuxState::Header {
                buf: [0; 8],
                filled: 0,
            },
            stdout: LineBuffer::default(),
            stderr: LineBuffer::default(),
            sequence: 0,
        }
    }

    pub fn push<F>(&mut self, mut chunk: &[u8], emit: &mut F) -> Result<(), String>
    where
        F: FnMut(&str, String) -> Result<(), String>,
    {
        if self.tty {
            return self.push_tty(chunk, emit);
        }
        while !chunk.is_empty() {
            match &mut self.state {
                MuxState::Header { buf, filled } => {
                    let take = (8 - *filled).min(chunk.len());
                    buf[*filled..*filled + take].copy_from_slice(&chunk[..take]);
                    *filled += take;
                    chunk = &chunk[take..];
                    if *filled == 8 {
                        let stream = buf[0];
                        if stream > 3 || buf[1] != 0 || buf[2] != 0 || buf[3] != 0 {
                            return Err("invalid Docker log frame header".to_owned());
                        }
                        let size = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
                        if stream == 3 {
                            self.state = MuxState::DaemonError {
                                remaining: size,
                                captured: Vec::new(),
                            };
                        } else {
                            let target = if stream == 2 { 2 } else { 1 };
                            if size == 0 {
                                self.state = MuxState::Header {
                                    buf: [0; 8],
                                    filled: 0,
                                };
                            } else {
                                self.state = MuxState::Payload {
                                    stream: target,
                                    remaining: size,
                                };
                            }
                        }
                    }
                }
                MuxState::DaemonError {
                    remaining,
                    captured,
                } => {
                    let take = (*remaining).min(chunk.len());
                    if captured.len() < 4096 {
                        let keep = (4096 - captured.len()).min(take);
                        captured.extend_from_slice(&chunk[..keep]);
                    }
                    *remaining -= take;
                    chunk = &chunk[take..];
                    if *remaining == 0 || captured.len() >= 4096 {
                        let text = String::from_utf8_lossy(captured).into_owned();
                        return Err(format!("Docker daemon: {text}"));
                    }
                }
                MuxState::Payload { stream, remaining } => {
                    let target = *stream;
                    let take = (*remaining).min(chunk.len());
                    let data = &chunk[..take];
                    *remaining -= take;
                    chunk = &chunk[take..];
                    let finished_frame = *remaining == 0;
                    self.emit_mux_bytes(target, data, emit)?;
                    if finished_frame {
                        self.state = MuxState::Header {
                            buf: [0; 8],
                            filled: 0,
                        };
                    }
                }
            }
        }
        Ok(())
    }

    pub fn finish<F>(&mut self, emit: &mut F) -> Result<(), String>
    where
        F: FnMut(&str, String) -> Result<(), String>,
    {
        if self.tty {
            if !self.raw_buf.is_empty() {
                if self.raw_buf.len() > MAX_DOCKER_LOG_LINE_BYTES {
                    return Err("Docker log line exceeds 64 KiB".to_owned());
                }
                let line = trim_cr(String::from_utf8_lossy(&self.raw_buf).into_owned());
                self.raw_buf.clear();
                emit("stdout", line)?;
            }
            return Ok(());
        }
        match &self.state {
            MuxState::Header { filled, .. } if *filled > 0 => {
                return Err("truncated Docker log header".to_owned());
            }
            MuxState::Payload { .. } => {
                return Err("truncated Docker log payload".to_owned());
            }
            MuxState::DaemonError { .. } => {
                return Err("truncated Docker daemon error frame".to_owned());
            }
            MuxState::Header { .. } => {}
        }
        let stderr_first = self.stderr.sequence < self.stdout.sequence;
        let order: [u8; 2] = if stderr_first { [2, 1] } else { [1, 2] };
        for stream in order {
            let buf = if stream == 2 {
                &mut self.stderr
            } else {
                &mut self.stdout
            };
            if !buf.data.is_empty() {
                let name = if stream == 2 { "stderr" } else { "stdout" };
                let line = trim_cr(String::from_utf8_lossy(&buf.data).into_owned());
                buf.data.clear();
                emit(name, line)?;
            }
        }
        Ok(())
    }

    fn push_tty<F>(&mut self, mut chunk: &[u8], emit: &mut F) -> Result<(), String>
    where
        F: FnMut(&str, String) -> Result<(), String>,
    {
        while !chunk.is_empty() {
            if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                let slice = &chunk[..pos];
                if self.raw_buf.len() + slice.len() > MAX_DOCKER_LOG_LINE_BYTES {
                    return Err("Docker log line exceeds 64 KiB".to_owned());
                }
                self.raw_buf.extend_from_slice(slice);
                let line = trim_cr(String::from_utf8_lossy(&self.raw_buf).into_owned());
                self.raw_buf.clear();
                emit("stdout", line)?;
                chunk = &chunk[pos + 1..];
            } else {
                if self.raw_buf.len() + chunk.len() > MAX_DOCKER_LOG_LINE_BYTES {
                    return Err("Docker log line exceeds 64 KiB".to_owned());
                }
                self.raw_buf.extend_from_slice(chunk);
                break;
            }
        }
        Ok(())
    }

    fn emit_mux_bytes<F>(&mut self, stream: u8, mut data: &[u8], emit: &mut F) -> Result<(), String>
    where
        F: FnMut(&str, String) -> Result<(), String>,
    {
        let stream_name = if stream == 2 { "stderr" } else { "stdout" };
        while !data.is_empty() {
            let nl = data.iter().position(|&b| b == b'\n');
            let count = nl.unwrap_or(data.len());
            let pending = if stream == 2 {
                &mut self.stderr
            } else {
                &mut self.stdout
            };
            if pending.data.len() + count > MAX_DOCKER_LOG_LINE_BYTES {
                return Err("Docker log line exceeds 64 KiB".to_owned());
            }
            if pending.data.is_empty() {
                self.sequence += 1;
                pending.sequence = self.sequence;
            }
            pending.data.extend_from_slice(&data[..count]);
            if nl.is_none() {
                return Ok(());
            }
            let line = trim_cr(String::from_utf8_lossy(&pending.data).into_owned());
            pending.data.clear();
            emit(stream_name, line)?;
            data = &data[count + 1..];
        }
        Ok(())
    }
}

fn trim_cr(mut line: String) -> String {
    if line.ends_with('\r') {
        line.pop();
    }
    line
}

/// One-shot container logs for `docker.action` (`container.logs`), capped at
/// 2 MiB (matching Go's `collectContainerLogs`).
pub(crate) async fn collect_container_logs(
    endpoint: &EngineEndpoint,
    container_id: &str,
    tail: i64,
    timestamps: bool,
    timeout: Duration,
) -> Result<String, String> {
    let run = async {
        let tty = endpoint.container_log_tty(container_id).await?;
        let (body, _conn) = endpoint
            .open_container_logs(container_id, tail, false, timestamps)
            .await?;
        let mut output = String::new();
        stream_incoming_logs(body, tty, &|| false, |_stream, line| {
            if line.len() + 1 > MAX_DOCKER_ACTION_LOG_BYTES.saturating_sub(output.len()) {
                return Err(
                    "Docker log action output exceeds 2 MiB; request fewer lines".to_owned(),
                );
            }
            output.push_str(&line);
            output.push('\n');
            Ok(())
        })
        .await?;
        Ok(output.trim().to_owned())
    };
    tokio::time::timeout(timeout, run)
        .await
        .map_err(|_| "timed out".to_owned())?
}
