//! End-to-end GPUI desktop test against a real strict post-quantum HTTPS Hub.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Modifiers, TestAppContext, VisualTestContext};
use labtether_client_core::{AlertSummary, ClientError, HubClient};
use labtether_hub_db::MemoryStore;
use labtether_hub_server::TestHub;
use labtether_pq_crypto::{load_pem_certs, load_pem_private_key, root_cert_store_from_pem};
use labtether_protocol::HeartbeatData;
use labtether_ui_desktop::{DesktopShell, LiveHubConfig};
use labtether_ui_state::{ConnectionState, DesktopState, Page};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::runtime::{Builder as RuntimeBuilder, Runtime};

const API_TOKEN: &str = "api-token-live-gpui";
const AGENT_TOKEN: &str = "agent-token-live-gpui";
const SYNC_TIMEOUT: Duration = Duration::from_secs(5);

struct RunningPqHub {
    rt: Option<Runtime>,
    hub: Option<TestHub>,
    base_url: String,
    ca_pem: Vec<u8>,
    admin_client: HubClient,
}

impl RunningPqHub {
    fn start() -> Self {
        let (ca_pem, server_certs, server_key) = generate_test_pki();
        let roots = root_cert_store_from_pem(&ca_pem).expect("CA root store from PEM");

        let rt = RuntimeBuilder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build Tokio runtime for test PQ Hub");

        let (hub, base_url, admin_client) = rt.block_on(async move {
            let hub = TestHub::start_pq_tls_with_certs(
                Arc::new(MemoryStore::new()),
                API_TOKEN,
                AGENT_TOKEN,
                server_certs,
                server_key,
                true,
            )
            .await;
            let base_url = hub.base_url();
            let admin_client =
                HubClient::with_root_certs(&base_url, Some(API_TOKEN.to_owned()), roots, true)
                    .expect("strict PQ admin HubClient");

            admin_client
                .post_heartbeat(
                    AGENT_TOKEN,
                    &sample_heartbeat("node-pve01", "pve01", "online", &["terminal"]),
                )
                .await
                .expect("seed online node heartbeat");
            admin_client
                .post_heartbeat(
                    AGENT_TOKEN,
                    &sample_heartbeat("node-nas01", "nas01", "degraded", &["terminal", "files"]),
                )
                .await
                .expect("seed degraded node heartbeat");

            (hub, base_url, admin_client)
        });

        Self {
            rt: Some(rt),
            hub: Some(hub),
            base_url,
            ca_pem,
            admin_client,
        }
    }

    fn list_alerts(&self) -> Vec<AlertSummary> {
        self.rt
            .as_ref()
            .expect("test runtime active")
            .block_on(self.admin_client.list_alerts())
            .expect("list alerts from live PQ Hub")
    }

    fn post_heartbeat(&self, asset_id: &str, name: &str, status: &str) {
        let hb = sample_heartbeat(asset_id, name, status, &["terminal", "files"]);
        self.rt
            .as_ref()
            .expect("test runtime active")
            .block_on(self.admin_client.post_heartbeat(AGENT_TOKEN, &hb))
            .expect("post heartbeat to live PQ Hub");
    }

    fn stop(&mut self) {
        let addr = self.hub.as_ref().map(|hub| hub.addr);
        self.hub.take();
        if let (Some(rt), Some(addr)) = (self.rt.as_ref(), addr) {
            rt.block_on(async move {
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    if tokio::net::TcpStream::connect(addr).await.is_err() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });
        }
    }
}

impl Drop for RunningPqHub {
    fn drop(&mut self) {
        self.hub.take();
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

fn generate_test_pki() -> (
    Vec<u8>,
    Vec<CertificateDer<'static>>,
    PrivateKeyDer<'static>,
) {
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA cert params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().expect("CA key pair");
    let ca = CertifiedIssuer::self_signed(ca_params, ca_key).expect("self-signed CA");

    let server_key = KeyPair::generate().expect("server key pair");
    let server_params =
        CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
            .expect("server cert params");
    let server_cert = server_params
        .signed_by(&server_key, &ca)
        .expect("signed server cert");

    let ca_pem = ca.pem().into_bytes();
    let server_certs = load_pem_certs(server_cert.pem().as_bytes()).expect("parse server cert PEM");
    let server_key = load_pem_private_key(server_key.serialize_pem().as_bytes())
        .expect("parse server private key PEM");
    (ca_pem, server_certs, server_key)
}

fn sample_heartbeat(asset_id: &str, name: &str, status: &str, caps: &[&str]) -> HeartbeatData {
    HeartbeatData {
        asset_id: asset_id.to_owned(),
        r#type: "server".to_owned(),
        name: name.to_owned(),
        source: "agent".to_owned(),
        status: status.to_owned(),
        platform: "linux".to_owned(),
        capabilities: caps.iter().copied().map(str::to_owned).collect(),
        ..HeartbeatData::default()
    }
}

fn click_selector(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("expected rendered bounds for selector `{selector}`"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn wait_until(
    cx: &mut VisualTestContext,
    timeout: Duration,
    mut predicate: impl FnMut(&mut VisualTestContext) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        cx.run_until_parked();
        if predicate(cx) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Risk: the GPUI desktop shell could fail to poll a strict post-quantum HTTPS Hub,
/// lose alert acknowledgements between the UI and Hub API, fail to refresh on manual
/// reconnect, or misreport disconnect errors when the Hub goes offline.
#[gpui::test]
fn desktop_shell_syncs_acknowledges_and_reconnects_against_live_pq_hub(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let mut hub = RunningPqHub::start();
    let config = LiveHubConfig {
        hub_url: hub.base_url.clone(),
        api_token: Some(API_TOKEN.to_owned()),
        ca_pem: Some(hub.ca_pem.clone()),
        strict_pq: true,
        poll_interval: Duration::from_secs(30),
    };

    let (view, cx) = cx.add_window_view(|_window, cx| {
        DesktopShell::with_live_hub(DesktopState::default(), config, cx)
            .expect("mount DesktopShell against live PQ HTTPS Hub")
    });

    assert!(
        wait_until(cx, SYNC_TIMEOUT, |cx| {
            view.read_with(cx, |shell, _| {
                shell.state().connection == ConnectionState::Connected
                    && shell.state().nodes.len() == 2
                    && shell.state().alerts.len() == 1
            })
        }),
        "timed out waiting for initial live PQ HTTPS Hub sync"
    );

    view.read_with(cx, |shell, _| {
        let counts = shell.state().fleet_counts();
        assert_eq!(shell.state().active_page, Page::Dashboard);
        assert_eq!(shell.status_label(), "Online");
        assert_eq!(counts.total, 2);
        assert_eq!(counts.online, 1);
        assert_eq!(counts.degraded, 1);
        assert_eq!(counts.offline, 0);
        assert_eq!(counts.active_alerts, 1);
        assert!(shell.state().last_error.is_none());
    });

    // Acknowledge the active alert from the Alerts page and confirm the Hub persists it.
    click_selector(cx, "nav-alerts");
    click_selector(cx, "ack-alert-node-nas01");

    assert!(
        wait_until(cx, SYNC_TIMEOUT, |_cx| {
            hub.list_alerts()
                .iter()
                .any(|alert| alert.asset_id == "node-nas01" && alert.acknowledged)
        }),
        "timed out waiting for live PQ Hub to record alert acknowledgement"
    );
    assert!(
        wait_until(cx, SYNC_TIMEOUT, |cx| {
            view.read_with(cx, |shell, _| {
                shell.state().fleet_counts().active_alerts == 0
                    && shell
                        .state()
                        .alerts
                        .iter()
                        .any(|alert| alert.asset_id == "node-nas01" && alert.acknowledged)
            })
        }),
        "timed out waiting for DesktopShell to reflect acknowledged alert"
    );

    // Post a recovery heartbeat on the Hub and verify Reconnect triggers an immediate sync.
    hub.post_heartbeat("node-nas01", "nas01", "online");
    click_selector(cx, "nav-settings");
    click_selector(cx, "reconnect-button");

    assert!(
        wait_until(cx, SYNC_TIMEOUT, |cx| {
            view.read_with(cx, |shell, _| {
                let counts = shell.state().fleet_counts();
                shell.state().connection == ConnectionState::Connected
                    && counts.online == 2
                    && counts.degraded == 0
            })
        }),
        "timed out waiting for reconnect-button to sync recovered node status"
    );

    // Stop the Hub and verify Reconnect surfaces a plain disconnect state and error banner.
    hub.stop();
    click_selector(cx, "reconnect-button");

    assert!(
        wait_until(cx, SYNC_TIMEOUT, |cx| {
            view.read_with(cx, |shell, _| {
                matches!(
                    shell.state().connection,
                    ConnectionState::Reconnecting { .. }
                ) && shell.state().last_error.as_deref() == Some("Could not reach Hub")
            })
        }),
        "timed out waiting for reconnect error state after Hub shutdown"
    );
}

/// Risk: malformed CA PEM config could spawn a broken background worker instead of failing
/// cleanly during shell construction.
#[gpui::test]
fn desktop_shell_rejects_malformed_ca_pem_upfront(cx: &mut TestAppContext) {
    let bad_config = LiveHubConfig {
        hub_url: "https://127.0.0.1:8443".to_owned(),
        api_token: Some(API_TOKEN.to_owned()),
        ca_pem: Some(b"not valid pem".to_vec()),
        strict_pq: true,
        poll_interval: Duration::from_secs(5),
    };

    let _shell = cx.new(|cx| {
        let err = DesktopShell::with_live_hub(DesktopState::default(), bad_config, cx)
            .err()
            .expect("malformed CA PEM must fail upfront");
        assert!(matches!(err, ClientError::Transport(_)));
        DesktopShell::new(DesktopState::default())
    });
}
