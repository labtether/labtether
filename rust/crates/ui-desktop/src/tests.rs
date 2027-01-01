//! The shell with a stand-in for the Hub: what a person clicks and types.

mod connections;
mod consoles;
mod device;
mod docker;
mod files;
mod incidents;
mod recordings;
mod records;
mod sign_in;
mod tailscale;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use labtether_client_core::{AlertSummary, NodeSummary};
use labtether_ui_state::forms::{FormAnswer, FormRequest};
use labtether_ui_state::{
    ConnectionState, DesktopState, Dialog, GroupItem, HubAction, HubFailure, Page,
};
use tokio::sync::mpsc;

use crate::keybindings::register_keybindings;
use crate::{
    Clock, DesktopShell, DockerCommand, FileCommand, HubUpdate, IncidentCommand, PlatformServices,
    Startup, Watch,
};

#[derive(Default)]
struct FakeHub {
    sent: Mutex<Vec<HubAction>>,
    forms: Mutex<Vec<(u64, FormRequest)>>,
    watched: Mutex<Vec<Watch>>,
    files: Mutex<Vec<FileCommand>>,
    docker: Mutex<Vec<DockerCommand>>,
    incidents: Mutex<Vec<IncidentCommand>>,
    terminals: Mutex<Vec<(String, bool)>>,
}

impl PlatformServices for FakeHub {
    fn request_refresh(&self) {}

    fn run(&self, action: HubAction) {
        self.sent.lock().unwrap().push(action);
    }

    fn submit(&self, id: u64, request: FormRequest) {
        self.forms.lock().unwrap().push((id, request));
    }

    fn watch(&self, watch: Watch) {
        self.watched.lock().unwrap().push(watch);
    }

    fn files(&self, command: FileCommand) {
        self.files.lock().unwrap().push(command);
    }

    fn docker(&self, command: DockerCommand) {
        self.docker.lock().unwrap().push(command);
    }

    fn incidents(&self, command: IncidentCommand) {
        self.incidents.lock().unwrap().push(command);
    }

    fn open_terminal(&self, request: crate::terminal::TerminalRequest) {
        self.terminals.lock().unwrap().push(request.test_target());
    }
}

type Answers = mpsc::UnboundedSender<HubUpdate>;

fn mount(
    state: DesktopState,
    cx: &mut TestAppContext,
) -> (
    Entity<DesktopShell>,
    Arc<FakeHub>,
    Answers,
    &mut VisualTestContext,
) {
    cx.update(register_keybindings);
    let hub = Arc::new(FakeHub::default());
    let (answers, updates) = mpsc::unbounded_channel();
    let services = Arc::clone(&hub);
    let (view, cx) = cx.add_window_view(|window, cx| {
        DesktopShell::with_services(state, services, updates, window, cx)
    });
    cx.run_until_parked();
    (view, hub, answers, cx)
}

fn node(id: &str, name: &str, status: &str) -> NodeSummary {
    NodeSummary {
        asset_id: id.to_owned(),
        name: name.to_owned(),
        status: status.to_owned(),
        platform: "linux".to_owned(),
        capabilities: Vec::new(),
        last_seen_unix: 1_797_781_735,
    }
}

fn connected_state() -> DesktopState {
    let mut state = DesktopState::default();
    assert!(state.configure_settings("https://hub01:8443", true));
    state.mark_connected(1_797_781_740);
    state.lists_loaded = true;
    state.set_nodes(vec![
        node("node-pve01", "pve01", "online"),
        node("node-nas01", "nas01", "degraded"),
        node("node-mac01", "mac01", "offline"),
    ]);
    state.set_alerts(vec![AlertSummary {
        asset_id: "node-nas01".to_owned(),
        asset_name: "nas01".to_owned(),
        summary: "nas01 reported status degraded".to_owned(),
        active: true,
        acknowledged: false,
        updated_unix: 1_797_781_740,
    }]);
    state
}

/// The main key of a shortcut: Cmd on macOS, Ctrl elsewhere.
fn main_key(key: &str) -> String {
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    format!("{modifier}-{key}")
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing on screen is called `{selector}`"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

/// A whole press: buttons act when the key comes up.
fn press_enter(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    cx.run_until_parked();
}

/// Risk: an acknowledge that the Hub refused looks done, or its message leaves before a person
/// has read it.
#[gpui::test]
fn an_acknowledge_counts_only_when_the_hub_says_so(cx: &mut TestAppContext) {
    let (view, hub, answers, cx) = mount(connected_state(), cx);
    click(cx, "nav-alerts");
    click(cx, "ack-alert-node-nas01");
    let action = hub.sent.lock().unwrap()[0].clone();
    assert_eq!(action.target().id, "node-nas01");
    view.read_with(cx, |shell, _| {
        assert!(shell.state().is_pending(&action));
        assert_eq!(shell.state().fleet_counts().active_alerts, 1);
    });
    // A second click while the Hub has not answered must not send it again.
    click(cx, "ack-alert-node-nas01");
    assert_eq!(hub.sent.lock().unwrap().len(), 1);

    let result = Err(HubFailure::NoAnswer);
    assert!(
        answers
            .send(HubUpdate::ActionDone { action, result })
            .is_ok()
    );
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    view.read_with(cx, |shell, _| {
        let state = shell.state();
        assert!(state.pending.is_empty());
        let messages: Vec<_> = state.notifications.visible().iter().collect();
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0].message,
            "Could not acknowledge nas01. No answer from hub01:8443."
        );
    });
    click(cx, "toast-dismiss-1");
    view.read_with(cx, |shell, _| {
        assert!(shell.state().notifications.visible().is_empty());
    });
}

/// Risk: devices check in all the time, so the app draws all day and drains a laptop, or a
/// device that goes offline stays "Online" on screen.
#[gpui::test]
fn only_a_visible_change_draws(cx: &mut TestAppContext) {
    let (view, _hub, answers, cx) = mount(connected_state(), cx);
    let draws = Arc::new(Mutex::new(0));
    let seen = Arc::clone(&draws);
    let _watch = cx.update(|_, cx| cx.observe(&view, move |_, _| *seen.lock().unwrap() += 1));
    let now = Clock::system().now_unix();
    let answer = |status: &str, last_seen_unix| {
        let mut nas = node("node-nas01", "nas01", status);
        nas.last_seen_unix = last_seen_unix;
        // The Hub sorts by name, the pages show problems first.
        let mut mac = node("node-mac01", "mac01", "online");
        mac.last_seen_unix = now - 5;
        let nodes = Some(vec![mac.into(), nas.into()]);
        let alerts = Some(Vec::new());
        assert!(answers.send(HubUpdate::Fleet { nodes, alerts }).is_ok());
        cx.run_until_parked();
        *draws.lock().unwrap()
    };
    assert_eq!(answer("online", now - 600), 1);
    assert_eq!(answer("online", now - 9), 2);
    assert_eq!(answer("online", now - 4), 2);
    assert_eq!(answer("offline", now - 4), 3);
    assert_eq!(answer("offline", now - 4), 3);
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.state().nodes[0].last_seen_unix, now - 4);
    });
}

/// Risk: the shortcuts or the palette do nothing, because no element has the keyboard or the
/// palette does not take typing.
#[gpui::test]
fn the_keyboard_finds_a_device_and_moves_between_pages(cx: &mut TestAppContext) {
    let (view, _hub, _answers, cx) = mount(connected_state(), cx);
    let page = |view: &Entity<DesktopShell>, cx: &mut VisualTestContext| {
        view.read_with(cx, |shell, _| shell.state().active_page)
    };

    cx.simulate_keystrokes(&main_key("2"));
    assert_eq!(page(&view, cx), Page::Alerts);
    cx.simulate_keystrokes(&main_key(","));
    assert_eq!(page(&view, cx), Page::Settings);

    cx.simulate_keystrokes(&main_key("k"));
    cx.simulate_input("01");
    view.read_with(cx, |shell, _| {
        assert!(shell.state().palette.open);
        assert_eq!(shell.state().palette.query, "01");
    });
    cx.simulate_keystrokes("down enter");
    view.read_with(cx, |shell, _| {
        assert!(!shell.state().palette.open);
        assert_eq!(shell.state().active_page, Page::Devices);
        // mac01, nas01 and pve01 match equally well, so they are in name order.
        assert_eq!(
            shell.state().selected_asset_id.as_deref(),
            Some("node-nas01")
        );
    });

    // Escape closes the palette first and the detail panel after that.
    cx.simulate_keystrokes(&main_key("k"));
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |shell, _| {
        assert!(!shell.state().palette.open);
        assert!(shell.state().selected_asset_id.is_some());
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |shell, _| {
        assert!(shell.state().selected_asset_id.is_none())
    });

    cx.simulate_keystrokes(&main_key("f"));
    cx.simulate_input("PVE");
    view.read_with(cx, |shell, _| {
        let shown: Vec<_> = shell.state().nodes.shown().collect();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].name, "pve01");
    });

    // With a dialog open, the shortcut must not put typing in the page behind it.
    click(cx, "add-device");
    view.read_with(cx, |shell, _| assert!(shell.state().dialog.is_some()));
    cx.simulate_keystrokes(&main_key("f"));
    cx.simulate_input("01");
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.state().nodes.shown().count(), 1);
    });
}

/// Risk: Enter in a confirm dialog carries out something that a person has not read, or Tab
/// moves the keyboard to the page behind it.
#[gpui::test]
fn a_confirm_dialog_starts_on_cancel_and_keeps_the_keyboard(cx: &mut TestAppContext) {
    let mut state = connected_state();
    state
        .admin
        .set_enrollment_tokens(vec![labtether_ui_state::EnrollmentTokenItem {
            id: "t1".to_owned(),
            label: "rack-a".to_owned(),
            expires_unix: i64::from(u32::MAX),
            used_unix: None,
            used_by: None,
            revoked: false,
        }]);
    let (view, hub, _answers, cx) = mount(state, cx);
    click(cx, "nav-settings");
    click(cx, "page-tab-security");

    click(cx, "revoke-token-t1");
    assert!(cx.debug_bounds("confirm-dialog").is_some());
    press_enter(cx);
    view.read_with(cx, |shell, _| assert_eq!(shell.state().dialog, None));
    assert!(hub.sent.lock().unwrap().is_empty());

    click(cx, "revoke-token-t1");
    // Cancel, Revoke, Cancel, Revoke.
    cx.simulate_keystrokes("tab tab tab");
    press_enter(cx);
    assert_eq!(hub.sent.lock().unwrap().len(), 1);
}

/// Risk: a wrong address closes the form as if it had worked, so a person never learns why the
/// app stays empty, or the working Hub is dropped for one that does not answer.
#[gpui::test]
fn the_connection_form_stays_open_until_the_hub_answers(cx: &mut TestAppContext) {
    let (view, _hub, _answers, cx) = mount(connected_state(), cx);
    click(cx, "nav-settings");
    click(cx, "edit-connection");
    // The address is selected, so typing replaces it.
    cx.simulate_input("bad host");
    cx.simulate_keystrokes("enter");
    let error = |view: &Entity<DesktopShell>, cx: &mut VisualTestContext| {
        view.read_with(cx, |shell, _| {
            assert_eq!(shell.state().dialog, Some(Dialog::Connection));
            let error = shell.state().connect_form.error.as_ref();
            error.map(|error| error.message.clone())
        })
    };
    assert_eq!(
        error(&view, cx).as_deref(),
        Some("The Hub address cannot contain spaces.")
    );
    cx.simulate_keystrokes(&main_key("a"));
    cx.simulate_input("hub02");
    cx.simulate_keystrokes("enter");
    assert_eq!(error(&view, cx).as_deref(), Some("Enter the API token."));

    cx.simulate_keystrokes("escape");
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.state().dialog, None);
        assert_eq!(shell.state().settings.hub_url, "https://hub01:8443");
        assert_eq!(shell.state().connection, ConnectionState::Connected);
    });
}

/// Risk: Escape in an open menu also closes the panel behind it, or a form without text fields
/// cannot be sent with the keyboard.
#[gpui::test]
fn escape_closes_only_the_menu_and_enter_sends_a_silence(cx: &mut TestAppContext) {
    let mut state = connected_state();
    state.infra.set_groups(vec![GroupItem {
        id: "g1".to_owned(),
        name: "Storage".to_owned(),
        ..GroupItem::default()
    }]);
    state.infra.selected_group_id = Some("g1".to_owned());
    let (view, hub, answers, cx) = mount(state, cx);
    click(cx, "nav-settings");
    click(cx, "page-tab-groups");
    click(cx, "group-menu");
    assert!(cx.debug_bounds("group-menu-start-maintenance").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("group-menu-start-maintenance").is_none());
    assert!(cx.debug_bounds("group-detail").is_some());

    click(cx, "group-silence");
    press_enter(cx);
    let (id, request) = hub.forms.lock().unwrap()[0].clone();
    assert!(matches!(request, FormRequest::OpenGroupWindow { .. }));
    let result = Ok(FormAnswer::Done);
    assert!(answers.send(HubUpdate::FormDone { id, result }).is_ok());
    cx.run_until_parked();
    view.read_with(cx, |shell, _| {
        let said = &shell.state().notifications.visible()[0].message;
        assert_eq!(said, "Alerts silenced for Storage.");
    });
}

/// Risk: two people edit one group, and what one of them typed is lost, or saving it takes back
/// what the other changed.
#[gpui::test]
fn a_group_that_someone_else_changed_keeps_what_was_typed(cx: &mut TestAppContext) {
    let group = |name: &str, words: &str, members: &[&str], version: &str| GroupItem {
        id: "g1".to_owned(),
        name: name.to_owned(),
        description: words.to_owned(),
        member_ids: members.iter().map(|&id| id.to_owned()).collect(),
        version: version.to_owned(),
        ..GroupItem::default()
    };
    let mut state = connected_state();
    state
        .infra
        .set_groups(vec![group("Storage", "Disks", &["node-nas01"], "v1")]);
    state.infra.selected_group_id = Some("g1".to_owned());
    let (view, hub, answers, cx) = mount(state, cx);
    click(cx, "nav-settings");
    click(cx, "page-tab-groups");
    click(cx, "group-edit");
    cx.simulate_keystrokes(&main_key("a"));
    cx.simulate_input("Rack B");
    cx.simulate_keystrokes("enter");
    let sent = |at: usize| match hub.forms.lock().unwrap()[at].clone() {
        (id, FormRequest::ChangeGroup { edit, .. }) => (id, edit),
        (_, other) => panic!("sent {other:?}"),
    };
    let (id, edit) = sent(0);
    assert_eq!(edit.name.as_deref(), Some("Rack B"));
    assert_eq!(edit.version, "v1");
    // Only the name was changed, so only the name is sent.
    assert_eq!((edit.description, edit.asset_ids), (None, None));

    // The new state of the group comes before the answer.
    view.update(cx, |shell, _| {
        let members = ["node-nas01", "node-pve01"];
        let now = group("Rack A", "All disks", &members, "v2");
        shell.state.infra.set_groups(vec![now]);
    });
    let result = Err(HubFailure::GroupChanged);
    assert!(answers.send(HubUpdate::FormDone { id, result }).is_ok());
    cx.run_until_parked();
    view.update(cx, |shell, _| {
        let error = shell.state.form_mut().and_then(|form| form.error.clone());
        assert_eq!(
            error.map(|error| error.message).as_deref(),
            Some("Someone else changed this group. Check it and save again.")
        );
    });
    cx.simulate_keystrokes("enter");
    let (id, edit) = sent(1);
    assert_eq!(edit.name.as_deref(), Some("Rack B"));
    assert_eq!(edit.version, "v2");
    // What the other person changed stays.
    assert_eq!((edit.description, edit.asset_ids), (None, None));
    let result = Ok(FormAnswer::Done);
    assert!(answers.send(HubUpdate::FormDone { id, result }).is_ok());
    cx.run_until_parked();
    view.read_with(cx, |shell, _| assert_eq!(shell.state().dialog, None));
}

/// Risk: a new install opens on a page without a way to set up the Hub, or shows a problem it
/// does not have.
#[gpui::test]
fn a_new_install_asks_for_the_hub(cx: &mut TestAppContext) {
    cx.update(register_keybindings);
    let (view, cx) =
        cx.add_window_view(|window, cx| DesktopShell::open(Startup::default(), window, cx));
    cx.run_until_parked();
    cx.simulate_input("hub01");
    view.read_with(cx, |shell, cx| {
        assert_eq!(shell.inputs.hub_address.read(cx).text(), "hub01");
        assert_eq!(shell.state().connection, ConnectionState::NotConnected);
    });
    assert!(cx.debug_bounds("connect-submit").is_some());
    assert!(cx.debug_bounds("problem-banner").is_none());
}
