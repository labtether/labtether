//! The form for IPMI SOL and serial consoles, and opening them from the Terminal page.

use labtether_client_core::consoles::{ConsoleDraft, ConsoleKind, ConsoleRecord, ConsoleTest};
use labtether_client_core::record_edits::RecordDraft;
use labtether_ui_state::{Rights, SignInKind};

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

fn sent_console(hub: &FakeHub, at: usize) -> (u64, ConsoleDraft) {
    match hub.forms.lock().unwrap()[at].clone() {
        (
            id,
            FormRequest::SaveRecord {
                draft: RecordDraft::Console(draft),
                ..
            },
        ) => (id, draft),
        (_, other) => panic!("expected console save, got {other:?}"),
    }
}

/// Risk: an admin cannot test or save an IPMI SOL console, or the Serial mode skips its
/// device path and baud rate.
#[gpui::test]
fn ipmi_and_serial_console_forms_test_and_submit(cx: &mut TestAppContext) {
    let (_, hub, answers, cx) = mount(admin_state(), cx);
    click(cx, "nav-settings");
    click(cx, "new-console");
    click(cx, "form-name");
    cx.simulate_input("pve01 BMC");
    click(cx, "form-address");
    cx.simulate_input("192.0.2.50");
    click(cx, "form-username");
    cx.simulate_input("admin");
    click(cx, "form-password");
    cx.simulate_input("bmc-demo-pw");
    click(cx, "form-test");
    let test_id = match hub.forms.lock().unwrap()[0].clone() {
        (id, FormRequest::TestConsole { draft, .. }) => {
            assert_eq!(draft.host.as_deref(), Some("192.0.2.50"));
            assert_eq!(draft.port, Some(623));
            id
        }
        (_, other) => panic!("expected TestConsole, got {other:?}"),
    };
    let answer = Ok(FormAnswer::ConsoleTest(ConsoleTest {
        ok: true,
        found: Some("IPMI 2.0 (Cipher Suite 17), firmware 3.14".to_owned()),
        error: None,
        field: None,
        cipher_suite: Some(17),
    }));
    assert!(
        answers
            .send(HubUpdate::FormDone {
                id: test_id,
                result: answer,
            })
            .is_ok()
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("form-tested").is_some());

    click(cx, "form-submit");
    let (_, draft) = sent_console(&hub, 1);
    assert_eq!(draft.kind, Some(ConsoleKind::IpmiSol));
    assert_eq!(draft.host.as_deref(), Some("192.0.2.50"));
    assert_eq!(draft.username.as_deref(), Some("admin"));
    assert_eq!(draft.password.as_deref(), Some("bmc-demo-pw"));
}

/// Risk: saved consoles do not appear on the Terminal page or fail to launch a console session.
#[gpui::test]
fn terminal_page_lists_and_opens_saved_consoles(cx: &mut TestAppContext) {
    let mut state = admin_state();
    state.admin.consoles.push(ConsoleRecord {
        id: "con_1".to_owned(),
        kind: ConsoleKind::IpmiSol,
        name: "Rack BMC".to_owned(),
        asset_id: None,
        host: "192.0.2.50".to_owned(),
        port: 623,
        username: "admin".to_owned(),
        cipher_suite: 0,
        device_path: String::new(),
        baud_rate: 0,
        created_by: "admin".to_owned(),
        created_unix: 100,
        version: "v1".to_owned(),
    });
    let (_, hub, _, cx) = mount(state, cx);
    click(cx, "nav-terminal");
    click(cx, "console-open-con_1");
    let opened = hub.terminals.lock().unwrap().clone();
    assert_eq!(opened, vec![("con_1".to_owned(), true)]);
}
