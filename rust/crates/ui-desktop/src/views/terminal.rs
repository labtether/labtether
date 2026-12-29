//! Terminal: shells on devices in tabs, and the devices to open one on.

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role,
    SharedString, Stateful, StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, clickable, empty_state, icon_button, primary_button, secondary_button,
    section, section_title, sheet, small, solid, status_dot, tall_row, theme, two_lines,
};
use labtether_ui_state::{Target, platform_label};

use super::consoles::console_summary;
use super::long_list::equal_rows;
use super::parts::{no_rows, on_click};
use super::{PageView, Ui};
use crate::DesktopShell;
use crate::terminal::{Phase, TerminalTab, offers_terminal};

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
    let nodes = ui.state.nodes.iter().enumerate();
    let places: Vec<usize> = nodes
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
            let node = ui.state.nodes.get(*places.get(index)?)?;
            let name = ui.state.device_name(&node.asset_id).to_owned();
            let device = Target::new(node.asset_id.as_str(), name.clone());
            let row = clickable(tall_row(format!("terminal-on-{}", device.id)), false)
                .child(two_lines(
                    SharedString::from(name),
                    platform_label(&node.platform),
                ))
                .on_click(on_click(cx, move |shell, window, cx| {
                    shell.open_terminal(device.clone(), window, cx)
                }));
            Some(row.into_any_element())
        };
        return equal_rows("terminal-devices", count, None, row, cx);
    }

    let console_rows = consoles.iter().map(|console| {
        let target = Target::new(console.id.as_str(), console.name.as_str());
        let detail = console_summary(ui, console);
        clickable(tall_row(format!("console-open-{}", console.id)), false)
            .child(two_lines(console.name.clone(), detail))
            .on_click(on_click(cx, move |shell, window, cx| {
                shell.open_console(target.clone(), window, cx)
            }))
    });
    let device_rows = places.iter().filter_map(|&idx| {
        let node = ui.state.nodes.get(idx)?;
        let name = ui.state.device_name(&node.asset_id).to_owned();
        let device = Target::new(node.asset_id.as_str(), name.clone());
        Some(
            clickable(tall_row(format!("terminal-on-{}", device.id)), false)
                .child(two_lines(
                    SharedString::from(name),
                    platform_label(&node.platform),
                ))
                .on_click(on_click(cx, move |shell, window, cx| {
                    shell.open_terminal(device.clone(), window, cx)
                })),
        )
    });
    let mut stack = div().flex().flex_col().gap(px(24.0)).child(section(
        section_title("Consoles (IPMI SOL & Serial)"),
        sheet().children(console_rows),
    ));
    if !places.is_empty() {
        stack = stack.child(section(
            section_title("Devices"),
            sheet().children(device_rows),
        ));
    }
    PageView::new(stack)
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
    let ended = matches!(tab.view.read(cx).phase(), Phase::Ended { .. });
    let color = match (shown, ended) {
        (_, true) => theme().text3,
        (true, false) => theme().text,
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
        .aria_label(title.clone())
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
    let id = tab.id;
    let (tone, words, when, button): (_, _, _, Option<AnyElement>) = match tab.view.read(cx).phase()
    {
        Phase::Open if tab.view.read(cx).is_recorded() => {
            (Tone::Bad, "Recorded".to_owned(), None, None)
        }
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
