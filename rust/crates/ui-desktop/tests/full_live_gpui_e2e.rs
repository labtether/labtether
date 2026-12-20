//! End-to-end GPUI 0.3.0 tests covering full v3 sync, command palette navigation,
//! alert acknowledgement, auth failure handling, and strict PQ TLS (`X25519MLKEM768`).

use std::future::poll_fn;
use std::io::ErrorKind;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use labtether_client_core::{AlertSummary, HubClient};
use labtether_hub_db::MemoryStore;
use labtether_hub_server::TestHub;
use labtether_pq_crypto::{
    load_pem_certs, load_pem_private_key, pq_client_config, root_cert_store_from_pem,
};
use labtether_protocol::HeartbeatData;
use labtether_ui_desktop::{DesktopShell, LiveHubConfig};
use labtether_ui_state::{ActionRunStatus, ConnectionState, DesktopState, Page, ScheduleKind};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::NamedGroup;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::runtime::{Builder as RuntimeBuilder, Runtime};
use tokio_rustls::TlsConnector;

const API_TOKEN: &str = "api-token-full-live-gpui";
const WRONG_API_TOKEN: &str = "wrong-token-full-live-gpui";
const AGENT_TOKEN: &str = "agent-token-full-live-gpui";
const SYNC_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SEED_RESPONSE_BYTES: usize = 1024 * 1024;

struct RunningPqHub {
    rt: Option<Runtime>,
    hub: Option<TestHub>,
    base_url: String,
    ca_pem: Vec<u8>,
    admin_client: HubClient,
}

impl RunningPqHub {
    fn start(seed_v3_records: bool) -> Self {
        let (ca_pem, server_certs, server_key) = generate_test_pki();
        let roots = root_cert_store_from_pem(&ca_pem).expect("CA root store from PEM");
        let rt = RuntimeBuilder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build Tokio runtime for test PQ Hub");

        let (hub, base_url, admin_client) = rt.block_on(async move {
            let store = Arc::new(MemoryStore::new());
            let hub = TestHub::start_pq_tls_with_certs(
                store,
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
            let pve = sample_heartbeat("node-pve01", "pve01", "online", &["terminal"]);
            let nas = sample_heartbeat("node-nas01", "nas01", "degraded", &["terminal", "files"]);
            admin_client
                .post_heartbeat(AGENT_TOKEN, &pve)
                .await
                .expect("seed online node heartbeat");
            admin_client
                .post_heartbeat(AGENT_TOKEN, &nas)
                .await
                .expect("seed degraded node heartbeat");
            (hub, base_url, admin_client)
        });

        let running = Self {
            rt: Some(rt),
            hub: Some(hub),
            base_url,
            ca_pem,
            admin_client,
        };
        if seed_v3_records {
            running.post_json_pq(
                "/api/v2/schedules",
                &json!({
                    "name": "Nightly scrub",
                    "cron_expr": "0 3 * * *",
                    "command": "zpool scrub tank",
                    "targets": ["node-nas01"],
                    "enabled": true,
                }),
            );
            running.post_json_pq(
                "/api/v2/logs",
                &json!({
                    "asset_id": "node-nas01",
                    "source": "systemd",
                    "level": "warn",
                    "message": "ZFS pool scrub scheduled",
                }),
            );
        }
        running
    }

    fn post_json_pq(&self, path: &str, payload: &Value) {
        let roots = root_cert_store_from_pem(&self.ca_pem).expect("CA root store for seeding");
        let tls_config = pq_client_config(roots, true).expect("strict PQ TLS client config");
        let connector = TlsConnector::from(Arc::new(tls_config));
        let addr = self.hub.as_ref().expect("Hub running").addr;
        let body = serde_json::to_vec(payload).expect("serialize seed JSON body");
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {API_TOKEN}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            addr.port(),
            body.len()
        );
        let response = self
            .rt
            .as_ref()
            .expect("runtime active")
            .block_on(async move {
                let tcp = TcpStream::connect(addr).await.expect("connect to PQ Hub");
                let name =
                    ServerName::try_from("127.0.0.1".to_owned()).expect("loopback server name");
                let mut tls = connector
                    .connect(name, tcp)
                    .await
                    .expect("PQ TLS handshake");
                assert_eq!(
                    tls.get_ref()
                        .1
                        .negotiated_key_exchange_group()
                        .map(|g| g.name()),
                    Some(NamedGroup::X25519MLKEM768),
                    "Hub seeding must negotiate hybrid X25519MLKEM768"
                );
                write_all_async(&mut tls, head.as_bytes()).await;
                write_all_async(&mut tls, &body).await;
                let raw = read_to_end_http(&mut tls).await;
                let _ = poll_fn(|cx| Pin::new(&mut tls).poll_shutdown(cx)).await;
                raw
            });
        let text = String::from_utf8_lossy(&response);
        let status = text.lines().next().unwrap_or_default();
        assert!(
            status.starts_with("HTTP/1.1 200") || status.starts_with("HTTP/1.1 201"),
            "unexpected status for POST {path}: {status}"
        );
    }

    fn list_alerts(&self) -> Vec<AlertSummary> {
        let rt = self.rt.as_ref().expect("runtime active");
        rt.block_on(self.admin_client.list_alerts())
            .expect("list alerts from live PQ Hub")
    }

    fn stop(&mut self) {
        let addr = self.hub.as_ref().map(|hub| hub.addr);
        self.hub.take();
        if let (Some(rt), Some(addr)) = (self.rt.as_ref(), addr) {
            rt.block_on(async move {
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline && TcpStream::connect(addr).await.is_ok() {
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

async fn write_all_async<S: AsyncWrite + Unpin>(stream: &mut S, mut buf: &[u8]) {
    while !buf.is_empty() {
        let n = poll_fn(|cx| Pin::new(&mut *stream).poll_write(cx, buf))
            .await
            .expect("write TLS request bytes");
        assert!(n > 0, "unexpected zero-byte TLS write");
        buf = &buf[n..];
    }
    poll_fn(|cx| Pin::new(&mut *stream).poll_flush(cx))
        .await
        .expect("flush TLS request bytes");
}

async fn read_to_end_http<S: AsyncRead + Unpin>(stream: &mut S) -> Vec<u8> {
    let mut out = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let mut buf = ReadBuf::new(&mut chunk);
        match poll_fn(|cx| Pin::new(&mut *stream).poll_read(cx, &mut buf)).await {
            Ok(()) if buf.filled().is_empty() => break,
            Ok(()) => {
                out.extend_from_slice(buf.filled());
                assert!(out.len() <= MAX_SEED_RESPONSE_BYTES, "response too large");
            }
            Err(err) if err.kind() == ErrorKind::UnexpectedEof && !out.is_empty() => break,
            Err(err) => panic!("read TLS response bytes: {err}"),
        }
    }
    out
}

fn generate_test_pki() -> (
    Vec<u8>,
    Vec<CertificateDer<'static>>,
    PrivateKeyDer<'static>,
) {
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA cert params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().expect("CA key"))
        .expect("self-signed CA");
    let server_key = KeyPair::generate().expect("server key pair");
    let sans = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
    let server_cert = CertificateParams::new(sans)
        .expect("server cert params")
        .signed_by(&server_key, &ca)
        .expect("signed server cert");
    let certs = load_pem_certs(server_cert.pem().as_bytes()).expect("parse server cert PEM");
    let key = load_pem_private_key(server_key.serialize_pem().as_bytes()).expect("parse key PEM");
    (ca.pem().into_bytes(), certs, key)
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

fn live_config(
    hub_url: &str,
    token: &str,
    ca_pem: &[u8],
    poll_interval: Duration,
) -> LiveHubConfig {
    LiveHubConfig {
        hub_url: hub_url.to_owned(),
        api_token: Some(token.to_owned()),
        ca_pem: Some(ca_pem.to_vec()),
        strict_pq: true,
        poll_interval,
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

fn wait_reconnecting_error(
    view: &Entity<DesktopShell>,
    cx: &mut VisualTestContext,
    expected: &str,
) {
    assert!(
        wait_until(cx, SYNC_TIMEOUT, |cx| {
            view.read_with(cx, |shell, _| {
                matches!(
                    shell.state().connection,
                    ConnectionState::Reconnecting { .. }
                ) && shell.state().last_error.is_some()
            })
        }),
        "timed out waiting for error banner `{expected}`"
    );
    view.read_with(cx, |shell, _| {
        let err = shell.state().last_error.as_deref().expect("error banner");
        assert_eq!(err, expected);
        assert_no_internal_leaks(err);
        if let ConnectionState::Reconnecting { reason, .. } = &shell.state().connection {
            assert_no_internal_leaks(reason);
        }
        assert!(shell.state().nodes.is_empty());
        assert!(shell.state().alerts.is_empty());
    });
}

fn assert_no_internal_leaks(message: &str) {
    let lower = message.to_ascii_lowercase();
    for bad in [
        "401",
        "403",
        "backtrace",
        "stack trace",
        "rustls",
        "invalidcertificate",
        "panic",
        "thread '",
        "/users/",
    ] {
        assert!(!lower.contains(bad), "error leaked `{bad}`: {message}");
    }
}

/// Risk: the GPUI desktop shell could fail to sync v3 schedules and logs alongside fleet
/// state over strict `X25519MLKEM768` HTTPS, break command-palette device navigation, or
/// drop alert acknowledgements between the UI and Hub API.
#[gpui::test]
fn desktop_shell_syncs_full_v3_state_over_strict_pq_https_and_navigates_via_palette(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    let mut hub = RunningPqHub::start(true);
    let config = live_config(
        &hub.base_url,
        API_TOKEN,
        &hub.ca_pem,
        Duration::from_millis(100),
    );

    let (view, cx) = cx.add_window_view(|_window, cx| {
        DesktopShell::with_live_hub(DesktopState::default(), config, cx)
            .expect("mount DesktopShell against live strict-PQ HTTPS Hub")
    });

    assert!(
        wait_until(cx, SYNC_TIMEOUT, |cx| {
            view.read_with(cx, |shell, _| {
                let s = shell.state();
                s.connection == ConnectionState::Connected
                    && s.nodes.len() == 2
                    && s.alerts.len() == 1
                    && s.automation.schedules.len() == 1
                    && s.access.logs.rows().len() == 1
            })
        }),
        "timed out waiting for full v3 sync over strict PQ HTTPS"
    );

    view.read_with(cx, |shell, _| {
        let state = shell.state();
        let counts = state.fleet_counts();
        assert_eq!(
            (counts.total, counts.online, counts.degraded, counts.offline),
            (2, 1, 1, 0)
        );
        assert_eq!(counts.active_alerts, 1);
        assert!(state.last_error.is_none());

        let sched = &state.automation.schedules[0];
        assert_eq!(sched.name, "Nightly scrub");
        assert_eq!(sched.kind, ScheduleKind::Cron("0 3 * * *".to_owned()));
        assert_eq!(sched.target_scope, "node-nas01");
        assert!(sched.enabled && sched.last_run_status == ActionRunStatus::Never);

        let log = &state.access.logs.rows()[0];
        assert_eq!(log.asset_name, "nas01");
        assert_eq!(
            (log.source.as_str(), log.level.as_str()),
            ("systemd", "warn")
        );
        assert_eq!(log.message, "ZFS pool scrub scheduled");
    });

    // Open the command palette and narrow to nas01 so the device row sits in view.
    click_selector(cx, "open-command-palette");
    view.read_with(cx, |shell, _| assert!(shell.state().palette.open));
    view.update(cx, |shell, cx| {
        shell.update_state(|state| state.palette.set_query("nas01"), cx);
    });
    cx.run_until_parked();

    click_selector(cx, "palette-item-device-node-nas01");
    view.read_with(cx, |shell, _| {
        assert!(!shell.state().palette.open);
        assert_eq!(shell.state().active_page, Page::Devices);
        assert_eq!(
            shell.state().selected_asset_id.as_deref(),
            Some("node-nas01")
        );
    });

    click_selector(cx, "nav-alerts");
    click_selector(cx, "ack-alert-node-nas01");
    assert!(
        wait_until(cx, SYNC_TIMEOUT, |_cx| {
            hub.list_alerts()
                .iter()
                .any(|a| a.asset_id == "node-nas01" && a.acknowledged)
        }),
        "timed out waiting for strict PQ Hub to persist alert acknowledgement"
    );
    assert!(
        wait_until(cx, SYNC_TIMEOUT, |cx| {
            view.read_with(cx, |shell, _| {
                shell.state().fleet_counts().active_alerts == 0
                    && shell
                        .state()
                        .alerts
                        .iter()
                        .any(|a| a.asset_id == "node-nas01" && a.acknowledged)
            })
        }),
        "timed out waiting for DesktopShell to display acknowledged alert"
    );

    drop(view);
    hub.stop();
    drop(hub);
}

/// Risk: authentication failures or untrusted CA roots could leave the shell looking
/// connected, leak raw status codes or TLS stack traces in UI banners, or fail to recover
/// once valid credentials and trust roots are supplied.
#[gpui::test]
fn desktop_shell_surfaces_auth_failure_and_recovers_after_reconnecting(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let mut hub = RunningPqHub::start(false);
    let poll = Duration::from_secs(30);

    // 1. Wrong token enters Reconnecting with a plain error banner and dismisses cleanly.
    {
        let cfg = live_config(&hub.base_url, WRONG_API_TOKEN, &hub.ca_pem, poll);
        let (view, cx) = cx.add_window_view(|_window, cx| {
            DesktopShell::with_live_hub(DesktopState::default(), cfg, cx)
                .expect("mount DesktopShell with wrong token")
        });
        wait_reconnecting_error(&view, cx, "Hub authentication failed");
        click_selector(cx, "dismiss-error");
        view.read_with(cx, |shell, _| assert!(shell.state().last_error.is_none()));
        drop(view);
    }

    // 2. Untrusted/mismatched CA fails closed without leaking TLS internals or stack traces.
    {
        let (untrusted_ca, _, _) = generate_test_pki();
        let cfg = live_config(&hub.base_url, API_TOKEN, &untrusted_ca, poll);
        let (view, cx) = cx.add_window_view(|_window, cx| {
            DesktopShell::with_live_hub(DesktopState::default(), cfg, cx)
                .expect("mount DesktopShell with untrusted CA")
        });
        wait_reconnecting_error(&view, cx, "Could not reach Hub");
        drop(view);
    }

    // 3. Reconnecting with the valid token and trusted CA restores full sync.
    {
        let cfg = live_config(&hub.base_url, API_TOKEN, &hub.ca_pem, poll);
        let (view, cx) = cx.add_window_view(|_window, cx| {
            DesktopShell::with_live_hub(DesktopState::default(), cfg, cx)
                .expect("mount DesktopShell with valid strict-PQ config")
        });
        assert!(
            wait_until(cx, SYNC_TIMEOUT, |cx| {
                view.read_with(cx, |shell, _| {
                    shell.state().connection == ConnectionState::Connected
                        && shell.state().nodes.len() == 2
                        && shell.state().last_error.is_none()
                })
            }),
            "timed out waiting for recovery against strict PQ Hub"
        );
        drop(view);
    }

    hub.stop();
    drop(hub);
}
