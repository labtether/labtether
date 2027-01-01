//! The form for a connection to another server, and the guests behind one.

use labtether_client_core::connections::ConnectionDraft;
use labtether_client_core::hub_records::NodeRecord;
use labtether_client_core::record_edits::RecordDraft;
use labtether_ui_state::{ConnectionTest, GuestAction, Rights, SignInKind};

use super::*;

fn admin_state() -> DesktopState {
    let mut state = connected_state();
    state.rights = Some(Rights {
        user_id: String::new(),
        role: "admin".to_owned(),
        kind: SignInKind::HubToken,
        scopes: Vec::new(),
    });
    state
}

fn sent(hub: &FakeHub, at: usize) -> (u64, ConnectionDraft) {
    match hub.forms.lock().unwrap()[at].clone() {
        (
            id,
            FormRequest::SaveRecord {
                draft: RecordDraft::Connection(draft),
                ..
            },
        ) => (id, draft),
        (_, other) => panic!("sent {other:?}"),
    }
}

/// Risk: a certificate that nobody knows is accepted without a person who looked at it, or the
/// form closes and says that the connection was added although the Hub did not save it.
#[gpui::test]
fn an_unknown_certificate_is_shown_and_trusted_by_hand(cx: &mut TestAppContext) {
    let (view, hub, answers, cx) = mount(admin_state(), cx);
    click(cx, "nav-settings");
    click(cx, "new-connection");
    click(cx, "form-name");
    cx.simulate_input("Rack");
    click(cx, "form-address");
    cx.simulate_input("pve01:8006");
    click(cx, "form-token-id");
    cx.simulate_input("labtether@pve!hub");
    click(cx, "form-secret");
    cx.simulate_input("demo-secret");
    click(cx, "form-submit");
    let (id, draft) = sent(&hub, 0);
    assert_eq!((draft.fingerprint, draft.ca_cert_pem), (None, None));

    let shown = "AB:".repeat(31) + "AB";
    let test = ConnectionTest {
        error: Some("No known authority signed the certificate of pve01.".to_owned()),
        field: Some("ca_cert_pem".to_owned()),
        fingerprint: Some(shown.clone()),
        ..ConnectionTest::default()
    };
    let result = Ok(FormAnswer::ConnectionTest(test));
    assert!(answers.send(HubUpdate::FormDone { id, result }).is_ok());
    cx.run_until_parked();
    assert!(cx.debug_bounds("form-error").is_some());
    view.read_with(cx, |shell, _| {
        assert!(matches!(shell.state().dialog, Some(Dialog::Form(_))));
    });
    click(cx, "trust-certificate");
    assert!(cx.debug_bounds("form-error").is_none());
    click(cx, "form-submit");
    let (_, draft) = sent(&hub, 1);
    assert_eq!(draft.fingerprint, Some(shown));
    assert_eq!(draft.secret.as_deref(), Some("demo-secret"));
}

/// Risk: a guest that is turned off is shown as a fault, cannot be started, or starts without a
/// question.
#[gpui::test]
fn a_stopped_guest_is_started_after_a_question(cx: &mut TestAppContext) {
    let mut state = admin_state();
    let mut guest = NodeRecord::from(NodeSummary {
        platform: "proxmox".to_owned(),
        last_seen_unix: 0,
        ..node("web01", "web01", "stopped")
    });
    guest.source = Some("proxmox".to_owned());
    guest.device_type = Some("vm".to_owned());
    state.set_nodes(vec![guest]);
    let counts = state.fleet_counts();
    assert_eq!((counts.offline, counts.stopped), (0, 1));
    let (_, hub, _, cx) = mount(state, cx);
    click(cx, "nav-devices");
    click(cx, "device-row-web01");
    click(cx, "guest-power");
    assert!(hub.sent.lock().unwrap().is_empty());
    click(cx, "dialog-confirm");
    let action = hub.sent.lock().unwrap()[0].clone();
    assert!(matches!(action, HubAction::Guest(_, GuestAction::Start)));
}

/// Risk: Unraid cannot be picked in the connection form or asks for a token ID it does not use.
#[gpui::test]
fn unraid_connection_form_omits_token_id_and_submits_api_key(cx: &mut TestAppContext) {
    let (_, hub, _, cx) = mount(admin_state(), cx);
    click(cx, "nav-settings");
    click(cx, "new-connection");
    click(cx, "server-unraid");
    assert!(cx.debug_bounds("form-token-id").is_none());
    click(cx, "form-name");
    cx.simulate_input("Unraid");
    click(cx, "form-address");
    cx.simulate_input("unraid01.example.test");
    click(cx, "form-secret");
    cx.simulate_input("unraid-api-key");
    click(cx, "form-submit");
    let (_, draft) = sent(&hub, 0);
    assert_eq!(draft.kind, Some(labtether_ui_state::ConnectionKind::Unraid));
    assert_eq!(draft.token_id, None);
    assert_eq!(draft.secret.as_deref(), Some("unraid-api-key"));
}

/// Risk: an Unraid VM does not offer guest start controls or starts without confirmation.
#[gpui::test]
fn a_stopped_unraid_vm_is_started_after_a_question(cx: &mut TestAppContext) {
    let mut state = admin_state();
    let mut vm = NodeRecord::from(NodeSummary {
        platform: "unraid".to_owned(),
        last_seen_unix: 0,
        ..node("unraid-vm", "haos", "stopped")
    });
    vm.source = Some("unraid".to_owned());
    vm.device_type = Some("vm".to_owned());
    state.set_nodes(vec![vm]);

    let (_, hub, _, cx) = mount(state, cx);
    click(cx, "nav-devices");
    click(cx, "device-row-unraid-vm");
    click(cx, "guest-power");
    assert!(hub.sent.lock().unwrap().is_empty());
    click(cx, "dialog-confirm");
    let action = hub.sent.lock().unwrap()[0].clone();
    assert!(matches!(action, HubAction::Guest(_, GuestAction::Start)));
}

/// Risk: an admin finds no way to remove a device that is gone, it goes without a question, or
/// the app offers it for a device that the Hub would refuse.
#[gpui::test]
fn only_a_device_whose_agent_is_gone_can_be_removed(cx: &mut TestAppContext) {
    let seen = |id, platform: &str, source: &str, connected| {
        let mut record = NodeRecord::from(NodeSummary {
            platform: platform.to_owned(),
            ..node(id, id, if connected { "online" } else { "offline" })
        });
        record.source = Some(source.to_owned());
        record.connected = connected;
        record
    };
    let mut state = admin_state();
    state.set_nodes(vec![
        seen("old01", "linux", "agent", false),
        seen("nas01", "linux", "agent", true),
        seen("vm01", "proxmox", "proxmox", false),
        seen("box01", "docker", "docker", false),
    ]);
    let (view, hub, answers, cx) = mount(state, cx);
    click(cx, "nav-devices");
    for row in [
        "device-row-nas01",
        "device-row-vm01",
        "device-row-box01",
        "device-row-old01",
    ] {
        click(cx, row);
        click(cx, "device-menu");
        let offered = cx.debug_bounds("device-menu-remove-device").is_some();
        assert_eq!(offered, row == "device-row-old01", "{row}");
        if !offered {
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
    }
    click(cx, "device-menu-remove-device");
    assert!(hub.sent.lock().unwrap().is_empty());
    click(cx, "dialog-confirm");
    let action = hub.sent.lock().unwrap()[0].clone();
    assert!(matches!(&action, HubAction::RemoveDevice(target) if target.id == "old01"));

    // The next list of the Hub is without it, and so is the panel beside the list.
    let nodes = view.read_with(cx, |shell, _| {
        let nodes = shell.state().nodes.iter();
        nodes.filter(|one| one.name != "old01").cloned().collect()
    });
    let (nodes, alerts) = (Some(nodes), None);
    assert!(answers.send(HubUpdate::Fleet { nodes, alerts }).is_ok());
    cx.run_until_parked();
    assert!(cx.debug_bounds("device-row-old01").is_none());
    assert!(cx.debug_bounds("device-detail").is_none());
}
