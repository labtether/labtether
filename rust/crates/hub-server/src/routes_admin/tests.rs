use super::{AdminApiState, admin_router};
use labtether_hub_db::{HubStore, MemoryStore, StoredAsset, unix_now};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

async fn req(addr: SocketAddr, m: &str, p: &str, tok: &str, body: &str) -> (u16, Value) {
    let hdr = if tok.is_empty() {
        String::new()
    } else {
        format!("Authorization: Bearer {tok}\r\n")
    };
    let raw = format!(
        "{m} {p} HTTP/1.1\r\nHost: 127.0.0.1\r\n{hdr}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    tokio::task::spawn_blocking(move || {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).unwrap();
        let (h, rest) = buf.split_once("\r\n\r\n").unwrap();
        let st = h.split_whitespace().nth(1).unwrap().parse().unwrap();
        (st, serde_json::from_str(rest).unwrap_or(Value::Null))
    })
    .await
    .unwrap()
}

/// Risk: missing/bad auth, dropped records, missing audit rows, or broken log filtering.
#[tokio::test]
async fn auth_whoami_crud_audit_logs_and_health() {
    let store = Arc::new(MemoryStore::new());
    let asset = StoredAsset {
        asset_id: "node-01".into(),
        name: "nas01".into(),
        status: "online".into(),
        platform: "linux".into(),
        capabilities: vec![],
        last_seen_unix: unix_now(),
        ..StoredAsset::default()
    };
    store.upsert_asset(asset).await.unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    let (tx, rx) = oneshot::channel();
    let app = admin_router(AdminApiState::with_principal(
        store,
        "tok",
        "demo-admin",
        "admin",
    ));
    tokio::spawn(async move {
        let _ = axum::serve(l, app)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await;
    });
    let get = |p| req(a, "GET", p, "tok", "");
    let post = |p, b| req(a, "POST", p, "tok", b);
    assert_eq!(req(a, "GET", "/api/v2/whoami", "", "").await.0, 401);
    assert_eq!(req(a, "GET", "/api/v2/users", "bad", "").await.0, 401);
    let (st, w) = get("/api/v2/whoami").await;
    assert_eq!((st, w["user_id"].as_str()), (200, Some("demo-admin")));
    assert_eq!(
        post(
            "/api/v2/users",
            r#"{"username":"op1","role":"operator","password":"correct horse 42"}"#
        )
        .await
        .0,
        201
    );
    let (st, k) = post(
        "/api/v2/api-keys",
        r#"{"name":"ci","role":"viewer","scopes":["assets:read"]}"#,
    )
    .await;
    let del = format!("/api/v2/api-keys/{}", k["id"].as_str().unwrap());
    assert_eq!((st, req(a, "DELETE", &del, "tok", "").await.0), (201, 204));
    let (st, rule) = post(
        "/api/v2/alerts/rules",
        r#"{"name":"CPU","metric":"cpu","threshold":90}"#,
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(rule["status"], "enabled");
    assert_eq!(rule["kind"], "cpu");
    assert_eq!(rule["target_scope"], "fleet");
    assert_eq!(rule["updated_unix"], rule["created_unix"]);
    let sil = format!(r#"{{"matcher":"node-01","ends_unix":{}}}"#, unix_now() + 60);
    let (st, sil_resp) = post("/api/v2/alerts/silences", &sil).await;
    assert_eq!(st, 201);
    assert_eq!(sil_resp["matchers"]["asset_id"], "node-01");
    assert_eq!(
        post(
            "/api/v2/logs",
            r#"{"asset_id":"node-01","level":"error","message":"disk full"}"#
        )
        .await
        .0,
        201
    );
    assert_eq!(
        post(
            "/api/v2/logs",
            r#"{"asset_id":"node-02","level":"warning","message":"slow"}"#
        )
        .await
        .0,
        201
    );
    assert_eq!(
        get("/api/v2/logs?asset_id=node-01&level=error&limit=5")
            .await
            .1[0]["message"],
        "disk full"
    );
    assert_eq!(
        get("/api/v2/logs?level=warn&limit=1").await.1[0]["asset_id"],
        "node-02"
    );
    assert_eq!(
        get("/api/v2/audit?limit=10")
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        get("/api/v2/health/checks").await.1[0]["detail"],
        "1 devices"
    );
    let kv_sil = format!(
        r#"{{"matcher":"severity=critical","ends_unix":{}}}"#,
        unix_now() + 60
    );
    // Device alerts have no severity rule, so this silence would cover nothing.
    assert_eq!(post("/api/v2/alerts/silences", &kv_sil).await.0, 400);
    let _ = tx.send(());
}
