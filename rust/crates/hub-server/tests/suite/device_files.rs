//! The files of a device, from the client through the Hub to an agent and back.

use std::collections::HashMap;
use std::fs;
use std::future::pending;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use futures_util::{SinkExt, StreamExt};
use http::header::AUTHORIZATION;
use http::{Method, StatusCode};
use labtether_client_core::HubClient;
use labtether_client_core::files::TransferError;
use labtether_hub_db::StoredAsset;
use labtether_hub_server::TestHub;
use labtether_hub_server::ws_broker::BrokerFrame;
use labtether_protocol::{FileAnswer, FileFailure, FileFailureCode, FileList, FileRequest};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const PASSWORD: &str = "correct horse 42";
const FILES: &str = "/api/v2/assets/nas01/files";
const NOTES: &str = "/srv/media/notes.bin";

/// A device that keeps its files in memory and remembers what it was asked.
#[derive(Default)]
struct Device {
    files: HashMap<String, Vec<u8>>,
    open: HashMap<String, (String, Vec<u8>)>,
    asked: Vec<FileRequest>,
}

impl Device {
    /// `None` cuts the connection.
    fn answer(&mut self, request: FileRequest) -> Option<FileAnswer> {
        self.asked.push(request.clone());
        Some(match request {
            FileRequest::List { path, .. } if path == "/root" => {
                let why = "The agent may not read /root.";
                FileAnswer::Failed(FileFailure::new(FileFailureCode::NotAllowed, why))
            }
            FileRequest::List { path, .. } => FileAnswer::Files(FileList {
                path,
                root: "/".to_owned(),
                ..FileList::default()
            }),
            FileRequest::OpenRead { transfer, path } => {
                let bytes = self.files[&path].clone();
                let size = bytes.len() as u64;
                self.open.insert(transfer, (path, bytes));
                FileAnswer::Opened { size, modified: 0 }
            }
            FileRequest::Read {
                transfer,
                offset,
                length,
            } => {
                let offset = usize::try_from(offset).expect("offset");
                let bytes = &self.open[&transfer].1[offset..];
                let data = BASE64.encode(&bytes[..length.min(bytes.len())]);
                FileAnswer::Data { data }
            }
            FileRequest::OpenWrite { transfer, path, .. } => {
                self.open.insert(transfer, (path, Vec::new()));
                FileAnswer::Done
            }
            FileRequest::Write {
                transfer,
                offset,
                data,
            } => {
                let (path, bytes) = self.open.get_mut(&transfer).expect("open");
                if path.ends_with("cut.bin") {
                    return None;
                }
                assert_eq!(bytes.len() as u64, offset, "the parts keep their order");
                bytes.extend(BASE64.decode(data.as_bytes()).expect("base64"));
                FileAnswer::Done
            }
            FileRequest::Finish { transfer, sha256 } => {
                let (path, bytes) = self.open.remove(&transfer).expect("open");
                let size = bytes.len() as u64;
                let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &bytes);
                let own = HEXLOWER.encode(digest.as_ref());
                if let Some(sent) = sha256 {
                    assert_eq!(sent, own);
                    self.files.insert(path, bytes);
                }
                FileAnswer::Finished { size, sha256: own }
            }
            _ => FileAnswer::Done,
        })
    }
}

/// Connects `nas01` over a real WebSocket.
async fn connect(hub: &TestHub) -> Arc<Mutex<Device>> {
    let asset = StoredAsset {
        asset_id: "nas01".to_owned(),
        name: "nas01".to_owned(),
        ..StoredAsset::default()
    };
    hub.state.store().upsert_asset(asset).await.expect("asset");
    let url = format!("ws://{}/api/v2/agents/ws", hub.addr);
    let mut request = url.into_client_request().expect("request");
    let bearer = "Bearer agent-token".parse().expect("header");
    request.headers_mut().insert(AUTHORIZATION, bearer);
    let stream = TcpStream::connect(hub.addr).await.expect("tcp");
    let (mut socket, _) = client_async(request, stream).await.expect("upgrade");
    let hello = json!({
        "kind": "register", "asset_id": "nas01", "platform": "linux", "capabilities": ["files"],
    });
    let hello = Message::text(hello.to_string());
    socket.send(hello).await.expect("register");
    socket.next().await.expect("open").expect("registered");

    let device = Arc::new(Mutex::new(Device::default()));
    let own = Arc::clone(&device);
    tokio::spawn(async move {
        while let Some(Ok(message)) = socket.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            let Ok(BrokerFrame::FileRequest {
                request_id,
                request,
            }) = serde_json::from_str(&text)
            else {
                continue;
            };
            let Some(answer) = own.lock().expect("device").answer(request) else {
                return;
            };
            let frame = BrokerFrame::FileReply {
                request_id,
                answer,
                more: false,
            };
            let frame = serde_json::to_string(&frame).expect("frame");
            socket.send(Message::text(frame)).await.expect("answer");
        }
    });
    device
}

async fn sign_in(hub: &TestHub, name: &str, role: &str) -> String {
    let body = json!({"username": name, "role": role, "password": PASSWORD});
    let (status, user) = call(hub, HUB_TOKEN, Method::POST, "/api/v2/users", Some(body)).await;
    assert!(status.is_success(), "{user}");
    let body = json!({"username": name, "password": PASSWORD});
    let (_, session) = call(hub, "", Method::POST, "/api/v2/auth/login", Some(body)).await;
    session["token"].as_str().expect("token").to_owned()
}

/// The audit entries about files, oldest first: action, actor, outcome, detail.
async fn audit(hub: &TestHub) -> Vec<[String; 4]> {
    let (_, list) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let list = list.as_array().expect("audit list").clone();
    let text = |entry: &Value, key: &str| entry[key].as_str().expect("text").to_owned();
    let mut entries: Vec<_> = list
        .iter()
        .filter(|entry| text(entry, "event_type").starts_with("file."))
        .map(|entry| ["event_type", "actor_id", "decision", "summary"].map(|key| text(entry, key)))
        .collect();
    entries.sort();
    entries
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("lt-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).expect("folder");
        Self(path)
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.0).expect("folder");
        let name = |entry: fs::DirEntry| entry.file_name().to_string_lossy().into_owned();
        let mut names: Vec<_> = entries.map(|entry| name(entry.expect("entry"))).collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Risk: a file changes on its way through the parts, or the audit log misses who sent or
/// fetched it, or holds what is in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_goes_up_and_comes_down_whole() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let device = connect(&hub).await;
    let token = sign_in(&hub, "guest", "operator").await;
    let client = HubClient::new(&hub.base_url(), Some(token)).expect("client");
    let folder = Folder::new("whole");
    // More than two parts, and not a whole number of them.
    let bytes: Vec<u8> = (0_u32..1_250_003)
        .flat_map(|number| number.wrapping_mul(2_654_435_761).to_le_bytes())
        .collect();
    let (source, target) = (folder.0.join("notes.bin"), folder.0.join("back.bin"));
    fs::write(&source, &bytes).expect("source");

    let seen = Mutex::new(Vec::new());
    let progress = |done, size| seen.lock().expect("seen").push((done, size));
    client
        .upload_file("nas01", &source, NOTES, false, progress, pending())
        .await
        .expect("upload");
    let size = bytes.len() as u64;
    assert_eq!(seen.lock().expect("seen").last(), Some(&(size, size)));
    assert!(device.lock().expect("device").files[NOTES] == bytes);
    client
        .download_file("nas01", NOTES, &target, |_, _| {}, pending())
        .await
        .expect("download");
    assert!(fs::read(&target).expect("target") == bytes);
    assert_eq!(folder.names(), ["back.bin", "notes.bin"]);

    let detail = format!("{NOTES} ({size} bytes)");
    let entry = |action: &str| [action, "guest", "succeeded", &detail].map(str::to_owned);
    assert_eq!(
        audit(&hub).await,
        [entry("file.download"), entry("file.upload")]
    );
}

/// Risk: somebody who may only look changes a device, somebody else goes on with an open
/// transfer, or a path that climbs out is passed on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_does_more_than_their_role_allows() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let device = connect(&hub).await;
    let viewer = sign_in(&hub, "viewer", "viewer").await;
    let key = json!({"name": "backup check", "role": "operator", "scopes": ["files:read"]});
    let keys = "/api/v2/api-keys";
    let (_, key) = call(&hub, HUB_TOKEN, Method::POST, keys, Some(key)).await;
    let reader = key["secret"].as_str().expect("secret").to_owned();
    let guest = sign_in(&hub, "guest", "operator").await;
    let post = async |token: &str, rest: &str, body: Value| {
        let path = format!("{FILES}/{rest}");
        call(&hub, token, Method::POST, &path, Some(body)).await
    };

    for rest in ["list", "search", "read", "downloads"] {
        let body = json!({"path": "/srv", "text": "a"});
        let (status, _) = post(&viewer, rest, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{rest}");
    }
    // Command lines, accounts and logs of a device can hold as much as its files.
    let device_path = FILES.trim_end_matches("/files");
    for rest in ["processes", "cron", "users", "services/nginx/logs"] {
        let path = format!("{device_path}/{rest}");
        let (status, _) = call(&hub, &viewer, Method::GET, &path, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{rest}");
    }
    let (status, _) = post(&reader, "list", json!({"path": "/srv"})).await;
    assert_eq!(status, StatusCode::OK);
    let two = json!({"from": "/srv/a", "to": "/srv/b"});
    for (rest, body) in [
        ("folder", json!({"path": "/srv/new"})),
        ("delete", json!({"path": "/srv/a"})),
        ("rename", two.clone()),
        ("copy", two),
        ("uploads", json!({"path": "/srv/a", "size": 1})),
        ("uploads/file-1/finish", json!({"sha256": ""})),
    ] {
        let (status, _) = post(&reader, rest, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{rest}");
    }
    for path in ["/srv/../etc/shadow", "srv", "/srv/a\nb"] {
        let (status, _) = post(&guest, "delete", json!({ "path": path })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
    assert_eq!(device.lock().expect("device").asked.len(), 1);

    let (status, answer) = post(&reader, "list", json!({"path": "/root"})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(answer["error"], "The agent may not read /root.");

    let other = sign_in(&hub, "other", "operator").await;
    let new = json!({"path": "/srv/a", "size": 4});
    let (_, opened) = post(&guest, "uploads", new).await;
    let id = opened["id"].as_str().expect("id");
    let finish = format!("uploads/{id}/finish");
    let (status, _) = post(&other, &finish, json!({"sha256": ""})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Risk: a lost connection leaves half a file behind, looks like success, or is missing from
/// the audit log.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_connection_ends_a_transfer() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let device = connect(&hub).await;
    let client = HubClient::new(&hub.base_url(), Some(HUB_TOKEN.to_owned())).expect("client");
    let folder = Folder::new("lost");
    let source = folder.0.join("cut.bin");
    fs::write(&source, vec![7; 300_000]).expect("source");

    let bytes = vec![1; 5_000_000];
    let long = "/srv/long.bin".to_owned();
    device.lock().expect("device").files.insert(long, bytes);
    let target = folder.0.join("long.bin");
    let stop = tokio::time::sleep(Duration::ZERO);
    let stopped = client
        .download_file("nas01", "/srv/long.bin", &target, |_, _| {}, stop)
        .await;
    assert!(
        matches!(stopped, Err(TransferError::Stopped)),
        "{stopped:?}"
    );

    let sent = client
        .upload_file(
            "nas01",
            &source,
            "/srv/cut.bin",
            false,
            |_, _| {},
            pending(),
        )
        .await;
    let Err(TransferError::Hub(why)) = sent else {
        panic!("{sent:?}");
    };
    assert_eq!(why.hub_code().as_deref(), Some("connection_lost"));
    let sentence = why.hub_sentence();
    assert_eq!(
        sentence.as_deref(),
        Some("The connection to nas01 was lost.")
    );
    assert_eq!(folder.names(), ["cut.bin"]);

    // The entry is written after the answer.
    let mut entries = Vec::new();
    for _ in 0..100 {
        entries = audit(&hub).await;
        if entries.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let outcomes: Vec<_> = entries.iter().map(|it| (&*it[0], &*it[2])).collect();
    assert_eq!(
        outcomes,
        [("file.download", "failed"), ("file.upload", "failed")]
    );
}
