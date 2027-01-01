//! Remote View: the devices that offer their screen, or say why they cannot, and the open screen
//! in place of the list.

use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    TextStyles, Tone, clickable, detail_panel, empty_state, field_label, icon_tile, primary_button,
    quiet_button, secondary_button, segment, segments, sheet, small, solid, tall_row, theme,
    two_lines,
};
use labtether_ui_state::{NodeRecord, Target, platform_label};

use super::device_rows::{device_icon, problem_words};
use super::heading::heading;
use super::long_list::equal_rows;
use super::parts::{close_panel, no_rows, on_click};
use super::{PageView, Ui};
use crate::DesktopShell;
use crate::remote_view::RemoteScreen;
use crate::remote_view::offer::{
    Obstacle, asks_somebody, may_have_password, obstacle, offers_screen,
};

const READ: &str = "remote-view:read";
const WRITE: &str = "remote-view:write";
/// The line for the settings of an agent.
const SETTING: &str = "LABTETHER_REMOTE_VIEW=ask";

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let app: &App = cx;
    let screen = ui.remote.read(app);
    if screen.is_open() {
        let mut page = PageView::filling(ui.remote.clone());
        page.heading = screen.device().map(|device| {
            let node = ui.state.node(&device.id);
            let picture = node.map(|node| icon_tile(device_icon(node), 32.0, Tone::Neutral));
            // Not a link: it would end the connection by a slip.
            heading("Remote View", picture, device.name.clone(), None)
        });
        page.is_wide = true;
        return page;
    }
    if !ui.state.can(READ) {
        return PageView::new(
            sheet().child(empty_state("You do not have access to this page", "")),
        );
    }
    let places: Vec<usize> = ui
        .state
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| offers_screen(node) || obstacle(node).is_some())
        .map(|(idx, _)| idx)
        .collect();
    let count = places.len();
    let row = move |ui: &Ui, index: usize, cx: &Context<DesktopShell>| {
        let node = ui.state.nodes.get(*places.get(index)?)?;
        Some(screen_row(ui, node, cx).into_any_element())
    };
    let chosen = screen.device();
    let page = match count {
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
        secondary_button("device-remote-view", "Remote View")
            .on_click(on_click(cx, move |shell, window, cx| {
                shell.choose_screen(device.clone(), window, cx)
            }))
    })
}

fn no_screens(cx: &Context<DesktopShell>) -> Div {
    empty_state(
        "No device offers its screen",
        format!(
            "With {SETTING} in its settings, an agent shows the screen when the person at the device allows it."
        ),
    )
    .child(
        small(secondary_button("copy-screen-setting", "Copy setting"))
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
    let (tone, detail) = match obstacle(node) {
        Some(obstacle) => (obstacle_tone(&obstacle), obstacle.reason.to_owned()),
        None => (Tone::Neutral, platform_label(&node.platform)),
    };
    clickable(tall_row(format!("screen-row-{id}")), is_chosen)
        .aria_label(format!("{name}, {detail}"))
        .child(icon_tile(device_icon(node), 32.0, tone))
        .child(two_lines(
            SharedString::from(name.clone()),
            problem_words(tone).truncate().child(detail),
        ))
        .on_click(on_click(cx, move |shell, window, cx| {
            let device = Target::new(id.as_str(), name.clone());
            shell.choose_screen(device, window, cx);
        }))
}

/// Nobody has to repair a device that waits for a person to sign in.
const fn obstacle_tone(obstacle: &Obstacle) -> Tone {
    if obstacle.needs_repair {
        Tone::Warn
    } else {
        Tone::Neutral
    }
}

fn connect_panel(
    ui: &Ui,
    screen: &RemoteScreen,
    device: &Target,
    cx: &Context<DesktopShell>,
) -> Div {
    let node = ui.state.node(&device.id);
    let is_offered = node.is_some_and(offers_screen);
    let obstacle = node.and_then(obstacle);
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
                cx.notify();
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
            let (tone, why, help) = match &obstacle {
                Some(it) => (obstacle_tone(it), it.reason, it.help),
                None => (
                    Tone::Neutral,
                    "This device does not offer its screen now",
                    "",
                ),
            };
            panel
                .child(div().text_body().child(problem_words(tone).child(why)))
                .when(!help.is_empty(), |panel| {
                    panel.child(
                        div()
                            .text_body()
                            .text_color(solid(theme().text2))
                            .child(help),
                    )
                })
        })
        .when(is_offered, |panel| {
            panel
                .when(node.is_some_and(may_have_password), |panel| {
                    panel.child(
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
                })
                .when(node.is_some_and(asks_somebody), |panel| {
                    panel.child(
                        div()
                            .text_body()
                            .child("Somebody at the device has to allow it."),
                    )
                })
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
