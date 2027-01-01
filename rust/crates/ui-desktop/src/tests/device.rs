//! The view of one device: what it shows, what it asks for and what it changes.

use labtether_ui_state::device_details::{DeviceList, ProcessRecord};
use labtether_ui_state::forms::{AddDevice, Form, IssuedToken};
use labtether_ui_state::{
    DeviceAction, DevicePart, EnrollmentTokenItem, NodeMetrics, NodeRecord, PartData, PartQuery,
    RuleBreach,
};

use super::*;

/// `nas01` with an agent that can list and stop processes, and `mac01`, which is offline.
fn state_with_agents() -> DesktopState {
    let mut state = connected_state();
    let mut nas: NodeRecord = node("node-nas01", "nas01", "online").into();
    nas.connected = true;
    nas.summary.capabilities = ["processes", "process.stop", "disks"]
        .map(str::to_owned)
        .into();
    nas.metrics = Some(NodeMetrics {
        cpu_percent: Some(97.0),
        ..NodeMetrics::default()
    });
    nas.breaches = vec![RuleBreach {
        rule: "Busy".to_owned(),
        metric: "cpu_percent".to_owned(),
        comparator: "gt".to_owned(),
        threshold: 90.0,
        severity: "warning".to_owned(),
        since_unix: 1_797_781_000,
    }];
    let mac: NodeRecord = node("node-mac01", "mac01", "offline").into();
    let mut quiet: NodeRecord = node("node-pve01", "pve01", "online").into();
    quiet.summary.capabilities = vec!["processes".to_owned()];
    quiet.connected = true;
    state.set_alerts(Vec::<AlertSummary>::new());
    state.set_nodes(vec![nas, mac, quiet]);
    state
}

fn asked(hub: &FakeHub) -> Option<PartQuery> {
    let watched = hub.watched.lock().unwrap();
    let query = watched.last().and_then(|watch| watch.device.clone());
    query.map(|query| query.part)
}

/// Risk: a browser window that is narrower than a page squeezes the name of a device away.
#[gpui::test]
fn a_page_keeps_its_width_in_a_narrow_window(cx: &mut TestAppContext) {
    let (_view, _hub, _answers, cx) = mount(state_with_agents(), cx);
    cx.simulate_resize(gpui::size(gpui::px(390.0), gpui::px(800.0)));
    click(cx, "nav-devices");
    let row = cx.debug_bounds("device-row-node-nas01").unwrap();
    assert!(row.size.width > gpui::px(600.0), "{row:?}");
}

/// Risk: a click stops a process without a question or stops another one than the row says, or
/// the list still shows it as if nothing happened.
#[gpui::test]
fn a_process_is_stopped_by_name_after_a_question(cx: &mut TestAppContext) {
    let (view, hub, answers, cx) = mount(state_with_agents(), cx);
    click(cx, "nav-devices");
    assert_eq!(asked(&hub), None);
    click(cx, "device-row-node-nas01");
    click(cx, "device-open");
    assert!(matches!(asked(&hub), Some(PartQuery::History(_))));
    click(cx, "device-part-processes");
    assert!(matches!(asked(&hub), Some(PartQuery::Processes(_))));

    let query = hub.watched.lock().unwrap().last().unwrap().device.clone();
    let query = query.unwrap();
    let nginx = ProcessRecord {
        pid: 4242,
        name: "nginx".to_owned(),
        ..ProcessRecord::default()
    };
    let list = DeviceList {
        rows: vec![nginx],
        total: None,
    };
    let result = Ok(PartData::Processes(list));
    let update = HubUpdate::Device { query, result };
    assert!(answers.send(update).is_ok());
    cx.run_until_parked();

    click(cx, "process-4242");
    click(cx, "process-4242-stop");
    assert!(cx.debug_bounds("confirm-dialog").is_some());
    assert!(hub.sent.lock().unwrap().is_empty());
    // From Cancel to Stop.
    cx.simulate_keystrokes("tab");
    press_enter(cx);
    let action = hub.sent.lock().unwrap()[0].clone();
    let HubAction::Device(DeviceAction::StopProcess {
        pid, name, force, ..
    }) = &action
    else {
        panic!("sent {action:?}");
    };
    assert_eq!((*pid, name.as_str(), *force), (4242, "nginx", false));

    let before = hub.watched.lock().unwrap().last().unwrap().device.clone();
    let said = "nas01 could not stop nginx: It is still running.".to_owned();
    let result = Err(HubFailure::Said(said.clone()));
    assert!(
        answers
            .send(HubUpdate::ActionDone { action, result })
            .is_ok()
    );
    cx.run_until_parked();
    let after = hub.watched.lock().unwrap().last().unwrap().device.clone();
    assert_ne!(before, after, "the processes are asked for again");
    view.read_with(cx, |shell, _| {
        let toasts = shell.state().notifications.visible();
        assert_eq!(toasts.last().unwrap().message, said);
    });

    // Nothing is asked for once the view is closed.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(asked(&hub), None);
    assert!(cx.debug_bounds("device-detail").is_some());
}

/// Risk: the view offers what the agent cannot do, or asks a device that is not there and
/// shows old rows as if it were.
#[gpui::test]
fn a_device_shows_only_what_its_agent_can_do(cx: &mut TestAppContext) {
    let (view, hub, answers, cx) = mount(state_with_agents(), cx);
    let open = |cx: &mut VisualTestContext, id: &'static str| {
        view.update(cx, |shell, cx| shell.open_device_view(id, cx));
        cx.run_until_parked();
    };
    open(cx, "node-pve01");
    assert!(cx.debug_bounds("device-part-processes").is_some());
    assert!(cx.debug_bounds("device-part-disks").is_none());
    click(cx, "device-part-processes");
    let query = hub.watched.lock().unwrap().last().unwrap().device.clone();
    let list = DeviceList {
        rows: vec![ProcessRecord {
            pid: 7,
            name: "sshd".to_owned(),
            ..ProcessRecord::default()
        }],
        total: None,
    };
    let query = query.unwrap();
    let result = Ok(PartData::Processes(list));
    assert!(answers.send(HubUpdate::Device { query, result }).is_ok());
    cx.run_until_parked();
    assert!(cx.debug_bounds("process-row-7").is_some());
    assert!(cx.debug_bounds("process-7").is_none(), "it cannot stop one");

    // The history of an offline device is with the Hub. The rest is only on the device.
    open(cx, "node-mac01");
    assert!(matches!(asked(&hub), Some(PartQuery::History(_))));
    view.update(cx, |shell, cx| {
        shell.open_device_part(DevicePart::Processes, cx);
    });
    cx.run_until_parked();
    assert_eq!(asked(&hub), None);
}

/// Risk: a device that breaks an alert rule of the Hub is not under the problems.
#[gpui::test]
fn a_device_that_breaks_an_alert_rule_needs_attention(cx: &mut TestAppContext) {
    let (_view, _hub, _answers, cx) = mount(state_with_agents(), cx);
    assert!(cx.debug_bounds("attention-row-node-nas01").is_some());
    assert!(cx.debug_bounds("attention-row-node-mac01").is_some());
    assert!(cx.debug_bounds("attention-row-node-pve01").is_none());
    click(cx, "attention-row-node-nas01");
    assert!(cx.debug_bounds("device-open").is_some());
}

/// Risk: a person copies a command that no longer works, or its token stays on the screen after
/// a device has used it.
#[gpui::test]
fn a_command_that_is_used_or_too_old_is_not_shown(cx: &mut TestAppContext) {
    let (view, _hub, _answers, cx) = mount(connected_state(), cx);
    let mut show = |expires_unix, used_by: Option<&str>| {
        let form = AddDevice {
            hub_url: "https://192.0.2.10:8443".to_owned(),
            token: Some(IssuedToken {
                id: "t1".to_owned(),
                secret: "a-token".to_owned(),
                expires_unix,
            }),
            ..AddDevice::default()
        };
        let token = EnrollmentTokenItem {
            id: "t1".to_owned(),
            label: String::new(),
            expires_unix,
            used_unix: used_by.map(|_| 1),
            used_by: used_by.map(str::to_owned),
            revoked: false,
        };
        view.update_in(cx, |shell, window, cx| {
            shell.state.admin.set_enrollment_tokens(vec![token]);
            shell.open_form(Form::AddDevice(form), window, cx);
        });
        cx.run_until_parked();
        ["copy-command", "new-command", "add-device-progress"]
            .map(|part| cx.debug_bounds(part).is_some())
    };
    let later = i64::from(u32::MAX);
    assert_eq!(show(later, None), [true, false, true]);
    assert_eq!(show(1, None), [false, true, true]);
    assert_eq!(show(later, Some("nas01")), [false, false, true]);
}
