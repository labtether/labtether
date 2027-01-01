//! Containers on all hosts.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, clickable, detail_panel, empty_state, icon_tile, primary_button,
    secondary_button, segment, segments, service_logo, small, solid, tall_row, theme, tile,
    two_lines,
};
use labtether_ui_state::docker::ContainerKey;
use labtether_ui_state::forms::{DockerHostForm, Form};
use labtether_ui_state::{
    ContainerAction, ContainerHostItem, ContainerItem, ContainerStatus, HubAction, ListFilter,
    Target,
};

use super::long_list::{Row, equal_rows};
use super::parts::{
    ActionMenu, DOT, close_panel, container_tone, device_link_in_row, form_button, no_rows,
    on_click, state_word,
};
use super::{PageView, Ui, docker};
use crate::DesktopShell;

const TILE: f32 = 32.0;
const NAME_MIN_WIDTH: f32 = 140.0;
const PORTS_WIDTH: f32 = 140.0;
const STATE_WIDTH: f32 = 200.0;
const MENU_WIDTH: f32 = 28.0;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    if let Some(page) = docker::render(ui, cx) {
        return page;
    }
    let infra = &ui.state.infra;
    let empty = || {
        if infra.containers.is_empty() && infra.container_hosts.is_empty() {
            empty_state("No Docker host yet", "")
        } else if infra.containers.is_empty() {
            empty_state("No containers", "")
        } else {
            empty_state("No container is running", "")
        }
    };
    let choice = |id: &'static str, label: &'static str, filter: ListFilter| {
        segment(id, label, *infra.containers.filter() == filter).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.state.infra.containers.set_filter(filter);
                cx.notify();
            },
        ))
    };
    let container_row: Row = |ui, index, cx| {
        let container = ui.state.infra.containers.shown_at(index)?;
        Some(row(ui, container, cx).into_any_element())
    };
    let page = match infra.containers.shown_count() {
        0 => PageView::new(no_rows(ui, empty, cx)),
        count => equal_rows("containers", count, Some(headings(ui)), container_row, cx),
    };
    let filters = div().flex().child(
        segments()
            .child(choice("containers-filter-all", "All", ListFilter::All))
            .child(choice(
                "containers-filter-running",
                "Running",
                ListFilter::Narrow,
            )),
    );
    let page = page.toolbar(
        docker::toolbar(ui, Some(filters), cx).children(
            infra
                .container_hosts
                .iter()
                .filter(|host| !host.reachable)
                .map(silent_host),
        ),
    );
    if !ui.state.has_loaded(ui.state.active_page) {
        return page;
    }
    if infra.container_hosts.is_empty() {
        let page = page.action(docker::registries_button(cx));
        let page = if ui.state.is_full_admin() {
            page.action(add_host(primary_button, cx))
        } else {
            page
        };
        return if infra.docker.show_registries {
            page.panel("docker-registries", Some(docker::registries_panel(ui, cx)))
        } else {
            page
        };
    }
    let page = page
        .action(
            secondary_button("docker-hosts", "Docker hosts").on_click(on_click(
                cx,
                |shell, _, cx| {
                    shell.state.infra.docker.show_registries = false;
                    let shown = &mut shell.state.infra.show_container_hosts;
                    *shown = !*shown;
                    cx.notify();
                },
            )),
        )
        .action(docker::registries_button(cx));
    let page = match docker::run_button(ui, cx) {
        Some(button) => page.action(button),
        None => page,
    };
    if infra.show_container_hosts {
        return page.panel("docker-hosts", Some(hosts(ui, cx)));
    }
    if infra.docker.show_registries {
        return page.panel("docker-registries", Some(docker::registries_panel(ui, cx)));
    }
    let chosen = infra.docker.selected.as_ref();
    let chosen = chosen.map(|key| format!("container-{}-{}", key.host, key.name));
    page.panel(chosen.unwrap_or_default(), docker::details(ui, cx))
}

/// The containers of a host that does not answer are missing from the list, so the page says so.
fn silent_host(host: &ContainerHostItem) -> Div {
    docker::line(Tone::Bad, host_problem(host))
}

fn host_problem(host: &ContainerHostItem) -> String {
    let error = host.error.clone();
    error.unwrap_or_else(|| format!("No answer from {}.", host.name))
}

fn hosts(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let infra = &ui.state.infra;
    let rows = infra.container_hosts.iter().map(|host| {
        let address = infra.docker_addresses.get(&host.id);
        let count = match host.container_count {
            Some(1) => "1 container".to_owned(),
            Some(count) => format!("{count} containers"),
            None => String::new(),
        };
        let state = if host.reachable {
            div().text_meta().child(count)
        } else {
            state_word(Tone::Bad, host_problem(host)).whitespace_normal()
        };
        let target = Target::new(&*host.id, &*host.name);
        let menu = ActionMenu::new(ui, format!("host-menu-{}", host.id), &host.name, cx).when(
            address.is_some(),
            |menu| {
                menu.hub(HubAction::TestDockerHost(target.clone()))
                    .hub(HubAction::RemoveDockerHost(target))
            },
        );
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(div().text_name().truncate().child(host.name.clone()))
                    .children(
                        address.map(|address| div().text_meta().truncate().child(address.clone())),
                    )
                    .child(state),
            )
            .children(menu.build())
    });
    detail_panel("Docker hosts", close_panel(cx))
        .children(rows)
        .children(ui.state.is_full_admin().then(|| {
            let button = |id: &'static str, label: &'static str| small(secondary_button(id, label));
            div().flex().child(add_host(button, cx))
        }))
}

fn add_host(
    button: impl FnOnce(&'static str, &'static str) -> Stateful<Div>,
    cx: &Context<DesktopShell>,
) -> Stateful<Div> {
    let form = || Form::DockerHost(DockerHostForm::default());
    form_button(button("add-docker-host", "Add Docker host"), form, cx)
}

/// The panel needs a third of a small window. The ports are in it too, so their column goes.
fn has_panel(ui: &Ui) -> bool {
    let infra = &ui.state.infra;
    infra.show_container_hosts || infra.docker.show_registries || infra.docker.selected.is_some()
}

fn headings(ui: &Ui) -> Div {
    let heading = |label: &'static str| div().flex_none().text_micro().child(label);
    div()
        .flex()
        .flex_none()
        .flex_row()
        .gap(px(12.0))
        .px(px(12.0))
        .py(px(8.0))
        .mb(px(4.0))
        .border_b_1()
        .border_color(solid(theme().divider))
        .child(div().flex_none().w(px(TILE)))
        .child(heading("Name").flex_1().min_w(px(NAME_MIN_WIDTH)))
        .children((!has_panel(ui)).then(|| heading("Ports").w(px(PORTS_WIDTH))))
        .child(heading("State").w(px(STATE_WIDTH)).flex_shrink_1())
        .child(div().flex_none().w(px(MENU_WIDTH)))
}

fn row(ui: &Ui, container: &ContainerItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let infra = &ui.state.infra;
    let id = &container.id;
    let tone = container_tone(container.status);
    // Docker's own words also say since when: "Up 10 days", "Exited (0) 2 hours ago".
    let state = match container.detail.as_str() {
        "" => container.status.label().to_owned(),
        detail => detail.to_owned(),
    };
    let host = device_link_in_row(
        ui,
        format!("container-host-{id}"),
        &container.host_id,
        &container.host_name,
        cx,
    );
    let place = div()
        .flex()
        .flex_row()
        .min_w(px(0.0))
        .child(div().flex_none().child(host))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .child(format!("{DOT}{}", docker::image_name(&container.image))),
        );
    let actions = if container.status == ContainerStatus::Running {
        vec![ContainerAction::Restart, ContainerAction::Stop]
    } else {
        vec![ContainerAction::Start]
    };
    let key = ContainerKey::of(container);
    let selected = key.is_some() && key == infra.docker.selected && !infra.show_container_hosts;
    let menu = container.controlled_by.as_ref().and_then(|connector_id| {
        let mut menu = ActionMenu::new(ui, format!("container-menu-{id}"), &container.name, cx);
        if let Some(key) = key.clone()
            && !connector_id.starts_with("unraid:")
            && ui.state.can_look_inside("docker:read")
        {
            let host = container.host_name.clone();
            menu = menu.item("Logs", move |shell, _, cx| {
                shell.open_container_log(key.clone(), host.clone(), cx);
            });
        }
        for action in actions {
            menu = menu.hub(HubAction::Container {
                target: Target::new(&**id, &*container.name),
                connector_id: connector_id.clone(),
                action,
            });
        }
        menu.build()
    });
    let row = tall_row(format!("container-row-{id}"));
    let row = match key {
        Some(key) => clickable(row, selected).on_click(on_click(cx, move |shell, _, cx| {
            shell.select_container(key.clone(), cx);
        })),
        None => row,
    };
    let selector = format!("container-name-{id}");
    let name = two_lines(SharedString::from(container.name.clone()), place)
        .debug_selector(move || selector);
    let ports = (!has_panel(ui)).then(|| {
        div()
            .flex_none()
            .w(px(PORTS_WIDTH))
            .text_meta()
            .truncate()
            .child(container.ports.join(", "))
    });
    let logo = service_logo(&container.image, 18.0).or_else(|| service_logo(&container.name, 18.0));
    let picture = match logo {
        Some(logo) => tile(TILE, tone, logo),
        None => icon_tile(Icon::Containers, TILE, tone),
    };
    row.child(picture)
        .child(name.min_w(px(NAME_MIN_WIDTH)))
        .children(ports)
        .child(
            state_word(tone, state)
                .w(px(STATE_WIDTH))
                .flex_shrink_1()
                .truncate(),
        )
        // The same place in every row, so that the columns line up.
        .child(div().flex_none().w(px(MENU_WIDTH)).children(menu))
}
