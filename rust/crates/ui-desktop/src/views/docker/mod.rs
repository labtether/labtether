//! The Containers page next to its list: one container, its log, stacks and images.

mod container;
mod dialog;
mod images;
mod log;
mod registries;
mod stacks;

use gpui::{Context, Div, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px};
use labtether_ui_kit::{
    TextStyles, Tone, note, primary_button, segment, segments, sheet, status_dot,
};
use labtether_ui_state::docker::{DockerView, Told};
use labtether_ui_state::{ContainerItem, ContainerStatus};

use super::parts::{container_tone, no_rows, on_click};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) use container::details;
pub(super) use dialog::{render as dialog, width as dialog_width};
pub(super) use registries::{button as registries_button, panel as registries_panel};

/// The page while something else than the list of containers is on it.
pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> Option<PageView> {
    let docker = &ui.state.infra.docker;
    if let Some(log) = &docker.log {
        return Some(log::render(ui, log, cx));
    }
    match docker.view {
        DockerView::Containers => None,
        DockerView::Stacks => Some(stacks::render(ui, cx)),
        DockerView::Images => Some(images::render(ui, cx)),
    }
}

/// The parts of the page, a filter of the part on screen, and what goes on now.
pub(super) fn toolbar(ui: &Ui, filter: Option<Div>, cx: &Context<DesktopShell>) -> Div {
    let docker = &ui.state.infra.docker;
    let view = |id: &'static str, label: &'static str, view: DockerView| {
        segment(id, label, docker.view == view).on_click(on_click(cx, move |shell, _, cx| {
            shell.show_docker_view(view, cx);
        }))
    };
    let views = segments()
        .child(view(
            "view-containers",
            "Containers",
            DockerView::Containers,
        ))
        .child(view("view-stacks", "Stacks", DockerView::Stacks))
        .child(view("view-images", "Images", DockerView::Images));
    let running = docker.running_changes().map(|change| {
        let step = match change.step.as_str() {
            "" => change.name.as_str(),
            step => step,
        };
        line(Tone::Neutral, format!("{}: {step}", change.host_name))
    });
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .justify_between()
                .gap(px(12.0))
                .child(views)
                .children(filter),
        )
        .children(running)
}

/// A dot and a sentence above the list, such as why a host is missing in it.
pub(super) fn line(tone: Tone, text: String) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .text_body()
        .child(status_dot(tone))
        .child(div().flex_1().min_w(px(0.0)).child(text))
}

/// "Run container", for somebody who may create one, on a host that takes one.
pub(super) fn run_button(ui: &Ui, cx: &Context<DesktopShell>) -> Option<impl IntoElement> {
    let infra = &ui.state.infra;
    let mut hosts = infra.container_hosts.iter();
    let has_place =
        hosts.any(|host| host.reachable && infra.docker_addresses.contains_key(&host.id));
    (has_place && ui.state.can("docker-admin:write")).then(|| {
        primary_button("run-container", "Run container")
            .on_click(on_click(cx, |shell, window, cx| {
                shell.run_container(window, cx)
            }))
    })
}

/// Why there are no rows, while the list has not come or could not be read.
fn not_there<T>(
    ui: &Ui,
    list: &Told<T>,
    empty: impl FnOnce() -> Div,
    cx: &Context<DesktopShell>,
) -> PageView {
    PageView::new(match list {
        _ if !ui.state.has_loaded(ui.state.active_page) => no_rows(ui, empty, cx),
        None => sheet().child(note("Loading")),
        Some(Err(reason)) => sheet().child(note(reason.clone())),
        Some(Ok(_)) => no_rows(ui, empty, cx),
    })
}

/// How a container does, in Docker's own words, which also say since when: "Up 10 days",
/// "Exited (0) 2 hours ago". Only a health check that fails is worth a word.
pub(super) fn state_of(container: &ContainerItem) -> (Tone, String) {
    let words = match container.detail.trim() {
        "" => container.status.label(),
        words => without_healthy(words),
    };
    let fails_its_check =
        container.status == ContainerStatus::Running && words.contains("(unhealthy)");
    let tone = if fails_its_check {
        Tone::Bad
    } else {
        container_tone(container.status)
    };
    (tone, problem_first(words))
}

/// "Unhealthy, up 3 weeks" for "Up 3 weeks (unhealthy)": a small window cuts off the end.
fn problem_first(words: &str) -> String {
    for (mark, problem) in [("(unhealthy)", "Unhealthy"), ("(Paused)", "Paused")] {
        if let Some(rest) = words.strip_suffix(mark) {
            return format!("{problem}, {}", rest.trim_end().to_lowercase());
        }
    }
    words.to_owned()
}

/// A health check that passes needs no word.
fn without_healthy(words: &str) -> &str {
    words.trim_end_matches("(healthy)").trim_end()
}

/// Docker names only the ID of an image whose name went to a newer one.
pub(super) fn image_name(image: &str) -> &str {
    if image.starts_with("sha256:") {
        "Image without a name"
    } else {
        image
    }
}

/// "187 MB". Docker counts images in steps of 1000.
fn image_size(bytes: u64) -> String {
    let mut size = bytes as f64;
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut unit = 0;
    while size >= 1000.0 && unit < units.len() - 1 {
        size /= 1000.0;
        unit += 1;
    }
    if size < 10.0 && unit > 0 {
        format!("{size:.1} {}", units[unit])
    } else {
        format!("{size:.0} {}", units[unit])
    }
}
