//! Settings -> Tailscale Serve & Funnel live configuration dialog test.

use labtether_client_core::tailscale::{TailscaleServeMode, TailscaleServeUpdate, TailscaleStatus};
use labtether_ui_state::{Rights, SignInKind};

use super::*;

fn admin_state_with_tailscale() -> DesktopState {
    let mut state = connected_state();
    state.rights = Some(Rights {
        user_id: String::new(),
        role: "admin".to_owned(),
        kind: SignInKind::HubToken,
        scopes: Vec::new(),
    });
    state.admin.tailscale = Some(TailscaleStatus {
        available: true,
        backend_state: "Running".to_owned(),
        dns_name: Some("hub01.taildemo.ts.net".to_owned()),
        tailscale_ips: vec!["100.64.0.10".to_owned()],
        https_available: true,
        funnel_available: true,
        serve_mode: TailscaleServeMode::Off,
        port: 443,
        url: None,
        tls_passthrough: true,
        tls_cert_managed: true,
        cert_expires_unix: Some(1_900_000_000),
        error: None,
    });
    state
}

/// Risk: an admin cannot open the Tailscale dialog or submit a Funnel + port update from Settings.
#[gpui::test]
fn settings_tailscale_dialog_submits_funnel_and_port(cx: &mut TestAppContext) {
    let (_, hub, _, cx) = mount(admin_state_with_tailscale(), cx);
    click(cx, "nav-settings");
    click(cx, "configure-tailscale");
    click(cx, "tailscale-mode-funnel");
    click(cx, "tailscale-port-8443");
    click(cx, "form-submit");

    let sent = hub.forms.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].1,
        FormRequest::SetTailscaleServe(TailscaleServeUpdate {
            mode: TailscaleServeMode::Funnel,
            port: 8443,
        })
    );
}
