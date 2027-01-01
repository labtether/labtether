use super::*;

fn node(asset_id: &str, name: &str, status: &str) -> NodeSummary {
    NodeSummary {
        asset_id: asset_id.to_owned(),
        name: name.to_owned(),
        status: status.to_owned(),
        platform: "linux".to_owned(),
        capabilities: Vec::new(),
        last_seen_unix: 1,
    }
}

fn alert(asset_id: &str, active: bool, acknowledged: bool, updated_unix: i64) -> AlertSummary {
    AlertSummary {
        asset_id: asset_id.to_owned(),
        asset_name: asset_id.to_owned(),
        summary: "Disk usage is 91%".to_owned(),
        active,
        acknowledged,
        updated_unix,
    }
}

/// Risk: the panel keeps showing, and acting on, a device that is gone after a refresh, or a
/// device in trouble is buried below healthy ones.
#[test]
fn devices_list_problems_first_and_drop_a_lost_selection() {
    let mut state = DesktopState::default();
    state.select_node(Some("removed".to_owned()));
    state.set_nodes(vec![
        node("b", "app01", "online"),
        node("a", "nas01", "degraded"),
        node("c", "win01", "offline"),
        node("d", "pi01", ""),
    ]);
    assert!(state.selected_asset_id.is_none());
    let names: Vec<_> = state.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["win01", "nas01", "pi01", "app01"]);

    state.select_node(Some("a".to_owned()));
    state.set_nodes(vec![node("a", "nas01", "online")]);
    assert_eq!(state.selected_node().unwrap().name, "nas01");

    state.search_devices(" NAS ");
    assert_eq!(state.nodes.shown_count(), 1);
    state.filter_devices(ListFilter::Narrow);
    assert_eq!(state.nodes.shown_count(), 0);
}

/// Risk: the Dashboard counts a device that has not checked in as offline, or counts alerts
/// that somebody already acknowledged.
#[test]
fn counts_keep_unknown_devices_and_handled_alerts_apart() {
    let mut state = DesktopState::default();
    state.set_nodes(vec![
        node("n1", "nas01", "online"),
        node("n2", "pve01", "healthy"),
        node("n3", "pve02", "degraded"),
        node("n4", "mac01", "offline"),
        node("n5", "pi01", ""),
    ]);
    state.set_alerts(vec![
        alert("n3", true, false, 200),
        alert("n4", true, true, 150),
        alert("n1", false, false, 100),
    ]);
    let counts = state.fleet_counts();
    assert_eq!(
        (
            counts.online,
            counts.degraded,
            counts.offline,
            counts.unknown
        ),
        (2, 1, 1, 1)
    );
    assert_eq!(counts.active_alerts, 1);
    assert_eq!(state.alerts.shown_count(), 1);
    state.alerts.set_filter(AlertFilter::WithAcknowledged);
    assert_eq!(state.alerts.shown_count(), 2);
    assert!(state.open_alert_of("n3").is_some() && state.open_alert_of("n4").is_none());
}

/// Risk: after switching to another Hub, devices or alerts of the first Hub stay on screen and
/// an action is sent about a machine the new Hub does not know.
#[test]
fn switching_the_hub_forgets_everything_the_last_one_sent() {
    let mut state = DesktopState::default();
    state.mark_connected(100);
    state.set_nodes(vec![node("n1", "nas01", "online")]);
    state.set_alerts(vec![alert("n1", true, false, 100)]);
    state.select_page(Page::Alerts);
    state.clear_hub_data();
    assert!(state.nodes.is_empty() && state.alerts.is_empty() && !state.has_synced());
    assert_eq!(state.active_page, Page::Alerts);
}

/// Risk: a page is left out of the sidebar and cannot be opened with the mouse.
#[test]
fn the_sidebar_holds_every_page_once() {
    let listed: Vec<Page> = Page::SIDEBAR
        .into_iter()
        .flatten()
        .flat_map(|section| section.pages.iter().copied())
        .collect();
    assert_eq!(listed.len(), Page::ALL.len());
    assert!(Page::ALL.iter().all(|page| listed.contains(page)));
}

/// Risk: a person disables their own account or the last admin, and nobody can manage the Hub.
#[test]
fn nobody_can_lock_themselves_or_everyone_out() {
    let user = |id: &str, role: &str, disabled| UserItem {
        id: id.to_owned(),
        username: id.to_owned(),
        role: role.to_owned(),
        disabled,
        ..UserItem::default()
    };
    let disable = |id: &str| HubAction::SetUserEnabled(Target::new(id, id), false);
    let mut state = DesktopState::default();
    let users = |bob_disabled| {
        vec![
            user("alice", "admin", false),
            user("bob", "admin", bob_disabled),
            user("carol", "viewer", false),
        ]
    };
    state.admin.set_users(users(false));
    assert!(state.allows(&disable("alice")));
    state.admin.set_users(users(true));
    assert!(!state.allows(&disable("alice")) && state.allows(&disable("carol")));

    state.admin.set_users(users(false));
    state.rights = Some(Rights {
        user_id: "alice".to_owned(),
        role: "admin".to_owned(),
        kind: SignInKind::Person,
        scopes: vec!["*".to_owned()],
    });
    assert!(!state.allows(&disable("alice")) && state.allows(&disable("bob")));
}
