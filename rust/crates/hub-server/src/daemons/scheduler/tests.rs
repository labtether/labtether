use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use labtether_hub_core::automation::{
    CommandPolicy, CreateScheduleRequest, JobKind, JobPriority, JobQueue, JobQueueConfig,
    JobStatus, RetryBackoff, ScheduleManager, ScheduleSpec, WebhookPolicy, WebhookSigner,
    execution_job_id,
};
use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, RwLock, oneshot, watch};

use super::{
    SIGNATURE_HEADER, SchedulerConfig, SchedulerDaemon, WebhookDispatcher, WebhookJobPayload,
};
use crate::tls::serve_pq_tls;

type Captured = Arc<Mutex<Vec<(HeaderMap, Bytes)>>>;

#[derive(Clone)]
struct ReceiverState {
    captured: Captured,
    status: StatusCode,
}

async fn receive_webhook(
    State(state): State<ReceiverState>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    state.captured.lock().await.push((headers, body));
    state.status
}

async fn spawn_receiver(
    status: StatusCode,
    use_tls: bool,
) -> (SocketAddr, Option<String>, Captured, oneshot::Sender<()>) {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/webhook", post(receive_webhook))
        .with_state(ReceiverState {
            captured: Arc::clone(&captured),
            status,
        });
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (tx, rx) = oneshot::channel();
    let stop = async {
        let _ = rx.await;
    };
    if !use_tls {
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(stop)
                .await;
        });
        return (addr, None, captured, tx);
    }

    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("ca params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().expect("ca key");
    let ca = CertifiedIssuer::self_signed(ca_params, ca_key).expect("ca cert");
    let server_key = KeyPair::generate().expect("server key");
    let server_params =
        CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
            .expect("server params");
    let server_cert = server_params
        .signed_by(&server_key, &ca)
        .expect("signed server cert");
    let certs = load_pem_certs(server_cert.pem().as_bytes()).expect("certs");
    let key = load_pem_private_key(server_key.serialize_pem().as_bytes()).expect("key");
    tokio::spawn(async move {
        let _ = serve_pq_tls(listener, app, certs, key, true, stop).await;
    });
    (addr, Some(ca.pem()), captured, tx)
}

fn verify_signature(headers: &HeaderMap, body: &[u8], secret: &str, now_unix: i64) -> bool {
    let Some(sig) = headers.get(SIGNATURE_HEADER).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    WebhookSigner::new(secret)
        .expect("signer")
        .verify_timestamped(sig, body, now_unix, 30)
        .is_ok()
}

/// Risk: a queued delivery in a log line gives the webhook's secret or its address away.
#[test]
fn a_queued_delivery_in_a_log_line_shows_no_secret() {
    let shown = format!(
        "{:?}",
        WebhookJobPayload {
            url: "https://chat.example.com/hooks/url-token".to_owned(),
            secret: "signing-secret".to_owned(),
            body: json!({ "event": "alert.opened" }),
        }
    );
    assert!(shown.contains("alert.opened"), "{shown}");
    assert!(!shown.contains("url-token"), "{shown}");
    assert!(!shown.contains("signing-secret"), "{shown}");
}

/// Risk: outbound webhook delivery over HTTPS could downgrade from `X25519MLKEM768`
/// or send an unverifiable HMAC-SHA256 signature.
#[tokio::test]
async fn delivers_signed_webhook_over_strict_pq_https() {
    let (addr, ca_pem, captured, _stop) = spawn_receiver(StatusCode::OK, true).await;
    let dispatcher = WebhookDispatcher::new(
        WebhookPolicy::allow_private_https(),
        Duration::from_secs(5),
        true,
        ca_pem.as_deref(),
    )
    .expect("dispatcher");
    let now = 1_700_000_000;
    let payload = json!({"event": "schedule.fired", "node": "node-01"});
    let url = format!("https://{addr}/webhook");

    let outcome = dispatcher
        .deliver_json(&url, "whsec_pq", &payload, now)
        .await;
    assert!(outcome.delivered, "unexpected error: {:?}", outcome.error);
    assert_eq!(outcome.status_code, Some(200));

    let received = captured.lock().await;
    assert_eq!(received.len(), 1);
    assert!(verify_signature(
        &received[0].0,
        &received[0].1,
        "whsec_pq",
        now
    ));
    assert!(!verify_signature(
        &received[0].0,
        b"{\"tampered\":true}",
        "whsec_pq",
        now
    ));
}

/// Risk: due schedules could be missed, or count as run when nothing ran them,
/// or queued webhook deliveries fail to complete.
#[tokio::test]
async fn schedule_tick_runs_due_schedule_and_delivers_webhook() {
    let (addr, _, captured, _stop) = spawn_receiver(StatusCode::OK, false).await;
    let created = 1_700_000_000;
    let mut mgr = ScheduleManager::new(CommandPolicy::new().allow_binary("uptime"));
    mgr.create(
        CreateScheduleRequest {
            id: "sch-1".to_owned(),
            name: "Uptime check".to_owned(),
            spec: ScheduleSpec::IntervalSecs(60),
            action_id: None,
            command: "uptime".to_owned(),
            targets: vec!["node-01".to_owned()],
            group_id: None,
            enabled: true,
            created_by: "user-1".to_owned(),
        },
        created,
    )
    .expect("create schedule");
    let schedules = Arc::new(RwLock::new(mgr));
    let jobs = Arc::new(RwLock::new(
        JobQueue::new(JobQueueConfig::default()).unwrap(),
    ));
    let config = SchedulerConfig {
        webhook_policy: WebhookPolicy::allow_private_http(),
        ..Default::default()
    };
    let daemon = SchedulerDaemon::from_config(config, schedules, Arc::clone(&jobs)).unwrap();

    let report = daemon.tick_once(created + 60).await.expect("tick");
    assert_eq!(report.claimed_schedules, 0, "nothing can run it");
    let (ran, mut runs) = tokio::sync::mpsc::unbounded_channel();
    let daemon = daemon.with_runner(move |claim| {
        let ran = ran.clone();
        Box::pin(async move { ran.send(claim.job_id).expect("test is waiting") })
    });
    let report = daemon.tick_once(created + 60).await.expect("tick");
    assert_eq!(report.claimed_schedules, 1);
    let expected_id = execution_job_id("sch-1", created + 60);
    assert_eq!(runs.recv().await, Some(expected_id.clone()));

    let wh_payload = serde_json::to_value(WebhookJobPayload {
        url: format!("http://{addr}/webhook"),
        secret: "whsec_job".to_owned(),
        body: json!({"job_id": expected_id}),
    })
    .unwrap();
    jobs.write()
        .await
        .enqueue(
            "wh-job-1".to_owned(),
            JobKind::WebhookDelivery,
            JobPriority::High,
            wh_payload,
            None,
            created + 60,
        )
        .unwrap();
    let wh_report = daemon.tick_once(created + 60).await.expect("webhook tick");
    assert_eq!(wh_report.completed_jobs, 1);
    assert_eq!(
        jobs.read().await.get("wh-job-1").unwrap().status,
        JobStatus::Succeeded
    );
    let received = captured.lock().await;
    assert_eq!(received.len(), 1);
    assert!(verify_signature(
        &received[0].0,
        &received[0].1,
        "whsec_job",
        created + 60
    ));
}

/// Risk: bypassing URL validation before dispatch could leak signed payloads
/// over plaintext HTTP or reach internal and cloud metadata endpoints.
#[tokio::test]
async fn rejects_ssrf_and_insecure_http_targets_before_connecting() {
    let strict =
        WebhookDispatcher::new(WebhookPolicy::strict(), Duration::from_secs(2), false, None)
            .unwrap();
    for blocked in [
        "http://127.0.0.1:9/hook",
        "https://127.0.0.1:9/hook",
        "https://10.0.0.5/hook",
        "https://169.254.169.254/latest/meta-data",
        "https://metadata.google.internal/computeMetadata/v1/",
    ] {
        let outcome = strict
            .deliver(blocked, "whsec_k", b"{}", 1_700_000_000)
            .await;
        assert!(!outcome.delivered, "expected rejection for {blocked}");
        assert!(outcome.status_code.is_none());
        assert!(outcome.error.is_some());
    }

    // Risk: alerts are sent across the internet without encryption.
    let plain = WebhookDispatcher::new(
        WebhookPolicy::allow_private_http(),
        Duration::from_secs(2),
        false,
        None,
    )
    .unwrap();
    let outcome = plain
        .deliver("http://203.0.113.10/hook", "", b"{}", 1_700_000_000)
        .await;
    assert!(!outcome.delivered);

    let private_http = WebhookDispatcher::new(
        WebhookPolicy::allow_private_http(),
        Duration::from_secs(2),
        false,
        None,
    )
    .unwrap();
    for blocked in [
        "http://169.254.169.254/latest/meta-data",
        "http://metadata.google.internal/computeMetadata/v1/",
    ] {
        let outcome = private_http
            .deliver(blocked, "whsec_k", b"{}", 1_700_000_000)
            .await;
        assert!(!outcome.delivered, "expected metadata block for {blocked}");
        assert!(outcome.error.is_some());
    }
}

/// Risk: transient webhook failures could drop deliveries without retry backoff,
/// retry past `max_attempts`, or hang graceful daemon shutdown.
#[tokio::test]
async fn retries_failed_webhook_with_backoff_and_shuts_down_cleanly() {
    let (addr, _, captured, _stop) = spawn_receiver(StatusCode::INTERNAL_SERVER_ERROR, false).await;
    let qcfg = JobQueueConfig {
        capacity: 8,
        default_max_attempts: 2,
        backoff: RetryBackoff::new(10, 60, 2).unwrap(),
    };
    let schedules = Arc::new(RwLock::new(ScheduleManager::default()));
    let jobs = Arc::new(RwLock::new(JobQueue::new(qcfg).unwrap()));
    let payload = serde_json::to_value(WebhookJobPayload {
        url: format!("http://{addr}/webhook"),
        secret: "whsec_retry".to_owned(),
        body: json!({"event": "alert.opened"}),
    })
    .unwrap();
    let now = 1_700_000_000;
    jobs.write()
        .await
        .enqueue(
            "retry-1".to_owned(),
            JobKind::WebhookDelivery,
            JobPriority::Normal,
            payload,
            None,
            now,
        )
        .unwrap();
    let config = SchedulerConfig {
        tick_interval: Duration::from_millis(25),
        webhook_policy: WebhookPolicy::allow_private_http(),
        ..Default::default()
    };
    let daemon = SchedulerDaemon::from_config(config, schedules, Arc::clone(&jobs)).unwrap();

    assert_eq!(daemon.tick_once(now).await.unwrap().failed_jobs, 1);
    {
        let guard = jobs.read().await;
        let job = guard.get("retry-1").unwrap();
        assert_eq!(job.status, JobStatus::Queued);
        assert_eq!(job.attempts, 1);
        assert_eq!(job.available_unix, now + 10);
    }
    assert_eq!(daemon.tick_once(now + 5).await.unwrap().failed_jobs, 0);
    assert_eq!(daemon.tick_once(now + 10).await.unwrap().failed_jobs, 1);
    {
        let guard = jobs.read().await;
        let job = guard.get("retry-1").unwrap();
        assert_eq!(job.status, JobStatus::Failed);
        assert_eq!(job.attempts, 2);
    }
    assert_eq!(captured.lock().await.len(), 2);

    let (tx, rx) = watch::channel(false);
    let handle = daemon.spawn(rx);
    tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("shutdown timed out")
        .expect("daemon panicked");
}
