//! Feature requests against the stand-in Hub: the typed reply, the worker
//! bound and the token check, with a made-up handler for `disk.list` so no
//! real feature is needed here.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::common::setup::{TestDir, fast_timing, settings, start_with, write};
use crate::common::{Event, Hub};
use labtether_agent_core::Features;
use labtether_protocol::{
    DiskListData, DiskListedData, FileDataPayload, FileWrittenData, MSG_DISK_LIST, MSG_DISK_LISTED,
    MSG_FILE_DATA, MSG_FILE_READ, MSG_FILE_WRITE, MSG_FILE_WRITTEN, MSG_POWER_ACTION,
    MSG_POWER_RESULT, Message, PowerAction, PowerResultData, PowerResultStatus,
};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(10);

/// A gate the handler waits on until the test opens it, or 15 s at most so
/// a broken build that runs handlers on the read loop fails instead of
/// hanging the test run.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    fn wait(&self) {
        let open = self.open.lock().unwrap();
        let _ = self
            .changed
            .wait_timeout_while(open, Duration::from_secs(15), |open| !*open)
            .unwrap();
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }
}

fn request_id(request: &DiskListData) -> &str {
    &request.request_id
}

fn disk_features(gate: Option<Arc<Gate>>) -> Features {
    let mut features = Features::new();
    features.on_request(
        MSG_DISK_LIST,
        MSG_DISK_LISTED,
        request_id,
        move |request: DiskListData| {
            if let Some(gate) = &gate {
                gate.wait();
            }
            DiskListedData {
                request_id: request.request_id,
                error: "made up".into(),
                ..DiskListedData::default()
            }
        },
    );
    features
}

fn disk_list(id: &str) -> Value {
    json!({"type": "disk.list", "id": "envelope", "data": {"request_id": id}})
}

async fn agent_with(
    hub: &Hub,
    name: &str,
    token: &str,
    workers: usize,
    features: Features,
) -> (crate::common::setup::Running, TestDir) {
    hub.behaviour().accepted_tokens.insert(token.into());
    let dir = TestDir::new(name);
    write(&dir.path("agent-token"), token);
    let config = settings(&dir, &hub.ws_url(), &[]);
    let mut timing = fast_timing();
    timing.request_workers = workers;
    timing.read_deadline = Duration::from_secs(5);
    let running = start_with(config, timing, features).await.unwrap();
    (running, dir)
}

/// The next reply of `kind`, or `None` when none comes within `limit`.
async fn reply_within(hub: &mut Hub, kind: &str, limit: Duration) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match hub.next_event(left).await? {
            Event::Message { message, .. } if message["type"] == kind => return Some(message),
            _ => {}
        }
    }
}

// Faults: the reply carries the envelope ID instead of `request_id`, the
// wrong type or payload; a request that does not decode gets a reply (Go
// sends none).
#[tokio::test]
async fn typed_reply_uses_the_request_id_and_bad_requests_get_none() {
    let mut hub = Hub::start(None).await;
    let (running, _dir) = agent_with(&hub, "typed", "agent-token", 20, disk_features(None)).await;
    hub.wait_connected(WAIT).await;
    hub.send_to_agents(&json!({"type": "disk.list", "data": {"request_id": 5}}));
    assert!(
        reply_within(&mut hub, "disk.listed", Duration::from_millis(800))
            .await
            .is_none()
    );
    hub.send_to_agents(&disk_list("req-1"));
    let reply = reply_within(&mut hub, "disk.listed", WAIT).await.unwrap();
    assert_eq!(reply["id"], "req-1");
    assert_eq!(reply["data"]["request_id"], "req-1");
    assert_eq!(reply["data"]["error"], "made up");
    running.stop().await;
}

// Faults: the heartbeat leaves out `agent_capability_mode=explicit` (the
// Hub then offers every page, as to a Go agent), leaves out the word of a
// registered handler (the Hub refuses a page the agent answers), names a
// page with no handler, sends an edition this build is not, or fills the
// `capabilities` list (terminal, files, desktop, power, WebRTC).
#[tokio::test]
async fn heartbeat_names_exactly_the_registered_requests() {
    let mut hub = Hub::start(None).await;
    let (running, _dir) = agent_with(&hub, "words", "agent-token", 20, disk_features(None)).await;
    let heartbeat = hub.wait_message("heartbeat", WAIT).await;
    let data = &heartbeat["data"];
    let metadata = data["metadata"].as_object().unwrap();
    let words: Vec<(&str, &str)> = metadata
        .iter()
        .filter(|(key, _)| key.starts_with("cap_") || key.starts_with("agent_ca"))
        .map(|(key, value)| (key.as_str(), value.as_str().unwrap()))
        .collect();
    assert_eq!(
        words,
        [("agent_capability_mode", "explicit"), ("cap_disks", "list")]
    );
    assert!(!metadata.contains_key("agent_edition"), "{metadata:?}");
    assert!(data.get("capabilities").is_none(), "{data}");
    running.stop().await;
}

// Faults: the heartbeat leaves out what a feature lists in `connectors`
// (the Hub never sets up its Docker collector for the device), or reads
// the list once at start (a Docker engine that comes up later is never
// listed).
#[tokio::test]
async fn heartbeat_carries_the_features_connectors() {
    let mut hub = Hub::start(None).await;
    let up = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut features = disk_features(None);
    let seen = up.clone();
    features.heartbeat_connectors(move || {
        let reachable = seen.load(std::sync::atomic::Ordering::SeqCst);
        vec![labtether_protocol::ConnectorInfo {
            r#type: "docker".into(),
            endpoint: "unix:///var/run/docker.sock".into(),
            reachable,
        }]
    });
    let (running, _dir) = agent_with(&hub, "connectors", "agent-token", 20, features).await;
    let first = hub.wait_message("heartbeat", WAIT).await;
    assert_eq!(
        first["data"]["connectors"],
        json!([{"type": "docker", "endpoint": "unix:///var/run/docker.sock", "reachable": false}])
    );
    up.store(true, std::sync::atomic::Ordering::SeqCst);
    // The agent sends two heartbeats at connect; the next ones carry the
    // change (heartbeats every 5 s here).
    let deadline = tokio::time::Instant::now() + WAIT;
    let mut changed = false;
    while !changed && tokio::time::Instant::now() < deadline {
        let next = hub.wait_message("heartbeat", WAIT).await;
        changed = next["data"]["connectors"][0]["reachable"] == true;
    }
    assert!(changed, "no heartbeat showed the endpoint as reachable");
    running.stop().await;
}

// Faults: a handler runs on the read loop (the ping during the blocked
// handlers gets no pong), there is no bound (the request past the limit
// runs), the limit does not close the connection as Go does, or slots are
// not given back (the request on the next connection gets no reply).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workers_are_bounded_and_keep_the_read_loop_free() {
    let mut hub = Hub::start(None).await;
    let gate = Arc::new(Gate::default());
    let (running, _dir) = agent_with(
        &hub,
        "bound",
        "agent-token",
        2,
        disk_features(Some(gate.clone())),
    )
    .await;
    let agent = running.agent.clone();
    hub.wait_connected(WAIT).await;
    hub.send_to_agents(&disk_list("a"));
    hub.send_to_agents(&disk_list("b"));
    hub.send_to_agents(&json!({"type": "ping"}));
    assert!(
        reply_within(&mut hub, "pong", WAIT).await.is_some(),
        "the read loop is blocked"
    );
    hub.send_to_agents(&disk_list("c"));
    hub.wait_for(WAIT, |event| {
        matches!(event, Event::Closed { .. }).then_some(())
    })
    .await;
    hub.wait_connected(WAIT).await;
    gate.open();
    let deadline = tokio::time::Instant::now() + WAIT;
    while agent.workers_running() > 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(agent.workers_running(), 0);
    hub.send_to_agents(&disk_list("d"));
    let reply = reply_within(&mut hub, "disk.listed", WAIT).await.unwrap();
    assert_eq!(
        reply["id"], "d",
        "a reply from the closed connection came through"
    );
    running.stop().await;
}

fn jwt(claims: &Value) -> String {
    let payload = data_encoding::BASE64URL_NOPAD.encode(claims.to_string().as_bytes());
    format!("eyJhbGciOiJub25lIn0.{payload}.c2ln")
}

// Faults: the token check is skipped for feature requests (a token that
// allows only the terminal reads the disk list), or the check refuses a
// token that holds a listed capability.
#[tokio::test]
async fn the_token_check_runs_before_feature_handlers() {
    let mut hub = Hub::start(None).await;
    let token = jwt(&json!({"capabilities": ["agent.terminal"]}));
    let (running, _dir) = agent_with(&hub, "deny", &token, 20, disk_features(None)).await;
    hub.wait_connected(WAIT).await;
    hub.send_to_agents(&disk_list("denied"));
    hub.send_to_agents(&json!({"type": "ping"}));
    assert!(reply_within(&mut hub, "pong", WAIT).await.is_some());
    assert!(
        reply_within(&mut hub, "disk.listed", Duration::from_millis(800))
            .await
            .is_none()
    );
    running.stop().await;

    let mut hub = Hub::start(None).await;
    let token = jwt(&json!({"scope": "agent.terminal agent.inspect"}));
    let (running, _dir) = agent_with(&hub, "allow", &token, 20, disk_features(None)).await;
    hub.wait_connected(WAIT).await;
    hub.send_to_agents(&disk_list("allowed"));
    let reply = reply_within(&mut hub, "disk.listed", WAIT).await.unwrap();
    assert_eq!(reply["id"], "allowed");
    running.stop().await;
}

// Faults: registering `power.action` does not add `"power"` to the heartbeat's
// `capabilities` list, `RequestContext.asset_id` does not reach the handler, or
// a token lacking the power capability drops `power.action` silently instead of
// sending Go's `power.result` refusal with `capability_denied`.
#[tokio::test]
async fn power_action_advertises_capability_checks_token_and_passes_asset_id() {
    let power_features = || {
        let mut features = Features::new();
        features.on_message_with_context(MSG_POWER_ACTION, |msg, ctx| {
            let reply = PowerResultData {
                request_id: msg.id.clone(),
                asset_id: ctx.asset_id.clone(),
                action: PowerAction::REBOOT,
                status: PowerResultStatus::ACCEPTED,
                ..PowerResultData::default()
            };
            Message::with_data(MSG_POWER_RESULT, &msg.id, &reply).ok()
        });
        features
    };
    let req = json!({
        "type": "power.action",
        "id": "pwr-1",
        "data": {"request_id": "pwr-1", "asset_id": "nas01", "action": "reboot"}
    });

    let mut hub = Hub::start(None).await;
    let denied_token = jwt(&json!({"capabilities": ["agent.inspect"]}));
    let (running, _dir) = agent_with(&hub, "pwr-deny", &denied_token, 20, power_features()).await;
    let hb = hub.wait_message("heartbeat", WAIT).await;
    assert_eq!(hb["data"]["capabilities"], json!(["power"]));
    hub.send_to_agents(&req);
    let reply = reply_within(&mut hub, "power.result", WAIT).await.unwrap();
    assert_eq!(reply["id"], "pwr-1");
    assert_eq!(reply["data"]["status"], "rejected");
    assert_eq!(reply["data"]["code"], "capability_denied");
    assert_eq!(reply["data"]["asset_id"], "nas01");
    assert_eq!(reply["data"]["action"], "reboot");
    running.stop().await;

    let mut hub = Hub::start(None).await;
    let allowed_token = jwt(&json!({"capabilities": ["agent.power"]}));
    let (running, _dir) = agent_with(&hub, "pwr-ok", &allowed_token, 20, power_features()).await;
    hub.wait_connected(WAIT).await;
    hub.send_to_agents(&req);
    let reply = reply_within(&mut hub, "power.result", WAIT).await.unwrap();
    assert_eq!(reply["data"]["status"], "accepted");
    assert_eq!(reply["data"]["asset_id"], "nas01");
    running.stop().await;
}

// Faults: `on_stream_message` cannot emit multiple reply frames, `on_ordered_message`
// reorders queued `file.write` frames or skips `before_enqueue`, `on_disconnect` does
// not run when the socket closes, or registering `file.*` fails to advertise `"files"`.
#[tokio::test]
async fn stream_ordered_and_disconnect_hooks_preserve_order_and_fire_on_close() {
    let mut hub = Hub::start(None).await;
    let disconnects = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen_order = Arc::new(Mutex::new(Vec::<String>::new()));

    let mut features = Features::new();
    features.on_stream_message(MSG_FILE_READ, |msg, _ctx, sink| {
        for (i, done) in [(0, false), (1, true)] {
            let chunk = FileDataPayload {
                request_id: msg.id.clone(),
                data: format!("c{i}"),
                offset: i,
                done,
                error: String::new(),
            };
            let _ = sink.send(&Message::with_data(MSG_FILE_DATA, &msg.id, &chunk).unwrap());
        }
    });
    let order = seen_order.clone();
    features.on_ordered_message(
        MSG_FILE_WRITE,
        8,
        Duration::from_secs(2),
        move |msg, _ctx, sink| {
            order.lock().unwrap().push(msg.id.clone());
            let ack = FileWrittenData {
                request_id: msg.id.clone(),
                bytes_written: 1,
                error: String::new(),
            };
            let _ = sink.send(&Message::with_data(MSG_FILE_WRITTEN, &msg.id, &ack).unwrap());
        },
        Some(Arc::new(|msg, _sink| msg.id != "drop-me")),
        None,
    );
    let dc = disconnects.clone();
    features.on_disconnect(move || {
        dc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });

    let (running, _dir) = agent_with(&hub, "stream-order", "agent-token", 8, features).await;
    let hb = hub.wait_message("heartbeat", WAIT).await;
    assert_eq!(hb["data"]["capabilities"], json!(["files"]));

    hub.send_to_agents(&json!({"type": "file.read", "id": "r1", "data": {"request_id": "r1"}}));
    let first = reply_within(&mut hub, "file.data", WAIT).await.unwrap();
    let second = reply_within(&mut hub, "file.data", WAIT).await.unwrap();
    assert_eq!(first["data"]["done"], false);
    assert_eq!(second["data"]["done"], true);

    for id in ["w1", "drop-me", "w2", "w3"] {
        hub.send_to_agents(&json!({"type": "file.write", "id": id, "data": {"request_id": id}}));
    }
    let mut acks = Vec::new();
    for _ in 0..3 {
        let ack = reply_within(&mut hub, "file.written", WAIT).await.unwrap();
        acks.push(ack["id"].as_str().unwrap().to_owned());
    }
    assert_eq!(acks, vec!["w1", "w2", "w3"]);
    assert_eq!(*seen_order.lock().unwrap(), vec!["w1", "w2", "w3"]);

    running.stop().await;
    assert!(disconnects.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

// Fault: `on_connect` does not run on authenticated WebSocket open, or does not
// receive device fingerprint / IntervalControl for `agent.settings.state`.
#[tokio::test]
async fn on_connect_fires_with_fingerprint_and_intervals() {
    let mut hub = Hub::start(None).await;
    let mut features = Features::new();
    features.on_connect(|ctx, sink| {
        assert!(!ctx.fingerprint.is_empty());
        assert!(ctx.intervals.is_some());
        let state = labtether_protocol::AgentSettingsStateData {
            revision: "boot".into(),
            values: std::collections::BTreeMap::new(),
            fingerprint: ctx.fingerprint.clone(),
            allow_remote_overrides: true,
            reported_at: "2026-12-12T00:00:00Z".into(),
        };
        let msg =
            Message::with_data(labtether_protocol::MSG_AGENT_SETTINGS_STATE, "", &state).unwrap();
        let _ = sink.send(&msg);
    });
    let (running, _dir) = agent_with(&hub, "connect-hook", "agent-token", 8, features).await;
    let state = reply_within(&mut hub, "agent.settings.state", WAIT)
        .await
        .unwrap();
    assert_eq!(state["data"]["revision"], "boot");
    assert!(
        state["data"]["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("LT-")
    );
    running.stop().await;
}
