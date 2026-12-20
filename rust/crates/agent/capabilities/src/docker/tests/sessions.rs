//! Tests for live Docker container log streaming (`docker.logs.start`/`.stop`)
//! and hijacked interactive exec sessions (`docker.exec.*`).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use data_encoding::BASE64;
use labtether_agent_core::ReplySink;
use labtether_agent_core::outbox::SendError;
use labtether_protocol::{
    DockerExecCloseData, DockerExecDataPayload, DockerExecInputData, DockerExecResizeData,
    DockerExecStartData, DockerLogsStartData, DockerLogsStreamData, MSG_DOCKER_EXEC_CLOSE,
    MSG_DOCKER_EXEC_CLOSED, MSG_DOCKER_EXEC_DATA, MSG_DOCKER_EXEC_INPUT, MSG_DOCKER_EXEC_RESIZE,
    MSG_DOCKER_EXEC_START, MSG_DOCKER_EXEC_STARTED, MSG_DOCKER_LOGS_START, MSG_DOCKER_LOGS_STREAM,
    Message,
};

use super::Folder;
use super::engine::{Reply, StandIn};
use crate::docker::exec::DockerExecManager;
use crate::docker::logs::DockerLogManager;
use crate::docker::transport::EngineEndpoint;

#[derive(Clone, Default)]
struct TestSink {
    messages: Arc<Mutex<Vec<Message>>>,
    closed: Arc<AtomicBool>,
}

impl TestSink {
    fn messages(&self) -> Vec<Message> {
        self.messages.lock().unwrap().clone()
    }
}

impl ReplySink for TestSink {
    fn send(&self, message: &Message) -> Result<(), SendError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(SendError::Closed);
        }
        self.messages.lock().unwrap().push(message.clone());
        Ok(())
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn to_arc(&self) -> Arc<dyn ReplySink> {
        Arc::new(self.clone())
    }
}

fn mux_frame(stream: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.push(stream);
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

// Fault: docker.logs.start fails to stream decoded lines over ReplySink.
#[test]
fn live_log_stream_delivers_multiplexed_lines() {
    let mut body = mux_frame(1, b"hello stdout\n");
    body.extend(mux_frame(2, b"hello stderr\n"));
    let stand_in = StandIn::start(
        "log-stream",
        vec![
            (
                "/containers/web01/json".into(),
                Reply::ok(r#"{"Config":{"Tty":false}}"#),
            ),
            (
                "/containers/web01/logs?stdout=1&stderr=1&tail=100&follow=false&timestamps=false"
                    .into(),
                Reply::ok(body),
            ),
        ],
    );
    let mgr = DockerLogManager::new(EngineEndpoint::unix(stand_in.socket.clone()));
    let sink = TestSink::default();
    let start_msg = Message::with_data(
        MSG_DOCKER_LOGS_START,
        "ls-1",
        &DockerLogsStartData {
            session_id: "ls-1".into(),
            container_id: "web01".into(),
            tail: 0,
            follow: false,
            timestamps: false,
        },
    )
    .unwrap();
    mgr.handle_start(&start_msg, &sink);

    let deadline = Instant::now() + Duration::from_secs(5);
    while sink.messages().len() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let msgs = sink.messages();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].r#type, MSG_DOCKER_LOGS_STREAM);
    let first: DockerLogsStreamData = msgs[0].decode().unwrap();
    let second: DockerLogsStreamData = msgs[1].decode().unwrap();
    assert_eq!(
        (first.stream.as_str(), first.data.as_str()),
        ("stdout", "hello stdout")
    );
    assert_eq!(
        (second.stream.as_str(), second.data.as_str()),
        ("stderr", "hello stderr")
    );
}

// Fault: docker.exec fails to create, hijack HTTP 101 stream, forward stdin,
// resize, stream stdout, or send docker.exec.closed on close.
#[test]
fn exec_session_hijacks_unix_socket_exchanges_io_and_closes() {
    let folder = Folder::new("exec-hijack", &BTreeMap::new());
    let sock_path = folder.path().join("docker.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let resized = Arc::new(AtomicBool::new(false));
    let resized_srv = Arc::clone(&resized);

    let server = std::thread::spawn(move || {
        let mut handlers = Vec::new();
        for _ in 0..3 {
            let Ok((mut conn, _)) = listener.accept() else {
                break;
            };
            let resized_conn = Arc::clone(&resized_srv);
            handlers.push(std::thread::spawn(move || {
                let head = read_http_request(&mut conn);
                if head.starts_with("POST /containers/web01/exec ") {
                    let body = r#"{"Id":"exec123"}"#;
                    let resp = format!(
                        "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = conn.write_all(resp.as_bytes());
                } else if head.starts_with("POST /exec/exec123/resize?h=40&w=120 ") {
                    resized_conn.store(true, Ordering::SeqCst);
                    let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                } else if head.starts_with("POST /exec/exec123/start ") {
                    let _ = conn.write_all(
                        b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\nready>",
                    );
                    let _ = conn.flush();
                    let mut stdin_buf = [0u8; 64];
                    if let Ok(read_n) = conn.read(&mut stdin_buf)
                        && read_n > 0
                    {
                        let mut echoed = b"echo:".to_vec();
                        echoed.extend_from_slice(&stdin_buf[..read_n]);
                        let _ = conn.write_all(&echoed);
                        let _ = conn.flush();
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }));
        }
        for h in handlers {
            let _ = h.join();
        }
    });

    let mgr = DockerExecManager::new(EngineEndpoint::unix(sock_path));
    let sink = TestSink::default();

    let start = Message::with_data(
        MSG_DOCKER_EXEC_START,
        "ex-1",
        &DockerExecStartData {
            session_id: "ex-1".into(),
            container_id: "web01".into(),
            command: vec!["/bin/sh".into()],
            tty: true,
            cols: 0,
            rows: 0,
        },
    )
    .unwrap();
    mgr.handle_start(&start, &sink);

    let deadline = Instant::now() + Duration::from_secs(5);
    while !sink
        .messages()
        .iter()
        .any(|m| m.r#type == MSG_DOCKER_EXEC_STARTED)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        sink.messages()
            .iter()
            .any(|m| m.r#type == MSG_DOCKER_EXEC_STARTED)
    );

    let resize = Message::with_data(
        MSG_DOCKER_EXEC_RESIZE,
        "ex-1",
        &DockerExecResizeData {
            session_id: "ex-1".into(),
            cols: 120,
            rows: 40,
        },
    )
    .unwrap();
    mgr.handle_resize(&resize);

    let input = Message::with_data(
        MSG_DOCKER_EXEC_INPUT,
        "ex-1",
        &DockerExecInputData {
            session_id: "ex-1".into(),
            data: BASE64.encode(b"hi"),
        },
    )
    .unwrap();
    mgr.handle_input(&input);

    let deadline = Instant::now() + Duration::from_secs(5);
    while !sink
        .messages()
        .iter()
        .any(|m| m.r#type == MSG_DOCKER_EXEC_CLOSED)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let close = Message::with_data(
        MSG_DOCKER_EXEC_CLOSE,
        "ex-1",
        &DockerExecCloseData {
            session_id: "ex-1".into(),
            reason: String::new(),
        },
    )
    .unwrap();
    mgr.handle_close(&close);

    let _ = server.join();
    assert!(resized.load(Ordering::SeqCst));
    let mut output = Vec::new();
    for m in sink.messages() {
        if m.r#type == MSG_DOCKER_EXEC_DATA {
            let p: DockerExecDataPayload = m.decode().unwrap();
            output.extend(BASE64.decode(p.data.as_bytes()).unwrap());
        }
    }
    assert!(String::from_utf8_lossy(&output).contains("ready>"));
    assert!(String::from_utf8_lossy(&output).contains("echo:hi"));
    assert!(
        sink.messages()
            .iter()
            .any(|m| m.r#type == MSG_DOCKER_EXEC_CLOSED)
    );
}

fn read_http_request(conn: &mut std::os::unix::net::UnixStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let Ok(n) = conn.read(&mut chunk) else {
            return String::from_utf8_lossy(&buf).into_owned();
        };
        if n == 0 {
            return String::from_utf8_lossy(&buf).into_owned();
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let content_len: usize = head
        .lines()
        .find_map(|line| {
            let (name, val) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| val.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    let total = header_end + content_len;
    while buf.len() < total {
        let Ok(n) = conn.read(&mut chunk) else {
            break;
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    head
}
