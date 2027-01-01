//! Terminal: shells on devices in tabs, and the devices to open one on.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ListSizingBehavior,
    ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px, uniform_list,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, clickable, empty_state, icon_button, icon_tile, primary_button,
    secondary_button, section, section_title, sheet, small, solid, status_dot, tall_row, theme,
    two_lines,
};
use labtether_ui_state::{Target, platform_label};

use super::consoles::console_summary;
use super::device_rows::device_choice;
use super::long_list::equal_rows;
use super::parts::{no_rows, on_click};
use super::{PageView, Ui};
use crate::DesktopShell;
use crate::terminal::{Phase, TerminalTab, offers_terminal};

/// More consoles than this scroll by themselves, so that the devices above keep their room.
const CONSOLES_VIRTUALIZE_AT: usize = 4;
const CONSOLES_HEIGHT: f32 = 4.5 * 48.0;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    if !ui.state.can("terminal:write") {
        let words = "You do not have access to this page";
        return PageView::new(sheet().child(empty_state(words, "")));
    }
    let shown = ui.terminals.shown();
    let page = match shown {
        Some(tab) => PageView::filling(terminal(ui, tab, cx)),
        None => devices(ui, cx),
    };
    let page = if ui.terminals.tabs().is_empty() {
        page
    } else {
        page.toolbar(tabs(ui, cx))
    };
    if let Some(tab) = shown {
        let mut page = page;
        if tab.is_console && tab.view.read(cx).phase() == Phase::Open {
            let id = tab.id;
            page = page.action(
                secondary_button("terminal-send-break", "Send Break")
                    .on_click(on_click(cx, move |shell, _, cx| {
                        shell.send_terminal_break(id, cx)
                    })),
            );
        }
        page.action(
            primary_button("new-terminal", "New terminal")
                .on_click(on_click(cx, |shell, window, cx| {
                    shell.show_terminal(None, window, cx)
                })),
        )
    } else {
        page
    }
}

/// The connected devices that offer a terminal, plus saved IPMI SOL and serial consoles.
fn devices(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let places: Vec<usize> = ui
        .state
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| offers_terminal(node))
        .map(|(place, _)| place)
        .collect();
    let consoles = &ui.state.admin.consoles;
    if places.is_empty() && consoles.is_empty() {
        let empty = || empty_state("No connected device or saved console is available", "");
        return PageView::new(no_rows(ui, empty, cx));
    }
    if consoles.is_empty() {
        let count = places.len();
        let row = move |ui: &Ui, index: usize, cx: &Context<DesktopShell>| {
            device_row(ui, *places.get(index)?, cx)
        };
        return equal_rows("terminal-devices", count, None, row, cx);
    }

    let consoles_sheet = if consoles.len() <= CONSOLES_VIRTUALIZE_AT {
        let rows = (0..consoles.len()).filter_map(|i| console_row(ui, i, cx));
        sheet().children(rows)
    } else {
        let clock = ui.clock.clone();
        let mut list = uniform_list(
            "terminal-consoles",
            consoles.len(),
            cx.processor(move |shell, range: Range<usize>, _, cx| {
                let ui = shell.ui(&clock);
                range
                    .map(|i| div().w_full().children(console_row(&ui, i, cx)))
                    .collect::<Vec<_>>()
            }),
        )
        .w_full()
        .h(px(CONSOLES_HEIGHT));
        list.style().restrict_scroll_to_axis = Some(true);
        sheet().child(list)
    };
    let consoles_section = section(section_title("Consoles"), consoles_sheet);
    if places.is_empty() {
        return PageView::new(consoles_section);
    }

    let count = places.len();
    let clock = ui.clock.clone();
    let mut device_list = uniform_list(
        "terminal-devices",
        count,
        cx.processor(move |shell, range: Range<usize>, _, cx| {
            let ui = shell.ui(&clock);
            range
                .map(|i| {
                    let row = places.get(i).and_then(|&idx| device_row(&ui, idx, cx));
                    div().w_full().children(row)
                })
                .collect::<Vec<_>>()
        }),
    )
    .with_sizing_behavior(ListSizingBehavior::Infer)
    .w_full()
    .min_h(px(0.0))
    .flex_shrink_1();
    device_list.style().restrict_scroll_to_axis = Some(true);
    let devices_sheet = sheet().flex_shrink_1().min_h(px(0.0)).child(device_list);
    let devices_section = section(section_title("Devices"), devices_sheet)
        .flex_shrink_1()
        .min_h(px(0.0));
    // The consoles stay in view below a long list of devices.
    PageView::filling(
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .gap(px(24.0))
            .child(devices_section)
            .child(consoles_section),
    )
}

fn console_row(ui: &Ui, index: usize, cx: &Context<DesktopShell>) -> Option<AnyElement> {
    let console = ui.state.admin.consoles.get(index)?;
    let target = Target::new(console.id.as_str(), console.name.as_str());
    let detail = console_summary(ui, console);
    Some(
        clickable(tall_row(format!("console-open-{}", console.id)), false)
            .aria_label(console.name.clone())
            .child(icon_tile(Icon::Terminal, 32.0, Tone::Neutral))
            .child(two_lines(console.name.clone(), detail))
            .on_click(on_click(cx, move |shell, window, cx| {
                shell.open_console(target.clone(), window, cx)
            }))
            .into_any_element(),
    )
}

fn device_row(ui: &Ui, node_idx: usize, cx: &Context<DesktopShell>) -> Option<AnyElement> {
    let node = ui.state.nodes.get(node_idx)?;
    let name = ui.state.device_name(&node.asset_id).to_owned();
    let device = Target::new(node.asset_id.as_str(), name);
    Some(
        device_choice(
            ui,
            format!("terminal-on-{}", device.id),
            node,
            platform_label(&node.platform),
            false,
        )
        .on_click(on_click(cx, move |shell, window, cx| {
            shell.open_terminal(device.clone(), window, cx)
        }))
        .into_any_element(),
    )
}

fn tabs(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let shown = ui.terminals.shown().map(|tab| tab.id);
    let tabs = ui.terminals.tabs().iter();
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(4.0))
        .children(tabs.map(|tab| tab_button(tab, shown == Some(tab.id), cx)))
}

fn tab_button(tab: &TerminalTab, shown: bool, cx: &Context<DesktopShell>) -> Stateful<Div> {
    let (id, title) = (tab.id, SharedString::from(tab.title()));
    let ended = tab.view.read(cx).is_ended();
    let color = match (shown, ended) {
        (true, _) => theme().text,
        (false, true) => theme().text3,
        (false, false) => theme().text2,
    };
    let close = icon_button(
        format!("terminal-close-{id}"),
        Icon::Close,
        format!("Close terminal on {title}"),
    )
    .on_click(cx.listener(move |shell, _: &gpui::ClickEvent, window, cx| {
        cx.stop_propagation();
        shell.close_terminal(id, window, cx);
    }));
    let selector = format!("terminal-tab-{id}");
    let tab = div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .h(px(32.0))
        .pl(px(11.0))
        .pr(px(2.0))
        .rounded(px(8.0));
    clickable(tab, shown)
        .role(Role::Tab)
        .aria_label(if ended {
            SharedString::from(format!("{title}, ended"))
        } else {
            title.clone()
        })
        .on_click(on_click(cx, move |shell, window, cx| {
            shell.show_terminal(Some(id), window, cx)
        }))
        .child(
            div()
                .max_w(px(200.0))
                .truncate()
                .text_meta()
                .font_weight(FontWeight::MEDIUM)
                .text_color(solid(color))
                .child(title),
        )
        .children(ended.then(|| {
            let word = div().flex_none().text_meta().child("Ended");
            word.when(shown, |word| word.text_color(solid(theme().text2)))
        }))
        .child(close)
}

/// The shell, and a line below it while there is none.
fn terminal(ui: &Ui, tab: &TerminalTab, cx: &Context<DesktopShell>) -> Div {
    div()
        .debug_selector(|| "terminal-screen".to_owned())
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(solid(theme().ring))
        .bg(solid(theme().sunk))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .p(px(10.0))
                .child(tab.view.clone()),
        )
        .children(state_line(ui, tab, cx))
}

fn state_line(ui: &Ui, tab: &TerminalTab, cx: &Context<DesktopShell>) -> Option<Div> {
    let view = tab.view.read(cx);
    let id = tab.id;
    let (tone, words, when, button): (_, _, _, Option<AnyElement>) = match view.phase() {
        Phase::Open if view.is_recorded() => (Tone::Bad, "Recorded".to_owned(), None, None),
        Phase::Open => return None,
        Phase::Connecting => {
            let words = format!("Connecting to {}", tab.device.name);
            (Tone::Neutral, words, None, None)
        }
        Phase::Ended { reason, unix } => {
            let button =
                small(secondary_button("terminal-reopen", "Open again"))
                    .on_click(on_click(cx, move |shell, window, cx| {
                        shell.reopen_terminal(id, window, cx)
                    }));
            // A shell that a person left with "exit" is not a fault.
            let left = reason == "The shell ended.";
            let tone = if left { Tone::Neutral } else { Tone::Bad };
            let when = ui.clock.short(unix);
            (tone, reason, Some(when), Some(button.into_any_element()))
        }
    };
    Some(
        div()
            .debug_selector(|| "terminal-state".to_owned())
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .min_h(px(44.0))
            .px(px(14.0))
            .py(px(8.0))
            .border_t_1()
            .border_color(solid(theme().divider))
            .bg(solid(theme().surface))
            .child(status_dot(tone))
            .child(div().min_w(px(0.0)).text_body().child(words))
            .children(when.map(|when| div().flex_none().text_meta().child(when)))
            .child(div().flex_1())
            .children(button),
    )
}
