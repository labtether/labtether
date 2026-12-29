//! Private Docker registries saved on the Hub: panel and toolbar button.

use gpui::{Context, Div, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px};
use labtether_client_core::docker_registries::DockerRegistryRecord;
use labtether_ui_kit::{TextStyles, Tone, detail_panel, note, secondary_button, small};

use crate::DesktopShell;
use crate::views::Ui;
use crate::views::parts::{ActionMenu, DOT, close_panel, on_click, state_word};

pub(in crate::views) fn button(cx: &Context<DesktopShell>) -> impl IntoElement {
    secondary_button("docker-registries", "Registries").on_click(on_click(cx, |shell, _, cx| {
        shell.toggle_docker_registries(cx);
    }))
}

pub(in crate::views) fn panel(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let body = match &ui.state.infra.docker.registries {
        None => vec![note("Loading").into_any_element()],
        Some(Err(reason)) => vec![note(reason.clone()).into_any_element()],
        Some(Ok(items)) if items.is_empty() => vec![
            note("No private registries saved yet. Add one so pulls and stacks can sign in.")
                .into_any_element(),
        ],
        Some(Ok(items)) => items
            .iter()
            .map(|item| row(ui, item, cx).into_any_element())
            .collect(),
    };
    let add = ui.state.is_full_admin().then(|| {
        div().flex().child(
            small(secondary_button("add-docker-registry", "Add registry"))
                .on_click(on_click(cx, |shell, window, cx| {
                    shell.add_docker_registry(window, cx)
                })),
        )
    });
    detail_panel("Docker registries", close_panel(cx))
        .children(body)
        .children(add)
}

fn row(ui: &Ui, registry: &DockerRegistryRecord, cx: &Context<DesktopShell>) -> Div {
    let menu = if ui.state.is_full_admin() {
        let edit = registry.clone();
        let remove = registry.clone();
        ActionMenu::new(
            ui,
            format!("registry-menu-{}", registry.id),
            &registry.name,
            cx,
        )
        .item("Edit", move |shell, window, cx| {
            shell.edit_docker_registry(&edit, window, cx);
        })
        .item("Remove", move |shell, window, cx| {
            shell.ask_to_remove_registry(&remove, window, cx);
        })
        .build()
    } else {
        None
    };
    let summary = format!("{}{DOT}{}", registry.server, registry.username);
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
                .child(div().text_name().truncate().child(registry.name.clone()))
                .child(div().text_meta().truncate().child(summary))
                .children(
                    registry
                        .problem
                        .as_ref()
                        .map(|problem| state_word(Tone::Bad, problem.clone()).whitespace_normal()),
                ),
        )
        .children(menu)
}
