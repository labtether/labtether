//! Compose stacks go through the agent of a device.

use futures_util::SinkExt;
use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::device_enrollment::{Agent, come_back};
use crate::fake_engine::Engine;
use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const SHARED: &str = "shared-agent-token";
const STACKS: &str = "/api/v2/stacks";
const WEB: &str = "/api/v2/stacks/nas01/web";

async fn beat(hub: &TestHub, agent: &mut Agent, capabilities: Value) {
    let offers = !capabilities.as_array().expect("list").is_empty();
    let data = json!({"asset_id": "nas01", "type": "server", "name": "nas01", "source": "agent",
        "status": "online", "platform": "linux", "capabilities": capabilities});
    let frame = json!({"kind": "heartbeat", "data": data}).to_string();
    agent.socket.send(Message::text(frame)).await.expect("send");
    for _ in 0..200 {
        let (_, nodes) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/nodes", None).await;
        let is_known = nodes.as_array().is_some_and(|nodes| !nodes.is_empty());
        if is_known && hub.state.ws().agents().stack_devices().is_empty() != offers {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the heartbeat did not arrive");
}

/// Calls the Hub, answers its question to the agent, and returns that question.
async fn asked(
    hub: &TestHub,
    agent: &mut Agent,
    (method, path, body): (Method, &str, Value),
    reply: Value,
) -> (StatusCode, Value, Value) {
    let call = call(hub, HUB_TOKEN, method, path, Some(body));
    let answer = async {
        let frame = agent.next().await.expect("a question");
        assert_eq!(frame["kind"], "stack_request", "{frame}");
        let reply = json!({"kind": "stack_reply", "request_id": frame["request_id"],
            "reply": reply});
        let sent = agent.socket.send(Message::text(reply.to_string()));
        sent.await.expect("reply");
        frame["request"].clone()
    };
    let ((status, said), request) = tokio::join!(call, answer);
    (status, said, request)
}

/// Risk: the text of a stack, which can hold passwords, stays in the Hub or its audit log; a
/// failure of Compose counts as success; a stack is replaced that nobody meant; or the agent
/// cannot tell a `.env` that was not sent from one that was emptied.
#[tokio::test]
async fn the_agent_runs_compose_and_the_hub_keeps_no_text() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let mut agent = come_back(&hub, SHARED, "nas01").await;
    let text = "services: {db: {environment: {PASS: s3cret}}}";
    let body = json!({"text": text});

    // An agent that does not know the question would close the connection, so it gets none.
    beat(&hub, &mut agent, json!([])).await;
    let (status, refused) = call(&hub, HUB_TOKEN, Method::PUT, WEB, Some(body.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["error"], "Docker Compose does not run on nas01.");

    beat(&hub, &mut agent, json!(["stacks"])).await;
    let ran = |ok: bool, output: &str| json!({"answer": "ran", "ok": ok, "output": output});
    let put = |body: &Value| (Method::PUT, WEB, body.clone());
    let done = asked(&hub, &mut agent, put(&body), ran(true, "Started")).await;
    let (status, said, request) = done;
    assert_eq!((status, &said["ok"]), (StatusCode::OK, &json!(true)));
    let expected = json!({"ask": "deploy", "name": "web", "text": text, "replace": false});
    assert_eq!(request, expected);

    let exists = json!({"answer": "refused", "code": "exists",
        "message": "A stack named web already exists."});
    let (status, refused, _) = asked(&hub, &mut agent, put(&body), exists).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "stack_exists");

    let change = json!({"text": text, "replace": true, "version": "v1", "env": ""});
    let changed = json!({"answer": "refused", "code": "changed",
        "message": "The Compose file of web has changed since you opened it."});
    let (status, refused, request) = asked(&hub, &mut agent, put(&change), changed).await;
    assert_eq!(request["version"], "v1", "the agent compares it");
    assert_eq!(request["env"], "", "the agent empties it");
    assert_eq!(
        (status, &refused["code"]),
        (StatusCode::CONFLICT, &json!("changed"))
    );
    let failed = ran(false, "line 1: PASS: s3cret is wrong");
    let (status, said, _) = asked(&hub, &mut agent, put(&change), failed).await;
    assert_eq!((status, &said["ok"]), (StatusCode::OK, &json!(false)));

    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let entries = audit.as_array().expect("entries").iter();
    let of = |entry: &Value, field: &str| entry[field].as_str().map(str::to_owned);
    let stacks = entries.filter(|entry| entry["target"] == "web on nas01");
    let mut stacks: Vec<_> = stacks
        .map(|entry| (of(entry, "event_type"), of(entry, "decision")))
        .collect();
    stacks.sort();
    let some = |word: &str| Some(word.to_owned());
    // Asked while no Compose ran, refused as it existed, and the one that worked.
    let mut expected = vec![
        (some("stack.change"), some("failed")),
        (some("stack.change"), some("failed")),
        (some("stack.create"), some("applied")),
        (some("stack.create"), some("failed")),
        (some("stack.create"), some("failed")),
    ];
    expected.sort();
    assert_eq!(stacks, expected, "{audit}");
    assert!(!audit.to_string().contains("s3cret"), "{audit}");
}

/// Risk: a stack shows twice because both its agent and its Docker host list it, or one that
/// no agent runs is missing or can be changed.
#[tokio::test]
async fn a_stack_shows_once_with_the_device_that_runs_it() {
    let engine = Engine::default();
    let labels = |stack: &str| json!({"com.docker.compose.project": stack});
    let both = engine.add_running("web-app-1", "web:1", labels("web"));
    engine.add_running("media-app-1", "media:1", labels("media"));
    let docker = engine.start().await;
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let new = json!({"name": "docker01", "address": docker.address()});
    let path = "/api/v2/connectors/docker";
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, path, Some(new)).await;
    assert_eq!(status, StatusCode::CREATED);
    let mut agent = come_back(&hub, SHARED, "nas01").await;
    beat(&hub, &mut agent, json!(["stacks"])).await;

    let container = json!({"id": both, "name": "web-app-1", "image": "web:1",
        "state": "running", "status": "Up"});
    let reply = json!({"answer": "stacks", "stacks": [
        {"name": "web", "managed": true, "containers": [container]}]});
    let ask = (Method::GET, STACKS, Value::Null);
    let (status, list, _) = asked(&hub, &mut agent, ask, reply).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["devices"], json!([{"id": "nas01", "name": "nas01"}]));
    let stacks = list["stacks"].as_array().expect("stacks").iter();
    let stacks: Vec<_> = stacks
        .map(|it| {
            (
                it["name"].clone(),
                it["device_id"].clone(),
                it["host_name"].clone(),
            )
        })
        .collect();
    assert_eq!(
        stacks,
        [
            (json!("media"), Value::Null, json!("docker01")),
            (json!("web"), json!("nas01"), json!("nas01")),
        ]
    );
}
