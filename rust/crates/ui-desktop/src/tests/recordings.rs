//! Recordings on the Audit Log page.

use gpui::TestAppContext;
use labtether_client_core::recordings::{RecordingList, RecordingRecord, RecordingSettings};
use labtether_ui_state::forms::FormRequest;
use labtether_ui_state::{HubAction, Page, Rights, SignInKind};

use super::{click, connected_state, mount};

fn list() -> RecordingList {
    let recording = |id: &str, end: &str| RecordingRecord {
        id: id.to_owned(),
        kind: "remote_view".to_owned(),
        asset_id: "node-nas01".to_owned(),
        asset_name: "nas01".to_owned(),
        actor: "usr_1".to_owned(),
        started_unix: 1_797_781_000,
        duration_ms: 65_000,
        bytes: 4_000_000,
        end: end.to_owned(),
    };
    RecordingList {
        recordings: vec![recording("rec-2", ""), recording("rec-1", "finished")],
        settings: RecordingSettings {
            enabled: false,
            keep_days: 45,
            max_size_mb: 5_120,
        },
        used_bytes: 8_000_000,
    }
}

/// Risk: opening the settings and saving turns recording on, or changes a limit that nobody
/// touched. Or a person can delete a recording that goes on, which the Hub refuses.
#[gpui::test]
fn only_what_a_person_chose_changes(cx: &mut TestAppContext) {
    let mut state = connected_state();
    state.admin.recordings = Some(list());
    let (_view, hub, _answers, cx) = mount(state, cx);
    click(cx, "nav-settings");
    click(cx, "page-tab-audit-log");
    click(cx, "tab-recordings");
    click(cx, "recording-settings");
    click(cx, "recording-on");
    click(cx, "form-submit");
    let (_, request) = hub.forms.lock().unwrap()[0].clone();
    let now = list().settings;
    let wanted = RecordingSettings {
        enabled: true,
        ..now
    };
    assert_eq!(request, FormRequest::ChangeRecording { now, wanted });

    // The Hub keeps a recording that goes on.
    assert!(cx.debug_bounds("recording-menu-rec-1").is_some());
    assert!(cx.debug_bounds("recording-menu-rec-2").is_none());
}

/// Risk: an operator, who may open terminals, reads what others did in theirs.
#[gpui::test]
fn only_an_admin_gets_to_the_recordings(cx: &mut TestAppContext) {
    for (role, shows) in [("admin", true), ("operator", false), ("viewer", false)] {
        let rights = Rights {
            user_id: "u1".to_owned(),
            role: role.to_owned(),
            kind: SignInKind::Person,
            scopes: Vec::new(),
        };
        let delete = HubAction::DeleteRecording(labtether_ui_state::Target::new("rec-1", "it"));
        assert_eq!(rights.allows(&delete), shows, "{role}");
        let mut state = connected_state();
        state.rights = Some(rights);
        state.admin.recordings = Some(list());
        state.admin.recordings_on_screen = true;
        let (view, _hub, _answers, cx) = mount(state, cx);
        // An operator has no menu entry for it, and an old link still leads there.
        view.update(cx, |shell, cx| shell.select_page(Page::AuditLog, cx));
        cx.run_until_parked();
        let row = cx.debug_bounds("recording-row-rec-1");
        assert_eq!(row.is_some(), shows, "{role}");
    }
}
