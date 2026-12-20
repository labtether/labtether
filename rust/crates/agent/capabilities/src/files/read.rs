//! Chunked `file.read` handler for Linux.
//! Ported from Go's `internal/agentcore/files/{handler_read.go,read_open_unix.go}`.

use std::io::Read;

use data_encoding::BASE64;
use labtether_agent_core::ReplySink;
use labtether_agent_platform::scoped_fs::FileStat;
use labtether_protocol::{FileDataPayload, FileReadData, MSG_FILE_DATA, Message};

use super::FileManager;
use super::upload::{FILE_CHUNK_SIZE, MAX_FILE_SIZE};

const ERR_FILE_TOO_LARGE: &str = "file too large";

impl FileManager {
    pub fn handle_read(&self, msg: &Message, sink: &dyn ReplySink) {
        if sink.is_closed() {
            return;
        }
        let req: FileReadData = match msg.decode() {
            Ok(req) => req,
            Err(err) => {
                log::warn!("file: invalid read request: {err}");
                return;
            }
        };

        let target = match self.open_scoped_path(&req.path) {
            Ok(target) => target,
            Err(err) => {
                if !sink.is_closed() {
                    let _ = send_file_data(sink, &req.request_id, "", 0, true, &err);
                }
                return;
            }
        };
        if sink.is_closed() {
            return;
        }

        let mut file = match target.root.open_file_read_nonblock(&target.rel) {
            Ok(file) => file,
            Err(err) => {
                if !sink.is_closed() {
                    let _ = send_file_data(sink, &req.request_id, "", 0, true, &err.to_string());
                }
                return;
            }
        };
        if sink.is_closed() {
            return;
        }

        let info = match FileStat::from_file(&file) {
            Ok(info) => info,
            Err(err) => {
                if !sink.is_closed() {
                    let _ = send_file_data(sink, &req.request_id, "", 0, true, &err.to_string());
                }
                return;
            }
        };
        if sink.is_closed() {
            return;
        }
        if info.is_dir() {
            let _ = send_file_data(
                sink,
                &req.request_id,
                "",
                0,
                true,
                "cannot read a directory",
            );
            return;
        }
        if !info.is_regular() {
            let _ = send_file_data(
                sink,
                &req.request_id,
                "",
                0,
                true,
                "cannot read a non-regular file",
            );
            return;
        }
        if info.size > MAX_FILE_SIZE {
            let _ = send_file_data(sink, &req.request_id, "", 0, true, ERR_FILE_TOO_LARGE);
            return;
        }

        if let Err((offset, err)) =
            stream_file_read(sink, &req.request_id, &mut file, MAX_FILE_SIZE)
        {
            match err {
                StreamError::Closed => {
                    log::debug!("file: read canceled request_id={}", req.request_id);
                }
                StreamError::SendFailed(detail) => {
                    log::warn!(
                        "file: read transport failed request_id={}: {detail}",
                        req.request_id
                    );
                }
                StreamError::ReadFailed(detail) => {
                    if let Err(send_err) =
                        send_file_data(sink, &req.request_id, "", offset, true, &detail)
                    {
                        log::warn!(
                            "file: failed to send read error request_id={}: {send_err}",
                            req.request_id
                        );
                    }
                }
            }
        }
    }
}

enum StreamError {
    Closed,
    SendFailed(String),
    ReadFailed(String),
}

fn stream_file_read(
    sink: &dyn ReplySink,
    request_id: &str,
    reader: &mut impl Read,
    max_bytes: i64,
) -> Result<i64, (i64, StreamError)> {
    if max_bytes < 0 {
        return Err((0, StreamError::ReadFailed(ERR_FILE_TOO_LARGE.to_owned())));
    }
    let mut buf = vec![0u8; FILE_CHUNK_SIZE];
    let mut offset: i64 = 0;

    loop {
        if sink.is_closed() {
            return Err((offset, StreamError::Closed));
        }
        let remaining = max_bytes - offset;
        let read_size = (buf.len() as i64).min(remaining.saturating_add(1)).max(1) as usize;
        let n = match reader.read(&mut buf[..read_size]) {
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err((offset, StreamError::ReadFailed(err.to_string()))),
        };
        if sink.is_closed() {
            return Err((offset, StreamError::Closed));
        }
        if n == 0 {
            if let Err(err) = send_file_data(sink, request_id, "", offset, true, "") {
                return Err((offset, StreamError::SendFailed(err)));
            }
            return Ok(offset);
        }
        if n as i64 > remaining {
            return Err((
                offset,
                StreamError::ReadFailed(ERR_FILE_TOO_LARGE.to_owned()),
            ));
        }
        let encoded = BASE64.encode(&buf[..n]);
        if let Err(err) = send_file_data(sink, request_id, &encoded, offset, false, "") {
            return Err((offset, StreamError::SendFailed(err)));
        }
        offset += n as i64;
    }
}

fn send_file_data(
    sink: &dyn ReplySink,
    request_id: &str,
    data: &str,
    offset: i64,
    done: bool,
    error: &str,
) -> Result<(), String> {
    let payload = FileDataPayload {
        request_id: request_id.to_owned(),
        data: data.to_owned(),
        offset,
        done,
        error: error.to_owned(),
    };
    let msg = Message::with_data(MSG_FILE_DATA, request_id, &payload)
        .map_err(|err| format!("marshal file.data: {err}"))?;
    sink.send(&msg).map_err(|err| err.to_string())
}
