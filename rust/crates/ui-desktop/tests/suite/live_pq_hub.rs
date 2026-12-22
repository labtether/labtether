//! End-to-end GPUI desktop test against a real strict post-quantum HTTPS Hub.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use labtether_client_core::hub_calls::FirstAccount;
use labtether_client_core::{AlertSummary, HubClient};
use labtether_hub_db::MemoryStore;
use labtether_hub_server::TestHub;
use labtether_pq_crypto::root_cert_store_from_pem;
use labtether_protocol::HeartbeatData;
use labtether_ui_desktop::{DesktopShell, LiveHubConfig};
use labtether_ui_state::{ConnectionState, DesktopState, HubFailure, Page};
use tokio::runtime::{Builder as RuntimeBuilder, Runtime};

use crate::pki::shared_test_pki;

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
        let pki = shared_test_pki();
        let (ca_pem, server_certs, server_key) =
            (pki.ca_pem(), pki.server_certs(), pki.server_key());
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

    /// Without an owner the app opens the dialog that creates one.
    fn create_owner(&self) {
        let owner = FirstAccount {
            username: "demo".to_owned(),
            password: "correct horse 1".to_owned(),
            display_name: "demo".to_owned(),
        };
        self.rt
            .as_ref()
            .expect("test runtime active")
            .block_on(self.admin_client.create_first_account(&owner))
            .expect("create the owner on the live PQ Hub");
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
    hub.create_owner();
    let config = LiveHubConfig {
        hub_url: hub.base_url.clone(),
        api_token: Some(API_TOKEN.to_owned()),
        ca_pem: Some(hub.ca_pem.clone()),
        poll_interval: Duration::from_secs(30),
        ..LiveHubConfig::default()
    };

    let (view, cx) = cx.add_window_view(|window, cx| {
        DesktopShell::with_live_hub(DesktopState::default(), config, window, cx)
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
        assert_eq!(counts.total, 2);
        assert_eq!(counts.online, 1);
        assert_eq!(counts.degraded, 1);
        assert_eq!(counts.offline, 0);
        assert_eq!(counts.active_alerts, 1);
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

    // Stop the Hub and verify Reconnect says that there is no answer.
    hub.stop();
    click_selector(cx, "reconnect-button");

    assert!(
        wait_until(cx, SYNC_TIMEOUT, |cx| {
            view.read_with(cx, |shell, _| {
                let state = shell.state();
                state.connection == ConnectionState::Offline(HubFailure::NoAnswer)
                    // The last known devices stay on screen.
                    && state.nodes.len() == 2
            })
        }),
        "timed out waiting for reconnect error state after Hub shutdown"
    );
}

/// Risk: a new Hub leaves a person without an account, or the app goes on as the Hub API token
/// after a person has made one.
#[gpui::test]
fn the_first_person_creates_the_owner_and_is_signed_in(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(labtether_ui_desktop::keybindings::register_keybindings);
    let hub = RunningPqHub::start();
    let config = LiveHubConfig {
        hub_url: hub.base_url.clone(),
        api_token: Some(API_TOKEN.to_owned()),
        ca_pem: Some(hub.ca_pem.clone()),
        ..LiveHubConfig::default()
    };
    let (view, cx) = cx.add_window_view(|window, cx| {
        DesktopShell::with_live_hub(DesktopState::default(), config, window, cx)
    });
    assert!(wait_until(cx, SYNC_TIMEOUT, |cx| {
        cx.debug_bounds("form-dialog").is_some()
    }));
    cx.simulate_input("demo");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("correct horse 1");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("correct horse 1");
    cx.simulate_keystrokes("enter");
    assert!(
        wait_until(cx, SYNC_TIMEOUT, |cx| {
            view.read_with(cx, |shell, _| {
                shell.state().signed_in_as.as_deref() == Some("demo (Admin)")
                    && shell.state().nodes.len() == 2
            })
        }),
        "the app did not go on as the owner"
    );
    assert!(cx.debug_bounds("form-dialog").is_none());
}

/// Risk: a CA file that is not a certificate leaves the app on "Connecting" for ever, or it
/// connects without checking who answers.
#[gpui::test]
fn a_malformed_ca_certificate_is_named_as_the_problem(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let config = LiveHubConfig {
        hub_url: "https://127.0.0.1:8443".to_owned(),
        api_token: Some(API_TOKEN.to_owned()),
        ca_pem: Some(b"not valid pem".to_vec()),
        ..LiveHubConfig::default()
    };
    let (view, cx) = cx.add_window_view(|window, cx| {
        DesktopShell::with_live_hub(DesktopState::default(), config, window, cx)
    });
    assert!(wait_until(cx, SYNC_TIMEOUT, |cx| {
        view.read_with(cx, |shell, _| {
            shell.state().connection == ConnectionState::Offline(HubFailure::BadCertificate)
        })
    }));
}
