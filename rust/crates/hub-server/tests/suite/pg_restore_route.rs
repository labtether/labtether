//! Restoring a backup through the API of a running Hub on PostgreSQL.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::header::AUTHORIZATION;
use http::{Method, StatusCode};
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_db::{InstanceLockError, PgInstanceLock, PostgresStore};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{WebSocketStream, client_async};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const PASSWORD: &str = "correct horse 42";

/// Every start has its own pool, because the Hub closes its pool after a restore.
async fn start(db: &TestPgDb) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(db.database_url()).await;
    TestHub::start_with_postgres(Arc::new(pg.expect("connect")), HUB_TOKEN, "shared").await
}

async fn add_user(hub: &TestHub, name: &str) -> Value {
    let body = json!({"username": name, "role": "operator", "password": PASSWORD});
    let (status, user) = call(hub, HUB_TOKEN, Method::POST, "/api/v2/users", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{user}");
    user
}

async fn names(hub: &TestHub) -> Vec<Value> {
    let (status, users) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/users", None).await;
    assert_eq!(status, StatusCode::OK, "{users}");
    let users = users.as_array().expect("list");
    users.iter().map(|user| user["username"].clone()).collect()
}

/// Risk: after a restore the Hub goes on with the accounts it had in memory, lets removed
/// people in, and overwrites what was restored.
#[tokio::test]
async fn a_restored_backup_counts_from_the_next_start_and_is_not_overwritten() {
    let Some(db) = TestPgDb::from_env("pg19_restore").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let hub = start(&db).await;
    let instance_lock = PgInstanceLock::try_acquire(db.database_url())
        .await
        .expect("acquire hub instance lock");
    hub.state.attach_instance_lock(instance_lock).await;
    assert!(matches!(
        PgInstanceLock::try_acquire(db.database_url()).await,
        Err(InstanceLockError::Busy)
    ));
    add_user(&hub, "alice").await;
    let export = "/api/v2/backup/export";
    let (status, backup) = call(&hub, HUB_TOKEN, Method::GET, export, None).await;
    assert_eq!(status, StatusCode::OK);
    let later = add_user(&hub, "bob").await;
    let login = json!({"username": "bob", "password": PASSWORD});
    let path = "/api/v2/auth/login";
    let (_, session) = call(&hub, "", Method::POST, path, Some(login.clone())).await;
    let session = session["token"].as_str().expect("session").to_owned();

    let restore = "/api/v2/backup/restore";
    let broken = Some(json!({"format_version": 99}));
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, restore, broken).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(names(&hub).await, ["alice", "bob"], "still works");

    let body = Some(backup.clone());
    let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, restore, body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["restart_required"], true);
    let told = tokio::time::timeout(Duration::from_secs(5), hub.state.restore_hold().restored());
    told.await.expect("the workers are told to stop");

    let disable = format!(
        "/api/v2/users/{}/disable",
        later["id"].as_str().expect("id")
    );
    for (token, method, path, body) in [
        (HUB_TOKEN, Method::GET, "/api/v2/users", None),
        (HUB_TOKEN, Method::POST, disable.as_str(), None),
        (HUB_TOKEN, Method::POST, restore, Some(backup)),
        (session.as_str(), Method::GET, "/api/v2/nodes", None),
        ("", Method::POST, path, Some(login)),
        ("shared", Method::GET, "/api/v2/agents/ws", None),
    ] {
        let (status, refused) = call(&hub, token, method, path, body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}: {refused}");
        assert_eq!(refused["code"], "restart_required");
        assert_eq!(
            refused["error"],
            "A backup was restored. Restart the Hub to use it."
        );
    }
    let (status, _) = call(&hub, "", Method::GET, "/healthz", None).await;
    assert_eq!(status, StatusCode::OK);
    // After a completed restore the Hub released its instance lock so a new Hub can start.
    let next_lock = PgInstanceLock::try_acquire(db.database_url())
        .await
        .expect("instance lock released after restore");
    next_lock.release().await;
    drop(hub);

    let hub = start(&db).await;
    assert_eq!(names(&hub).await, ["alice"]);
    let (status, _) = call(&hub, &session, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    assert!(audit.to_string().contains("backup.restore"));
    drop(hub);
    db.cleanup().await;
}

/// Connects nas01 and waits until the Hub knows it.
async fn agent(hub: &TestHub) -> WebSocketStream<TcpStream> {
    let beat = json!({"asset_id": "nas01", "type": "host", "name": "nas01", "source": "agent",
        "status": "online", "platform": "linux", "capabilities": []});
    let path = "/api/v2/agents/heartbeat";
    let (status, answer) = call(hub, "shared", Method::POST, path, Some(beat)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let url = format!("ws://{}/api/v2/agents/ws", hub.addr);
    let mut request = url.into_client_request().expect("request");
    let bearer = "Bearer shared".parse().expect("header");
    request.headers_mut().insert(AUTHORIZATION, bearer);
    let stream = TcpStream::connect(hub.addr).await.expect("tcp");
    let (mut socket, _) = client_async(request, stream).await.expect("upgrade");
    let register = json!({"kind": "register", "asset_id": "nas01", "platform": "linux"});
    let sent = socket.send(Message::text(register.to_string())).await;
    sent.expect("register");
    assert_eq!(frame(&mut socket).await["kind"], "registered");
    socket
}

async fn frame(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let next = tokio::time::timeout(Duration::from_secs(5), socket.next()).await;
    let message = next.expect("in time").expect("open").expect("frame");
    serde_json::from_str(message.to_text().expect("text")).expect("json")
}

/// Risk: a run that ends while a backup loads saves its schedule as it was before, over the
/// restored one. Or the restore waits for a run that goes on, and never ends.
#[tokio::test]
async fn a_run_during_a_restore_writes_nothing_and_does_not_hold_it_up() {
    let Some(db) = TestPgDb::from_env("pg19_restore_run").await.expect("db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let schedules = "/api/v2/schedules";
    for ends_meanwhile in [true, false] {
        let hub = start(&db).await;
        let mut agent = agent(&hub).await;
        let body = json!({"name": "Nightly", "cron_expr": "0 3 1 1 *", "command": "uptime",
            "targets": ["nas01"], "enabled": false});
        let (status, made) = call(&hub, HUB_TOKEN, Method::POST, schedules, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["id"].as_str().expect("id").to_owned();
        let export = "/api/v2/backup/export";
        let (_, mut backup) = call(&hub, HUB_TOKEN, Method::GET, export, None).await;
        let rows = backup["tables"]["schedules"].as_array_mut().expect("rows");
        for row in rows {
            row["command"] = json!("df -h");
        }

        // The restore cannot replace the schedules while somebody else holds them.
        let mut other = db.pool().begin().await.expect("begin");
        let lock = sqlx::query("LOCK TABLE schedules IN SHARE MODE");
        lock.execute(&mut *other).await.expect("lock");
        let run = format!("{schedules}/{id}/run");
        let run = call(&hub, HUB_TOKEN, Method::POST, &run, Some(json!({})));
        let restore = "/api/v2/backup/restore";
        let story = async {
            let asked = frame(&mut agent).await;
            let restore = call(&hub, HUB_TOKEN, Method::POST, restore, Some(backup));
            let rest = async {
                let waits = "SELECT count(*) FROM pg_locks l JOIN pg_database d \
                     ON d.oid = l.database \
                     WHERE d.datname = current_database() AND NOT l.granted";
                let mut waiting = 0_i64;
                while waiting == 0 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let count = sqlx::query_scalar(waits).fetch_one(db.pool()).await;
                    waiting = count.expect("locks");
                }
                if ends_meanwhile {
                    let reply = json!({"kind": "reply", "request_id": asked["request_id"],
                        "reply": {"status": "ok", "output": "", "exit_code": 0}});
                    let sent = agent.send(Message::text(reply.to_string())).await;
                    sent.expect("reply");
                    // Time for the run to reach the point where it saves its result.
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                other.rollback().await.expect("unlock");
            };
            tokio::join!(restore, rest).0
        };
        let both = async { tokio::join!(run, story) };
        let both = tokio::time::timeout(Duration::from_secs(12), both).await;
        let (_, (status, answer)) = both.expect("neither waits for the other");
        assert_eq!(status, StatusCode::OK, "{answer}");

        let saved: Vec<(String, Option<i64>)> =
            sqlx::query_as("SELECT command, last_run_unix FROM schedules")
                .fetch_all(db.pool())
                .await
                .expect("schedules");
        assert!(!saved.is_empty());
        for row in saved {
            assert_eq!(row, ("df -h".to_owned(), None), "as in the backup");
        }
        let last: String = sqlx::query_scalar("SELECT action FROM audit_chain ORDER BY seq DESC")
            .fetch_one(db.pool())
            .await
            .expect("audit");
        assert_eq!(last, "backup.restore");
        drop(hub);
    }
    db.cleanup().await;
}

/// Risk: the app says "signed out", but the session is still valid in the database and
/// works again after a restart.
#[tokio::test]
async fn a_sign_out_that_was_not_saved_is_not_reported_as_done() {
    let Some(db) = TestPgDb::from_env("pg19_signout").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let hub = start(&db).await;
    add_user(&hub, "alice").await;
    let login = json!({"username": "alice", "password": PASSWORD});
    let path = "/api/v2/auth/login";
    let mut sessions = Vec::new();
    for _ in 0..2 {
        let (_, session) = call(&hub, "", Method::POST, path, Some(login.clone())).await;
        sessions.push(session["token"].as_str().expect("session").to_owned());
    }
    let logout = "/api/v2/auth/logout";
    let (status, _) = call(&hub, &sessions[0], Method::POST, logout, None).await;
    assert_eq!(status, StatusCode::OK);

    let pool = hub.state.pg_repos().expect("postgres").pool().clone();
    pool.close().await;
    let (status, refused) = call(&hub, &sessions[1], Method::POST, logout, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
    let me = "/api/v2/auth/me";
    let (status, _) = call(&hub, &sessions[1], Method::GET, me, None).await;
    assert_eq!(status, StatusCode::OK, "it can be tried again");
    drop(hub);

    let hub = start(&db).await;
    for (session, expected) in sessions.iter().zip([401, 200]) {
        let (status, _) = call(&hub, session, Method::GET, me, None).await;
        assert_eq!(status.as_u16(), expected);
    }
    drop(hub);
    db.cleanup().await;
}
