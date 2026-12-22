//! Remote View: the devices that offer their screen, and the open screen in place of the list.

use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    TextStyles, clickable, detail_panel, empty_state, field_label, primary_button, quiet_button,
    secondary_button, segment, segments, sheet, small, solid, tall_row, theme, two_lines,
};
use labtether_ui_state::{NodeRecord, Target, platform_label};

use super::long_list::{Row, equal_rows};
use super::parts::{close_panel, no_rows, on_click};
use super::{PageView, Ui};
use crate::DesktopShell;
use crate::remote_view::RemoteScreen;

/// What an agent with a VNC server says about itself.
const CAPABILITY: &str = "remote_view";
const READ: &str = "remote-view:read";
const WRITE: &str = "remote-view:write";
/// The line for the settings of an agent, with the usual port of VNC.
const SETTING: &str = "LABTETHER_REMOTE_VIEW_VNC=127.0.0.1:5900";

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let app: &App = cx;
    let screen = ui.remote.read(app);
    if screen.is_open() {
        let mut page = PageView::filling(ui.remote.clone());
        page.is_wide = true;
        return page;
    }
    if !ui.state.can(READ) {
        return PageView::new(
            sheet().child(empty_state("You do not have access to this page", "")),
        );
    }
    let row: Row = |ui, index, cx| {
        let node = screens(ui).nth(index)?;
        Some(screen_row(ui, node, cx).into_any_element())
    };
    let chosen = screen.device();
    let page = match screens(ui).count() {
        0 => PageView::new(no_rows(ui, || no_screens(cx), cx)),
        count => equal_rows("screens", count, None, row, cx),
    };
    page.panel(
        chosen.map(|device| device.id.clone()).unwrap_or_default(),
        chosen.map(|device| connect_panel(ui, screen, device, cx)),
    )
}

/// The button on the panel of a device, when there is a screen to open.
pub(super) fn button(
    ui: &Ui,
    node: &NodeRecord,
    device: Target,
    cx: &Context<DesktopShell>,
) -> Option<Stateful<Div>> {
    (offers_screen(node) && ui.state.can(READ)).then(|| {
        small(secondary_button("device-remote-view", "Remote View"))
            .on_click(on_click(cx, move |shell, window, cx| {
                shell.choose_screen(device.clone(), window, cx)
            }))
    })
}

fn offers_screen(node: &NodeRecord) -> bool {
    node.connected && node.capabilities.iter().any(|name| name == CAPABILITY)
}

fn screens<'a>(ui: &'a Ui) -> impl Iterator<Item = &'a NodeRecord> {
    ui.state.nodes.iter().filter(|node| offers_screen(node))
}

fn no_screens(cx: &Context<DesktopShell>) -> Div {
    empty_state(
        "No device offers its screen",
        format!("An agent offers the screen of its VNC server with {SETTING} in its settings."),
    )
    .child(
        small(secondary_button("copy-vnc-setting", "Copy setting"))
            .on_click(on_click(cx, |shell, _, cx| {
                shell.copy(SETTING.to_owned(), "the setting", cx)
            })),
    )
}

fn screen_row(ui: &Ui, node: &NodeRecord, cx: &Context<DesktopShell>) -> Stateful<Div> {
    let id = node.asset_id.clone();
    let name = ui.state.device_name(&id).to_owned();
    let app: &App = cx;
    let chosen = ui.remote.read(app).device();
    let is_chosen = chosen.is_some_and(|device| device.id == id);
    clickable(tall_row(format!("screen-row-{id}")), is_chosen)
        .child(two_lines(
            SharedString::from(name.clone()),
            platform_label(&node.platform),
        ))
        .on_click(on_click(cx, move |shell, window, cx| {
            let device = Target::new(id.as_str(), name.clone());
            shell.choose_screen(device, window, cx);
        }))
}

fn connect_panel(
    ui: &Ui,
    screen: &RemoteScreen,
    device: &Target,
    cx: &Context<DesktopShell>,
) -> Div {
    let is_offered = ui.state.node(&device.id).is_some_and(offers_screen);
    let connecting = screen.is_connecting();
    let may_control = ui.state.can(WRITE);
    let mode = |id: &'static str, label: &'static str, view_only: bool| {
        segment(id, label, screen.view_only == view_only).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.remote.update(cx, |screen, cx| {
                    screen.view_only = view_only;
                    cx.notify();
                });
            },
        ))
    };
    let problem = |id: &'static str, words: Option<&str>| {
        words.map(|words| {
            div()
                .debug_selector(move || id.to_owned())
                .text_meta()
                .text_color(solid(theme().bad_text))
                .child(words.to_owned())
        })
    };
    let buttons: AnyElement = if connecting {
        buttons_row()
            .child(quiet_button("screen-cancel", "Cancel").on_click(on_click(
                cx,
                |shell, window, cx| {
                    shell
                        .remote
                        .update(cx, |screen, cx| screen.disconnect(window, cx));
                },
            )))
            .child(primary_button("screen-connect", "Connecting").opacity(0.6))
            .into_any_element()
    } else {
        buttons_row()
            .child(
                primary_button("screen-connect", "Connect")
                    .on_click(on_click(cx, |shell, window, cx| {
                        shell.connect_screen(window, cx)
                    })),
            )
            .into_any_element()
    };
    detail_panel(device.name.clone(), close_panel(cx))
        .debug_selector(|| "screen-panel".to_owned())
        .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "enter" {
                shell.connect_screen(window, cx);
            }
        }))
        .when(!is_offered, |panel| {
            panel.child(
                div()
                    .text_body()
                    .child("This device does not offer its screen now."),
            )
        })
        .when(is_offered, |panel| {
            panel
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(field_label(
                            "VNC password, if there is one",
                            screen.password.clone(),
                        ))
                        .children(problem("screen-password-error", screen.password_problem())),
                )
                .child(if may_control {
                    div().flex().child(
                        segments()
                            .child(mode("screen-control", "Control", false))
                            .child(mode("screen-view-only", "View only", true)),
                    )
                } else {
                    div()
                        .text_meta()
                        .child("Your role can view this screen, not control it.")
                })
        })
        .children(problem("screen-error", screen.problem()))
        .when(is_offered, |panel| panel.child(buttons))
}

fn buttons_row() -> Div {
    div().flex().flex_row().justify_end().gap(px(8.0))
}
