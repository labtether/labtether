//! The panel of one container.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_client_core::containers::{ContainerDetailRecord, MountRecord, UsageRecord};
use labtether_ui_kit::{
    ButtonKind, TextStyles, Tone, detail_panel, key_value, link, meter, quiet_button,
    secondary_button, section_title, small, solid, theme,
};
use labtether_ui_state::docker::{ContainerKey, DockerAction, DockerVerb, DockerView, StackKey};
use labtether_ui_state::{
    ContainerAction, ContainerItem, ContainerStatus, HubAction, Target, format_byte_size,
};

use super::{image_name, state_of};
use crate::DesktopShell;
use crate::views::Ui;
use crate::views::parts::{ActionMenu, close_panel, device_link, hub_button, on_click, state_word};

/// The chosen container of the list, if it is still there.
pub(in crate::views) fn details(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let infra = &ui.state.infra;
    let key = infra.docker.selected.as_ref()?;
    let container = infra.containers.iter().find(|item| key.names(item))?;
    let detail = infra.docker.detail.as_ref();
    let known = detail.and_then(|detail| detail.as_ref().ok());
    let known = known.filter(|_| ui.state.can_look_inside("docker:read"));
    let (tone, state) = state_of(container);
    let panel = detail_panel(container.name.clone(), close_panel(cx))
        .debug_selector(|| "container-detail".to_owned())
        .child(state_word(tone, state).whitespace_normal())
        .children(buttons(ui, container, key, known, cx));
    let host = device_link(
        ui,
        "container-detail-host",
        &container.host_id,
        &container.host_name,
        cx,
    );
    // The one that the container was made with, also when that name went to a newer image.
    let image = known.map_or(&container.image, |detail| &detail.image);
    let mut rows = vec![
        key_value("Image", image_name(image).to_owned()),
        key_value("Host", host),
    ];
    rows.extend(usage(ui, container));
    match detail {
        // The Hub does not tell this person how the container is set up.
        _ if !ui.state.can_look_inside("docker:read") => {
            rows.extend(lines("Ports", container.ports.clone()));
        }
        None => rows.push(key_value("Details", "Loading")),
        Some(Err(reason)) => rows.push(key_value("Details", reason.clone())),
        Some(Ok(detail)) => rows.extend(facts(ui, container, detail, cx)),
    }
    let environment = known.map(|detail| environment(ui, detail, cx));
    Some(
        panel
            .child(div().flex().flex_col().children(rows))
            .children(environment),
    )
}

fn buttons(
    ui: &Ui,
    container: &ContainerItem,
    key: &ContainerKey,
    detail: Option<&ContainerDetailRecord>,
    cx: &Context<DesktopShell>,
) -> Option<Div> {
    let target = || Target::new(&*container.id, &*container.name);
    let place = || Target::new(&*key.host, &*container.host_name);
    let (log_key, host_name) = (key.clone(), container.host_name.clone());
    let logs =
        (!key.host.starts_with("unraid:") && ui.state.can_look_inside("docker:read")).then(|| {
            small(secondary_button("container-logs", "Logs")).on_click(on_click(
                cx,
                move |shell, _, cx| {
                    shell.open_container_log(log_key.clone(), host_name.clone(), cx);
                },
            ))
        });
    let actions: &[(&str, ContainerAction)] = if container.status == ContainerStatus::Running {
        &[
            ("container-restart", ContainerAction::Restart),
            ("container-stop", ContainerAction::Stop),
        ]
    } else {
        &[("container-start", ContainerAction::Start)]
    };
    let actions = actions.iter().filter_map(|&(id, action)| {
        let action = HubAction::Container {
            target: target(),
            connector_id: key.host.clone(),
            action,
        };
        hub_button(ui, id, action, ButtonKind::Secondary, cx)
    });
    let docker = |verb| {
        HubAction::Docker(DockerAction {
            verb,
            target: target(),
            place: place(),
        })
    };
    let (update, remove) = (
        docker(DockerVerb::UpdateContainer),
        docker(DockerVerb::RemoveContainer),
    );
    // The menu has no room to say that something goes on.
    let busy = [&update, &remove]
        .into_iter()
        .find(|action| ui.state.is_pending(action))
        .and_then(|action| {
            let id = "container-busy";
            hub_button(ui, id, action.clone(), ButtonKind::Secondary, cx)
        });
    let is_busy = busy.is_some();
    let menu = ActionMenu::new(ui, "container-more", &container.name, cx)
        .when(detail.is_some_and(|it| it.can_update), |menu| {
            menu.hub(update)
        })
        .when(detail.is_some_and(|it| it.can_remove), |menu| {
            menu.hub(remove)
        })
        .build();
    let buttons: Vec<_> = logs.into_iter().chain(actions).chain(busy).collect();
    let menu = menu.filter(|_| !is_busy);
    // Somebody who may only look has no row of buttons.
    (!buttons.is_empty() || menu.is_some())
        .then(|| row_of_buttons().children(buttons).children(menu))
}

pub(super) fn row_of_buttons() -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
}

fn usage(ui: &Ui, container: &ContainerItem) -> Vec<Div> {
    let is_running = container.status == ContainerStatus::Running;
    let usage = ui.state.infra.docker.usage;
    let Some(usage) = usage.filter(|it| is_running && it.running) else {
        return Vec::new();
    };
    vec![
        key_value("CPU", bar(usage.cpu_percent)),
        key_value("Memory", memory(usage)),
    ]
}

/// A bar with the number after it. Docker counts a whole core as 100%, so there can be more.
fn bar(percent: f64) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(meter(percent, Tone::Neutral).flex_1())
        .child(
            div()
                .flex_none()
                .min_w(px(40.0))
                .text_right()
                .child(format!("{percent:.0}%")),
        )
}

fn facts(
    ui: &Ui,
    container: &ContainerItem,
    detail: &ContainerDetailRecord,
    cx: &Context<DesktopShell>,
) -> Vec<Div> {
    let mut rows = Vec::new();
    let is_running = container.status == ContainerStatus::Running;
    let health = match detail.health.as_str() {
        "healthy" => Some((Tone::Ok, "Healthy")),
        "unhealthy" => Some((Tone::Bad, "Unhealthy")),
        "starting" => Some((Tone::Neutral, "Starting")),
        _ => None,
    };
    if let Some((tone, word)) = health.filter(|_| is_running) {
        let word = match tone {
            Tone::Bad => div().text_color(solid(tone.word())).child(word),
            _ => div().child(word),
        };
        rows.push(key_value("Health", word));
    }
    if !detail.error.is_empty() {
        let error = div()
            .text_color(solid(theme().bad_text))
            .child(detail.error.clone());
        rows.push(key_value("Error", error));
    }
    if detail.restart_count > 0 {
        rows.push(key_value("Restarts", detail.restart_count.to_string()));
    }
    rows.push(key_value(
        "Restart policy",
        policy_word(&detail.restart_policy),
    ));
    if detail.privileged {
        rows.push(key_value("Privileged", "Yes"));
    }
    if let Some(stack) = &detail.stack {
        rows.push(key_value("Stack", stack_link(ui, container, stack, cx)));
    }
    let networks = detail.networks.iter().map(|network| {
        let address = network.address.as_str();
        match address {
            "" => network.name.clone(),
            _ => format!("{} {address}", network.name),
        }
    });
    let mounts = detail.mounts.iter().map(mount_words);
    for (label, lines) in [
        ("Ports", detail.ports.clone()),
        ("Networks", networks.collect()),
        ("Mounts", mounts.collect()),
    ] {
        rows.extend(self::lines(label, lines));
    }
    rows
}

fn lines(label: &'static str, lines: Vec<String>) -> Option<Div> {
    let shown = lines.iter().map(|line| div().child(line.clone()));
    let shown = div().flex().flex_col().gap(px(4.0)).children(shown);
    (!lines.is_empty()).then(|| key_value(label, shown))
}

fn memory(usage: UsageRecord) -> Div {
    let used = format_byte_size(usage.memory_bytes);
    match usage.memory_limit_bytes {
        0 => div().child(used),
        limit => div()
            .child(bar(usage.memory_bytes as f64 / limit as f64 * 100.0))
            .child(
                div()
                    .text_meta()
                    .child(format!("{used} of {}", format_byte_size(limit))),
            ),
    }
}

pub(super) const fn policy_words() -> [&'static str; 4] {
    ["No", "On failure", "Unless stopped", "Always"]
}

/// Docker's name of a restart policy in words.
fn policy_word(name: &str) -> &'static str {
    let [no, on_failure, unless_stopped, always] = policy_words();
    match name {
        "on-failure" => on_failure,
        "unless-stopped" => unless_stopped,
        "always" => always,
        _ => no,
    }
}

fn mount_words(mount: &MountRecord) -> String {
    let source = if mount.unnamed {
        "Unnamed volume"
    } else {
        &mount.source
    };
    let mode = if mount.read_only { ", read-only" } else { "" };
    format!("{source} on {}{mode}", mount.target)
}

/// Opens the stack when the list of stacks has it already, else the list.
fn stack_link(
    ui: &Ui,
    container: &ContainerItem,
    stack: &str,
    cx: &Context<DesktopShell>,
) -> AnyElement {
    let list = ui.state.infra.docker.stacks.as_ref();
    let list = list.and_then(|list| list.as_ref().ok());
    let known = list.and_then(|list| {
        let has = |it: &&labtether_client_core::stacks::StackRecord| {
            it.name == stack && it.containers.iter().any(|one| one.id == container.id)
        };
        list.stacks.iter().find(has).map(StackKey::of)
    });
    link("container-stack", stack.to_owned())
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.show_docker_view(DockerView::Stacks, cx);
            shell.state.infra.docker.select_stack(known.clone());
        }))
        .into_any_element()
}

/// The names of the variables. The values can be passwords, so they come only when asked for.
fn environment(ui: &Ui, detail: &ContainerDetailRecord, cx: &Context<DesktopShell>) -> Div {
    if detail.environment.is_empty() {
        return div();
    }
    let values = ui.state.infra.docker.values.as_ref();
    let mut title = section_title("Environment");
    if ui.state.can("docker-admin:read") {
        let label = if values.is_some() {
            "Hide values"
        } else {
            "Show values"
        };
        title = title.child(
            small(quiet_button("container-values", label))
                .on_click(on_click(cx, |shell, _, cx| {
                    shell.toggle_container_values(cx)
                })),
        );
    }
    let block = div().flex().flex_col().gap(px(8.0)).child(title);
    let name = |name: &str| div().text_mono().child(name.to_owned());
    match values {
        None => block.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .children(detail.environment.iter().map(|it| name(it))),
        ),
        Some(Err(reason)) => block.child(div().text_meta().child(reason.clone())),
        Some(Ok(values)) => block.children(values.iter().map(|variable| {
            div()
                .flex()
                .flex_col()
                .child(name(&variable.name).text_color(solid(theme().text3)))
                .child(name(&variable.value))
        })),
    }
}
