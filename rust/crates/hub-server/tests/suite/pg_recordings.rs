//! Recordings of sessions on PostgreSQL.

use std::sync::Arc;
use std::time::Duration;

use http::{Method, StatusCode};
use labtether_client_core::HubClient;
use labtether_client_core::recordings::{Recorded, RecordingEvent, RecordingList, RecordingRecord};
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_db::{PostgresStore, unix_now};
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use labtether_hub_server::recordings::{Recorder, RecordingKind};
use serde_json::{Value, json};
use sqlx::Row;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const RECORDINGS: &str = "/api/v2/recordings";
const PASSWORD: &str = "correct horse 42";
const DAY: i64 = 24 * 60 * 60;

async fn database(name: &str) -> Option<TestPgDb> {
    let db = TestPgDb::from_env(name).await.expect("test db");
    if db.is_none() {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
    }
    db
}

async fn start(db: &TestPgDb) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(db.database_url()).await;
    TestHub::start_with_postgres(Arc::new(pg.expect("connect")), HUB_TOKEN, "shared").await
}

async fn turn_on(hub: &TestHub) -> (StatusCode, Value) {
    let path = "/api/v2/settings/recordings.enabled";
    let on = json!({"value": {"type": "boolean", "value": true}});
    call(hub, HUB_TOKEN, Method::PATCH, path, Some(on)).await
}

async fn record(hub: &TestHub) -> Option<Recorder> {
    let recordings = hub.state.recordings();
    recordings
        .start(RecordingKind::Terminal, "nas01", "alice")
        .await
}

/// The list, when it shows `count` recordings that have ended.
async fn ended(hub: &TestHub, count: usize) -> Vec<RecordingRecord> {
    for _ in 0..100 {
        let (status, list) = call(hub, HUB_TOKEN, Method::GET, RECORDINGS, None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let list: RecordingList = serde_json::from_value(list).expect("list");
        let over = |recording: &RecordingRecord| !recording.end.is_empty();
        if list.recordings.len() == count && list.recordings.iter().all(over) {
            return list.recordings;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("there are not {count} recordings that have ended");
}

async fn sign_in(hub: &TestHub, name: &str, role: &str) -> String {
    let body = json!({"username": name, "role": role, "password": PASSWORD});
    let (status, user) = call(hub, HUB_TOKEN, Method::POST, "/api/v2/users", Some(body)).await;
    assert!(status.is_success(), "{user}");
    let body = json!({"username": name, "password": PASSWORD});
    let (_, session) = call(hub, "", Method::POST, "/api/v2/auth/login", Some(body)).await;
    session["token"].as_str().expect("token").to_owned()
}

/// Risk: a session is recorded that no admin wanted recorded, an operator reads what an admin
/// typed out on a screen, or the database shows it in plain text.
#[tokio::test]
async fn only_an_admin_turns_recording_on_and_watches_it_and_the_log_says_who() {
    let Some(db) = database("pg19_recordings").await else {
        return;
    };
    let hub = start(&db).await;
    assert!(record(&hub).await.is_none(), "it is off at first");
    hub.state.key().set(DataKey::Missing);
    let (status, refusal) = turn_on(&hub).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    drop(hub);

    let hub = start(&db).await;
    assert_eq!(turn_on(&hub).await.0, StatusCode::OK);
    let mut recorder = record(&hub).await.expect("it is on");
    recorder.size(132, 43);
    let secret = b"the password is hunter2\r\n\x1b[0m\0\xff".to_vec();
    recorder.output(&secret);
    // Longer than one part and than one answer.
    let long: Vec<u8> = (0..1_500_000_u32).map(|at| (at % 251) as u8).collect();
    for bytes in long.chunks(100_000) {
        recorder.output(bytes);
    }
    drop(recorder);
    let recording = ended(&hub, 1).await.remove(0);
    let shown = (recording.asset_id.as_str(), recording.actor.as_str());
    assert_eq!(shown, ("nas01", "alice"));
    assert_eq!(recording.end, "finished");

    let operator = sign_in(&hub, "bob", "operator").await;
    let events = format!("{RECORDINGS}/{}/events", recording.id);
    for path in [RECORDINGS, &events] {
        let (status, _) = call(&hub, &operator, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }

    let admin = sign_in(&hub, "carol", "admin").await;
    let client = HubClient::new(&format!("http://{}", hub.addr), Some(admin)).expect("client");
    let (mut read, mut from) = (Vec::<RecordingEvent>::new(), Some(0));
    while let Some(part) = from {
        let answer = client.read_recording(&recording.id, part).await;
        let answer = answer.expect("part");
        read.extend(answer.events);
        from = answer.next;
    }
    let size = Recorded::Size {
        columns: 132,
        rows: 43,
    };
    assert_eq!(read[0].what, size);
    let output = read.iter().filter_map(|event| match &event.what {
        Recorded::Output(bytes) => Some(bytes.as_slice()),
        Recorded::Size { .. } => None,
    });
    assert!(output.collect::<Vec<_>>().concat() == [secret, long].concat());

    let rows = sqlx::query("SELECT sealed FROM session_recording_parts");
    let rows = rows.fetch_all(db.pool()).await.expect("parts");
    for row in rows {
        let sealed: Vec<u8> = row.get(0);
        assert!(!sealed.windows(7).any(|part| part == b"hunter2"));
    }

    client.delete_recording(&recording.id).await.expect("gone");
    let audit = "/api/v2/audit?limit=20";
    let (_, log) = call(&hub, HUB_TOKEN, Method::GET, audit, None).await;
    let by_carol = |action: &str| {
        let entries = log.as_array().expect("entries").iter();
        let hers = entries.filter(|it| it["event_type"] == action && it["actor_id"] == "carol");
        hers.count()
    };
    assert_eq!(by_carol("recording.watch"), 1, "one line for all parts");
    assert_eq!(by_carol("recording.delete"), 1);
    drop(hub);
    db.cleanup().await;
}

/// Risk: recordings fill the disk or stay for ever, or one that a stopped Hub left open can
/// never be deleted, or nobody can see later that the Hub deleted one.
#[tokio::test]
async fn old_and_large_recordings_go_and_a_restart_closes_open_ones() {
    let Some(db) = database("pg19_recording_limits").await else {
        return;
    };
    let hub = start(&db).await;
    turn_on(&hub).await;
    for _ in 0..2 {
        record(&hub).await.expect("on").output(b"uptime");
    }
    ended(&hub, 2).await;
    // One is a month old, and the other as large as all of them may be together.
    let change = "UPDATE session_recordings SET started_unix = $1, bytes = $2 \
        WHERE id = (SELECT id FROM session_recordings ORDER BY started_unix DESC, id LIMIT 1)";
    for (started, bytes) in [
        (unix_now() - 31 * DAY, 10),
        (unix_now() - DAY, 5_120_i64 << 20),
    ] {
        let change = sqlx::query(change).bind(started).bind(bytes);
        change.execute(db.pool()).await.expect("change");
    }
    let recordings = hub.state.recordings();
    recordings.tidy(unix_now()).await.expect("tidy");
    assert_eq!(ended(&hub, 1).await[0].bytes, 5_120 << 20);
    let mut open = record(&hub).await.expect("on");
    open.output(b"df -h");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (_, list) = call(&hub, HUB_TOKEN, Method::GET, RECORDINGS, None).await;
    let left = list["recordings"].as_array().expect("recordings");
    assert_eq!(left.len(), 1, "the large one made room: {list}");
    let path = format!("{RECORDINGS}/{}", left[0]["id"].as_str().expect("id"));
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "it goes on");

    // Another Hub starts while the first one never closed its recording.
    let hub = start(&db).await;
    assert_eq!(ended(&hub, 1).await[0].end, "hub_stopped");
    let (_, log) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let entries = log.as_array().expect("entries").iter();
    let gone = entries.filter(|it| it["event_type"] == "recording.expire");
    let why: Vec<_> = gone.map(|it| (&it["actor_id"], &it["summary"])).collect();
    let system = &json!("system");
    let (old, large) = (&json!("after 30 days"), &json!("to make room"));
    assert_eq!(why, [(system, large), (system, old)]);
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    drop((open, hub));
    db.cleanup().await;
}
