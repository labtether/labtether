//! Subscribes to [`crate::incidents::Incidents`] news and forwards Live Activity
//! updates/ends to registered iOS ActivityKit targets through the push relay.

use labtether_hub_core::incidents::Incident;
use labtether_hub_db::unix_now;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::incidents::{IncidentChange, IncidentNews};

use super::ParityApiState;
use super::live_activities_pg::delete_live_activity_row;
use super::push::{Push, PushRelayOutcome, PushType};

/// Seconds between Unix epoch (1970-01-01) and Apple's reference date (2001-01-01).
/// Swift's default `JSONDecoder` decodes `Date` fields in ActivityKit `content-state`
/// relative to this reference date.
const APPLE_REFERENCE_EPOCH_OFFSET: i64 = 978_307_200;
/// Keep a resolved incident Live Activity visible on the lock screen for 5 minutes.
const RESOLVED_DISMISSAL_DELAY_SECS: i64 = 300;

/// Spawns the Live Activity incident subscriber until `shutdown` signals `true` or closes.
pub(crate) fn spawn(
    parity: ParityApiState,
    mut news: broadcast::Receiver<IncidentNews>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        if *shutdown.borrow() {
            return;
        }
        loop {
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                received = news.recv() => match received {
                    Ok(item) => {
                        if parity.has_live_activities_for(&item.incident.id) {
                            let end = item.change == IncidentChange::Resolved
                                || item.incident.is_resolved();
                            let _ = parity
                                .forward_incident_live_activity(&item.incident, end, unix_now())
                                .await;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

/// Builds an APNs ActivityKit payload matching iOS `IncidentLiveActivityAttributes.ContentState`.
pub(crate) fn build_incident_payload(
    incident: &Incident,
    end: bool,
    show_full_details: bool,
    now_unix: i64,
) -> Value {
    let summary = if show_full_details && !incident.summary.trim().is_empty() {
        Value::String(incident.summary.clone())
    } else {
        Value::Null
    };
    let assignee = if show_full_details && !incident.owner.trim().is_empty() {
        Value::String(incident.owner.clone())
    } else {
        Value::Null
    };
    let title = if show_full_details {
        incident.title.clone()
    } else {
        format!("{} incident", incident.severity.as_str())
    };
    let content_state = json!({
        "title": title,
        "summary": summary,
        "status": incident.status.as_str(),
        "severity": incident.severity.as_str(),
        "assignee": assignee,
        "startedAt": apple_reference_secs(incident.opened_unix),
        "updatedAt": apple_reference_secs(incident.updated_unix.max(incident.opened_unix)),
        "showFullDetails": show_full_details,
    });
    let mut aps = json!({
        "timestamp": now_unix,
        "event": if end { "end" } else { "update" },
        "content-state": content_state,
    });
    if end {
        aps["dismissal-date"] = json!(now_unix.saturating_add(RESOLVED_DISMISSAL_DELAY_SECS));
    }
    json!({ "aps": aps })
}

fn apple_reference_secs(unix_secs: i64) -> i64 {
    unix_secs.saturating_sub(APPLE_REFERENCE_EPOCH_OFFSET)
}

impl ParityApiState {
    /// Spawns the background subscriber that forwards incident changes to registered iOS
    /// Live Activities through the push relay.
    pub(crate) fn spawn_live_activities(
        &self,
        news: broadcast::Receiver<IncidentNews>,
        shutdown: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        spawn(self.clone(), news, shutdown)
    }

    /// Returns `true` when at least one non-expired registration watches `incident_id`.
    pub(crate) fn has_live_activities_for(&self, incident_id: &str) -> bool {
        let now = unix_now();
        self.read_records(|r| {
            r.live_activities
                .iter()
                .any(|((inc, _), item)| inc == incident_id && item.expires_unix > now)
        })
    }

    /// Sends per-registration Live Activity state updates (respecting `show_full_details`)
    /// and prunes any `404`/`410` targets from memory and PostgreSQL.
    pub(crate) async fn forward_incident_live_activity(
        &self,
        incident: &Incident,
        end: bool,
        now_unix: i64,
    ) -> Vec<PushRelayOutcome> {
        let relay = self
            .read_records(|r| r.live_activity_relay_override.clone())
            .or_else(|| self.push_relay.clone());
        let Some(relay) = relay else {
            return Vec::new();
        };
        let targets: Vec<((String, String), String, bool)> = self.read_records(|r| {
            r.live_activities
                .iter()
                .filter(|((inc, _), item)| inc == &incident.id && item.expires_unix > now_unix)
                .filter_map(|(key, item)| {
                    item.relay_registration_id
                        .as_ref()
                        .map(|id| (key.clone(), id.clone(), item.show_full_details))
                })
                .collect()
        });
        let mut outcomes = Vec::with_capacity(targets.len());
        let mut to_prune = Vec::new();
        for (key, relay_id, show_full_details) in targets {
            let payload = build_incident_payload(incident, end, show_full_details, now_unix);
            let outcome = relay
                .send_push(&Push {
                    registration_id: &relay_id,
                    push_type: PushType::LiveActivity,
                    collapse_id: None,
                    expires_unix: None,
                    payload: &payload,
                })
                .await;
            if outcome.unregistered || matches!(outcome.status_code, Some(404 | 410)) {
                to_prune.push(key);
            }
            outcomes.push(outcome);
        }
        if !to_prune.is_empty() {
            for (inc, act) in &to_prune {
                if let Err(err) = delete_live_activity_row(self.pg.as_deref(), inc, act).await {
                    eprintln!(
                        "labtether-hub: could not prune stale live activity ({inc}/{act}): {}",
                        err.message()
                    );
                }
            }
            self.write_records(|r| {
                for key in to_prune {
                    r.live_activities.remove(&key);
                }
            });
        }
        outcomes
    }
}

#[cfg(test)]
mod tests {
    use labtether_hub_core::incidents::{Incident, IncidentStatus, Review, Severity, Source};

    use super::{APPLE_REFERENCE_EPOCH_OFFSET, build_incident_payload};

    fn sample_incident(status: IncidentStatus) -> Incident {
        Incident {
            id: "inc-42".to_owned(),
            title: "nas01 offline".to_owned(),
            hub_title: true,
            summary: "No heartbeat for 3 minutes".to_owned(),
            status,
            severity: Severity::Critical,
            source: Source::Alerts,
            devices: vec!["nas01".to_owned()],
            owner: "alex".to_owned(),
            created_by: String::new(),
            opened_unix: 1_750_000_000,
            updated_unix: 1_750_000_120,
            resolved_unix: (status == IncidentStatus::Resolved).then_some(1_750_000_120),
            resolved_by: String::new(),
            alerts: Vec::new(),
            log: Vec::new(),
            review: Review::default(),
            revision: 1,
        }
    }

    /// Risk: Live Activity payloads break iOS ActivityKit decoding or leak summary/owner
    /// onto a locked screen when `show_full_details` is false.
    #[test]
    fn payload_matches_activity_kit_schema_and_respects_privacy() {
        let open = sample_incident(IncidentStatus::Investigating);
        let full = build_incident_payload(&open, false, true, 1_750_000_125);
        assert_eq!(full["aps"]["event"], "update");
        assert_eq!(full["aps"]["timestamp"], 1_750_000_125);
        assert!(full["aps"].get("dismissal-date").is_none());
        let state = &full["aps"]["content-state"];
        assert_eq!(state["title"], "nas01 offline");
        assert_eq!(state["summary"], "No heartbeat for 3 minutes");
        assert_eq!(state["assignee"], "alex");
        assert_eq!(state["status"], "investigating");
        assert_eq!(state["severity"], "critical");
        assert_eq!(state["showFullDetails"], true);
        assert_eq!(
            state["startedAt"],
            1_750_000_000 - APPLE_REFERENCE_EPOCH_OFFSET
        );
        assert_eq!(
            state["updatedAt"],
            1_750_000_120 - APPLE_REFERENCE_EPOCH_OFFSET
        );

        let redacted = build_incident_payload(&open, false, false, 1_750_000_125);
        assert_eq!(
            redacted["aps"]["content-state"]["title"],
            "critical incident"
        );
        assert!(redacted["aps"]["content-state"]["summary"].is_null());
        assert!(redacted["aps"]["content-state"]["assignee"].is_null());
        assert_eq!(redacted["aps"]["content-state"]["showFullDetails"], false);

        let closed = sample_incident(IncidentStatus::Resolved);
        let ended = build_incident_payload(&closed, true, true, 1_750_000_200);
        assert_eq!(ended["aps"]["event"], "end");
        assert_eq!(ended["aps"]["dismissal-date"], 1_750_000_500);
    }

    /// Risk: incident changes are never delivered to registered Live Activities,
    /// or `410` responses leave stale registrations behind forever.
    #[tokio::test]
    async fn subscriber_forwards_incident_updates_ends_and_prunes_410() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        use axum::http::StatusCode;
        use axum::routing::post;
        use axum::{Json, Router};
        use labtether_hub_core::TokenRegistry;
        use labtether_hub_db::{MemoryStore, unix_now};
        use serde_json::{Value, json};
        use tokio::net::TcpListener;
        use tokio::sync::{broadcast, oneshot, watch};

        use super::super::push::StoredLiveActivity;
        use super::super::{ParityApiState, PushRelayForwarder};
        use crate::incidents::{IncidentChange, IncidentNews};
        use crate::routes_connectors::ConnectorsApiState;
        use crate::routes_v2_compat::V2CompatState;
        use crate::tls::serve_pq_tls;
        use crate::ws_broker::AgentBroker;

        // Self-signed localhost cert for the stand-in PQ push relay.
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let ca_pem = cert.cert.pem();
        let server_certs = vec![cert.cert.der().clone()];
        let server_key = rustls::pki_types::PrivateKeyDer::from(
            rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()),
        );

        let received: Arc<Mutex<Vec<Value>>> = Arc::default();
        let log_ref = Arc::clone(&received);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1/push",
            post(move |Json(body): Json<Value>| {
                let log_ref = Arc::clone(&log_ref);
                async move {
                    let is_gone = body["registration_id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("GONE"));
                    log_ref.lock().unwrap().push(body);
                    if is_gone {
                        (StatusCode::GONE, Json(json!({ "error": "unregistered" })))
                    } else {
                        (StatusCode::OK, Json(json!({ "ok": true })))
                    }
                }
            }),
        );
        let (srv_tx, srv_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let _ = serve_pq_tls(listener, app, server_certs, server_key, true, async {
                let _ = srv_rx.await;
            })
            .await;
        });

        let tokens = Arc::new(TokenRegistry::default());
        let parity = ParityApiState::new(
            Arc::clone(&tokens),
            Arc::new(MemoryStore::new()),
            Arc::new(AgentBroker::default()),
            ConnectorsApiState::with_tokens(Arc::clone(&tokens)),
            V2CompatState::with_tokens(tokens),
            true,
            true,
        );
        let relay = Arc::new(
            PushRelayForwarder::new(&format!("https://{addr}"), true, Some(&ca_pem)).unwrap(),
        );
        parity.set_live_activity_relay(Some(relay));

        let now = unix_now();
        let reg = |act: &str, relay_id: &str, full: bool| StoredLiveActivity {
            registration_id: format!("lat_{act}"),
            incident_id: "inc-42".to_owned(),
            activity_id: act.to_owned(),
            device_id: "iphone-1".to_owned(),
            push_transport: "relay".to_owned(),
            relay_registration_id: Some(relay_id.to_owned()),
            owner_user_id: "usr-1".to_owned(),
            show_full_details: full,
            updated_unix: now,
            expires_unix: now + 3_600,
        };
        parity.write_records(|r| {
            r.live_activities.insert(
                ("inc-42".into(), "act-live".into()),
                reg(
                    "act-live",
                    "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde",
                    true,
                ),
            );
            r.live_activities.insert(
                ("inc-42".into(), "act-gone".into()),
                reg(
                    "act-gone",
                    "GONE_EfGhIjKlMnOpQrStUvWxYz0123456789_-abcd",
                    false,
                ),
            );
        });

        let (news_tx, news_rx) = broadcast::channel(16);
        let (stop_tx, stop_rx) = watch::channel(false);
        let worker = parity.spawn_live_activities(news_rx, stop_rx);

        news_tx
            .send(IncidentNews {
                change: IncidentChange::Taken,
                actor: "alex".to_owned(),
                incident: Arc::new(sample_incident(IncidentStatus::Investigating)),
            })
            .unwrap();
        news_tx
            .send(IncidentNews {
                change: IncidentChange::Resolved,
                actor: "alex".to_owned(),
                incident: Arc::new(sample_incident(IncidentStatus::Resolved)),
            })
            .unwrap();

        tokio::time::timeout(Duration::from_secs(3), async {
            while received.lock().unwrap().len() < 3 {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("expected 2 initial pushes + 1 end push after 410 prune");

        let sent = received.lock().unwrap().clone();
        assert_eq!(sent.len(), 3, "{sent:?}");
        assert_eq!(parity.live_activity_count(), 1, "410 registration pruned");
        assert!(sent.iter().any(|p| {
            p["push_type"] == "liveactivity"
                && p["payload"]["aps"]["event"] == "update"
                && p["payload"]["aps"]["content-state"]["title"] == "nas01 offline"
        }));
        assert!(sent.iter().any(|p| {
            p["push_type"] == "liveactivity"
                && p["payload"]["aps"]["event"] == "end"
                && p["payload"]["aps"]["dismissal-date"].is_number()
        }));

        stop_tx.send(true).unwrap();
        let _ = worker.await;
        let _ = srv_tx.send(());
        let _ = server.await;
    }
}
