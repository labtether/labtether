//! Pages, panes and the sidebar scroll in a window too short for their content.

use gpui::{
    Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size,
};
use labtether_client_core::NodeSummary;
use labtether_ui_desktop::DesktopShell;
use labtether_ui_state::{ContainerItem, ContainerStatus, DesktopState, Page};

const WINDOW_HEIGHT: f32 = 700.0;

fn state_with(devices: usize) -> DesktopState {
    let mut state = DesktopState::default();
    state.mark_connected(1_797_781_740);
    state.lists_loaded = true;
    state.set_nodes(
        (0..devices)
            .map(|i| NodeSummary {
                asset_id: format!("node-{i:02}"),
                name: format!("node{i:02}"),
                status: "online".to_owned(),
                platform: "linux".to_owned(),
                capabilities: Vec::new(),
                last_seen_unix: 1_797_781_735,
            })
            .collect(),
    );
    state.infra.set_containers(
        (0..60)
            .map(|i| ContainerItem {
                id: format!("ctr-{i:02}"),
                name: format!("app{i:02}"),
                host_id: "node-00".to_owned(),
                host_name: "node00".to_owned(),
                image: "app:1".to_owned(),
                status: ContainerStatus::Running,
                detail: "Up 10 days".to_owned(),
                ..ContainerItem::default()
            })
            .collect(),
    );
    state
}

fn bottom_of(cx: &mut VisualTestContext, selector: &'static str) -> f32 {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no bounds for `{selector}`"));
    f32::from(bounds.bottom())
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no bounds for `{selector}`"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn scroll_down(cx: &mut VisualTestContext, x: f32, y: f32) {
    let position = point(px(x), px(y));
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.0), px(-300_000.0))),
        ..Default::default()
    });
    cx.run_until_parked();
}

/// Risk: rows past the bottom of the window cannot be read or clicked, or scrolling a list
/// carries the header, the page title or the detail panel out of view.
#[gpui::test]
fn long_pages_scroll_to_their_last_row(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| DesktopShell::new(state_with(60), window, cx));
    cx.simulate_resize(size(px(1_000.0), px(WINDOW_HEIGHT)));
    cx.run_until_parked();

    click(cx, "nav-devices");
    let header = bottom_of(cx, "header-bar");
    click(cx, "device-row-node-00");
    let detail = bottom_of(cx, "device-detail");
    assert!(detail <= WINDOW_HEIGHT);
    assert!(cx.debug_bounds("device-row-node-59").is_none());
    scroll_down(cx, 400.0, 400.0);
    assert!(bottom_of(cx, "device-row-node-59") <= WINDOW_HEIGHT);
    click(cx, "device-row-node-59");
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.state().selected_asset_id.as_deref(), Some("node-59"));
    });
    assert_eq!(bottom_of(cx, "header-bar"), header);
    assert_eq!(bottom_of(cx, "device-detail"), detail);

    click(cx, "nav-containers");
    assert!(cx.debug_bounds("container-row-ctr-59").is_none());
    scroll_down(cx, 600.0, 400.0);
    assert!(bottom_of(cx, "container-row-ctr-59") <= WINDOW_HEIGHT);
    assert_eq!(bottom_of(cx, "header-bar"), header);
}

/// Risk: in a short window the last pages in the sidebar are cut off, or Settings or the
/// search field is.
#[gpui::test]
fn sidebar_scrolls_and_search_stays_in_view(cx: &mut TestAppContext) {
    let (view, cx) =
        cx.add_window_view(|window, cx| DesktopShell::new(DesktopState::default(), window, cx));
    cx.simulate_resize(size(px(1_000.0), px(400.0)));
    cx.run_until_parked();

    assert!(bottom_of(cx, "open-command-palette") <= 400.0);
    assert!(bottom_of(cx, "nav-settings") <= 400.0);
    assert!(bottom_of(cx, "nav-remote-view") > 400.0);
    scroll_down(cx, 100.0, 200.0);
    click(cx, "nav-remote-view");
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.state().active_page, Page::RemoteView);
    });
}

/// Risk: a page builds every row of a long list on every frame, so scrolling stutters and the
/// app keeps a processor busy with a large fleet.
#[gpui::test]
fn a_list_of_5000_devices_builds_only_the_rows_in_view(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|window, cx| DesktopShell::new(state_with(5_000), window, cx));
    cx.simulate_resize(size(px(1_000.0), px(WINDOW_HEIGHT)));
    click(cx, "nav-devices");
    let rows: Vec<&'static str> = (0..5_000)
        .map(|i| &*format!("device-row-node-{i:02}").leak())
        .collect();
    let built = |cx: &mut VisualTestContext| {
        let is_built = |row: &&&'static str| cx.debug_bounds(row).is_some();
        rows.iter().filter(is_built).count()
    };
    // Rows are 48 px high, so at most 15 fit.
    assert!((5..=17).contains(&built(cx)), "{} rows built", built(cx));
    scroll_down(cx, 400.0, 400.0);
    // Names sort as text, so this is the last row.
    assert!(cx.debug_bounds("device-row-node-999").is_some());
    assert!((5..=17).contains(&built(cx)), "{} rows built", built(cx));
}

/// Risk: the map builds every device on every frame, or those further down never appear.
#[gpui::test]
fn the_map_builds_only_the_devices_in_view(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|window, cx| DesktopShell::new(state_with(2_000), window, cx));
    cx.simulate_resize(size(px(1_000.0), px(WINDOW_HEIGHT)));
    click(cx, "nav-topology");
    // The size of the page is known after the first frame.
    scroll_down(cx, 600.0, 10.0);
    assert!(cx.debug_bounds("topology-node-node-00").is_some());
    assert!(cx.debug_bounds("topology-node-node-999").is_none());
    scroll_down(cx, 600.0, 400.0);
    assert!(bottom_of(cx, "topology-node-node-999") <= WINDOW_HEIGHT);
    assert!(cx.debug_bounds("topology-node-node-00").is_none());
}
