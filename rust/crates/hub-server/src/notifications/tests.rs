use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use labtether_client_core::notifications::{
    ChannelDraft, ChannelKind, ChannelSettings, MailSecurity,
};
use labtether_hub_core::notifications::PhonePreferences;
use labtether_hub_db::{StoredAlert, StoredAsset, unix_now};
use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinSet;

use super::*;
use crate::{AppState, serve_pq_tls};

/// A server that keeps what it got.
#[derive(Default)]
struct Server {
    is_down: AtomicBool,
    got: Mutex<Vec<Value>>,
}

impl Server {
    fn take(&self) -> Vec<Value> {
        std::mem::take(&mut *self.got.lock().unwrap())
    }
}

async fn ntfy(State(server): State<Arc<Server>>, Json(body): Json<Value>) -> (StatusCode, String) {
    if server.is_down.load(Ordering::Relaxed) {
        return (StatusCode::BAD_GATEWAY, String::new());
    }
    server.got.lock().unwrap().push(body);
    (StatusCode::OK, json!({"event": "message"}).to_string())
}

async fn send(notifications: &Notifications, now: i64) {
    let mut sends = JoinSet::new();
    notifications.look(now).await;
    notifications.send_due(now, &mut sends).await;
    while let Some(sent) = sends.join_next().await {
        sent.expect("no panic");
    }
}

/// Risk: an alert is never sent, an outage of the server loses it or sends it twice, or the
/// page says that a channel works while nothing arrives.
#[tokio::test]
async fn an_alert_reaches_the_server_once_after_an_outage() {
    let server = Arc::new(Server::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route("/", post(ntfy));
    let app = app.with_state(Arc::clone(&server));
    tokio::spawn(async move { axum::serve(listener, app).await });

    let state = AppState::with_tokens("", "");
    let notifications = state.notifications();
    let draft = ChannelDraft {
        name: "Phone of the house".to_owned(),
        kind: ChannelKind::Ntfy,
        settings: ChannelSettings {
            server: address,
            topic: "homelab".to_owned(),
            ..ChannelSettings::default()
        },
        ..ChannelDraft::default()
    };
    let added = notifications.add(draft, "admin".to_owned()).await;
    let id = added.expect("channel").id;

    let now = unix_now();
    let asset = StoredAsset {
        asset_id: "nas01".to_owned(),
        last_seen_unix: now - 90,
        ..StoredAsset::default()
    };
    state.store().upsert_asset(asset).await.unwrap();
    let mut alert = StoredAlert {
        asset_id: "nas01".to_owned(),
        summary: "Offline, no heartbeat for 2 minutes".to_owned(),
        active: true,
        started_unix: Some(now),
        updated_unix: now,
        ..StoredAlert::default()
    };
    state.store().upsert_alert(alert.clone()).await.unwrap();

    server.is_down.store(true, Ordering::Relaxed);
    send(notifications, now).await;
    send(notifications, now + 30).await;
    let seen = notifications.overview();
    let problem = seen.channels[0].problem.as_ref().expect("problem");
    assert_eq!(problem.error, "127.0.0.1 had a server error.");
    assert!(problem.next_try_unix.is_some());
    assert_eq!(seen.deliveries[0].status, WAITING);

    server.is_down.store(false, Ordering::Relaxed);
    send(notifications, now + 90).await;
    send(notifications, now + 180).await;
    let got = server.take();
    assert_eq!(got.len(), 1, "{got:?}");
    let words = got[0]["message"].as_str().unwrap_or_default();
    assert!(words.starts_with("nas01 is offline since "), "{words}");
    let seen = notifications.overview();
    assert_eq!(seen.channels[0].problem, None);
    assert!(seen.channels[0].last_sent_unix.is_some());
    assert_eq!(seen.deliveries.len(), 1);
    assert_eq!(seen.deliveries[0].status, SENT);
    assert_eq!(seen.deliveries[0].attempts, 2);

    // Turned off, it stays quiet, and what ended meanwhile is no news when it is on again.
    notifications
        .set_enabled(&id, false, "admin")
        .await
        .unwrap();
    alert.active = false;
    alert.resolved_unix = Some(now + 200);
    state.store().upsert_alert(alert).await.unwrap();
    send(notifications, now + 200).await;
    notifications.set_enabled(&id, true, "admin").await.unwrap();
    send(notifications, now + 300).await;
    send(notifications, now + 400).await;
    assert!(server.take().is_empty());
}

/// Answers like the push relay. The first letter of the registration says how.
async fn relay(State(server): State<Arc<Server>>, Json(body): Json<Value>) -> (StatusCode, String) {
    let id = body["registration_id"].as_str().unwrap_or_default();
    let answer = match id.chars().next() {
        Some('G') => (StatusCode::GONE, json!({"error": "unregistered"})),
        Some('W') => (StatusCode::NOT_FOUND, Value::Null),
        _ => (StatusCode::OK, json!({"ok": true, "apns_id": null})),
    };
    server.got.lock().unwrap().push(body);
    (answer.0, answer.1.to_string())
}

/// Risk: a push lacks what the relay asks for, so no iPhone ever gets one. A dead phone is
/// tried forever, a wrong relay address removes every phone, or a person who lost their
/// account still gets alerts.
#[tokio::test]
async fn phones_get_a_push_and_only_dead_ones_are_removed() {
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let names = CertificateParams::new(vec!["127.0.0.1".to_owned()]).unwrap();
    let cert = names.signed_by(&key, &ca).unwrap();
    let certs = load_pem_certs(cert.pem().as_bytes()).unwrap();
    let key = load_pem_private_key(key.serialize_pem().as_bytes()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("https://{}", listener.local_addr().unwrap());
    let server = Arc::new(Server::default());
    let app = Router::new().route("/v1/push", post(relay));
    let app = app.with_state(Arc::clone(&server));
    let never = std::future::pending();
    tokio::spawn(serve_pq_tls(listener, app, certs, key, true, never));

    let state = AppState::with_tokens("", "");
    let forwarder = PushRelayForwarder::new(&address, true, Some(&ca.pem())).unwrap();
    let notifications = Notifications::new(Parts {
        relay: Some(Arc::new(forwarder)),
        ..state.notifications().parts().clone()
    });
    let phone = |device: &str, relay: char, user: &str| SavedPhone {
        device_id: device.to_owned(),
        user_id: user.to_owned(),
        environment: "production".to_owned(),
        time_zone: "Australia/Sydney".to_owned(),
        preferences: PhonePreferences::default(),
        relay_id: relay.to_string().repeat(43),
        created_unix: 0,
    };
    let hub = crate::access::HUB_TOKEN_NAME;
    for phone in [
        phone("iphone-1", 'A', hub),
        phone("iphone-2", 'G', hub),
        phone("iphone-3", 'B', "somebody-who-left"),
    ] {
        notifications
            .sign_up(phone, "admin".to_owned())
            .await
            .unwrap();
    }
    let channels = notifications.overview().channels;
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0].kind, ChannelKind::Phone);

    let test = notifications.test(Some(&channels[0].id), None, "admin");
    let test = test.await.unwrap();
    assert!(test.ok, "{test:?}");
    let mut got = server.take();
    got.sort_by_key(|push| push["registration_id"].to_string());
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0]["push_type"], "alert");
    assert_eq!(got[0]["priority"], 10);
    let shown = &got[0]["payload"]["aps"]["alert"]["body"];
    assert_eq!(shown, "Test from LabTether");
    assert_eq!(notifications.owner_of("iphone-2"), None);

    let wrong = phone("iphone-1", 'W', hub);
    notifications
        .sign_up(wrong, "admin".to_owned())
        .await
        .unwrap();
    let test = notifications.test(Some(&channels[0].id), None, "admin");
    assert!(!test.await.unwrap().ok);
    assert!(notifications.owner_of("iphone-1").is_some());
}

/// Risk: somebody between the Hub and the mail server takes STARTTLS out of the greeting and
/// reads the password.
#[tokio::test]
async fn no_password_goes_to_a_mail_server_without_encryption() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let heard = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        stream.write_all(b"220 mail01 ESMTP\r\n").await.unwrap();
        let mut heard = Vec::new();
        let mut line = String::new();
        while stream.read_line(&mut line).await.is_ok_and(|read| read > 0) {
            heard.push(std::mem::take(&mut line));
            let answer = b"250-mail01\r\n250 AUTH PLAIN LOGIN\r\n";
            stream.write_all(answer).await.unwrap();
        }
        heard
    });
    let draft = ChannelDraft {
        name: "Mail".to_owned(),
        kind: ChannelKind::Email,
        settings: ChannelSettings {
            server: "127.0.0.1".to_owned(),
            port: Some(port),
            security: Some(MailSecurity::Starttls),
            username: "hub".to_owned(),
            from: "hub@example.com".to_owned(),
            to: vec!["user@example.com".to_owned()],
            ..ChannelSettings::default()
        },
        secret: Some("app-password".to_owned()),
        ..ChannelDraft::default()
    };
    let state = AppState::with_tokens("", "");
    let test = state.notifications().test(None, Some(draft), "admin").await;
    let test = test.unwrap();
    assert!(!test.ok);
    let error = test.error.unwrap_or_default();
    assert!(error.contains("does not offer STARTTLS"), "{error}");
    let heard = heard.await.unwrap();
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(heard[0].starts_with("EHLO "));
}

/// Risk: health check alerts appear in `/api/v2/alerts` but never reach notification channels.
#[tokio::test]
async fn failed_health_check_alert_reaches_notification_channel_and_recovers() {
    use crate::routes_v2_compat::CheckResult;
    use labtether_client_core::endpoints::HealthCheckSummary;

    let server = Arc::new(Server::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/", post(ntfy))
        .with_state(Arc::clone(&server));
    tokio::spawn(async move { axum::serve(listener, app).await });

    let state = AppState::with_tokens("", "");
    let notifications = state.notifications();
    let draft = ChannelDraft {
        name: "Ops".to_owned(),
        kind: ChannelKind::Ntfy,
        settings: ChannelSettings {
            server: address,
            topic: "checks".to_owned(),
            ..ChannelSettings::default()
        },
        ..ChannelDraft::default()
    };
    notifications.add(draft, "admin".to_owned()).await.unwrap();

    let check = HealthCheckSummary {
        id: "chk-1".to_owned(),
        name: "Router web".to_owned(),
        check_type: "http".to_owned(),
        target: "http://192.0.2.5/".to_owned(),
        interval_seconds: 60,
        enabled: true,
        last_status: None,
        last_run_unix: None,
    };
    state.v2_compat().set_synthetic_checks(vec![check.clone()]);

    let now = unix_now();
    for offset in [0, 60] {
        state
            .v2_compat()
            .save_check_result(
                &check,
                CheckResult {
                    up: false,
                    latency_ms: None,
                    error: Some("No answer from 192.0.2.5.".to_owned()),
                    checked_unix: now + offset,
                },
            )
            .await
            .unwrap();
    }

    send(notifications, now + 60).await;
    send(notifications, now + 90).await;
    let opened = server.take();
    assert_eq!(opened.len(), 1, "{opened:?}");
    let text = opened[0]["message"].as_str().unwrap_or_default();
    assert!(text.contains("Router web"), "{text}");
    assert!(text.contains("Health check failed"), "{text}");

    state
        .v2_compat()
        .save_check_result(
            &check,
            CheckResult {
                up: true,
                latency_ms: Some(12),
                error: None,
                checked_unix: now + 180,
            },
        )
        .await
        .unwrap();
    send(notifications, now + 180).await;
    send(notifications, now + 210).await;
    let recovered = server.take();
    assert_eq!(recovered.len(), 1, "{recovered:?}");
    let text = recovered[0]["message"].as_str().unwrap_or_default();
    assert!(text.contains("Router web recovered"), "{text}");
}
