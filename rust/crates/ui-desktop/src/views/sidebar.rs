//! The sidebar: the pages, and the Hub at the bottom.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, transparent_black,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, focus_ring, icon, service_logo, solid, status_dot, theme,
};
use labtether_ui_state::{Page, Section, hub_name};

use super::Ui;
use super::parts::connection_words;
use crate::DesktopShell;

/// With the space around it.
pub(super) const WIDTH: f32 = 228.0;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let theme = theme();
    let [pages, access, bottom] = Page::SIDEBAR;
    let block = |sections: &'static [Section]| {
        div().flex().flex_col().flex_none().gap(px(2.0)).children(
            sections
                .iter()
                .filter_map(|section| nav_item(section, ui, cx)),
        )
    };
    let panel = div()
        .flex()
        .flex_col()
        .size_full()
        .px(px(10.0))
        .rounded(px(14.0))
        .border_1()
        .border_color(solid(theme.ring))
        .bg(solid(theme.surface))
        .child(
            div()
                .flex()
                .flex_none()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .px(px(9.0))
                .pt(px(16.0))
                .pb(px(14.0))
                .children(service_logo("LabTether", 24.0))
                .child(div().text_head().child("LabTether")),
        )
        .child(
            div()
                .id("sidebar-pages")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .gap(px(14.0))
                .overflow_y_scroll()
                .restrict_scroll_to_axis()
                .child(block(pages))
                .child(block(access)),
        )
        .child(block(bottom).pt(px(8.0)))
        .child(hub_footer(ui, cx));
    div()
        .flex_none()
        .w(px(WIDTH))
        .h_full()
        .py(px(12.0))
        .pl(px(12.0))
        .child(panel)
}

/// Opens the first page of the section that this person may see.
fn nav_item(
    section: &'static Section,
    ui: &Ui,
    cx: &Context<DesktopShell>,
) -> Option<Stateful<Div>> {
    let theme = theme();
    let first = *ui.state.open_pages_of(section).first()?;
    let active = section.pages.contains(&ui.state.active_page);
    let color = solid(if active { theme.text } else { theme.text2 });
    let alerts = match first {
        Page::Alerts => ui.state.fleet_counts().active_alerts,
        _ => 0,
    };
    let spoken = match alerts {
        0 => section.title.to_owned(),
        count => format!("{}, {count} open", section.title),
    };
    let id = format!("nav-{}", section.title.to_lowercase().replace(' ', "-"));
    let item = div()
        .id(gpui::SharedString::from(id.clone()))
        .debug_selector(move || id)
        .role(Role::Link)
        .aria_label(spoken)
        .aria_selected(active)
        .tab_index(0)
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(11.0))
        .h(px(36.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(transparent_black())
        .cursor_pointer()
        .when(active, |item| item.bg(solid(theme.selected)))
        .when(!active, |item| {
            item.hover(move |style| style.bg(solid(theme.hover)))
        })
        .focus_visible(focus_ring)
        .child(icon(page_icon(section.pages[0]), 18.0, color))
        .child(
            div()
                .flex_1()
                .text_body()
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(section.title),
        )
        .when(alerts > 0, |item| {
            item.child(
                div()
                    .text_meta()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(solid(theme.bad_text))
                    .child(alerts.to_string()),
            )
        })
        .on_click(cx.listener(move |shell, _: &ClickEvent, _, cx| shell.select_page(first, cx)));
    Some(item)
}

/// The only place that always shows the Hub. It opens Settings, where the rest is.
fn hub_footer(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let (tone, words) = connection_words(ui.state, ui.clock);
    let name = if ui.state.has_hub() {
        hub_name(&ui.state.settings.hub_url).to_owned()
    } else if ui.state.starting {
        "Hub".to_owned()
    } else {
        "No Hub".to_owned()
    };
    div().flex_none().py(px(10.0)).child(
        div()
            .id("hub-status")
            .debug_selector(|| "hub-status".to_owned())
            .role(Role::Button)
            .aria_label(format!("{name}, {words}"))
            .tab_index(0)
            .flex()
            .flex_row()
            .items_start()
            .gap(px(10.0))
            .px(px(13.0))
            .py(px(9.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(transparent_black())
            .bg(solid(theme().hover))
            .cursor_pointer()
            .hover(|style| style.bg(solid(theme().selected)))
            .focus_visible(focus_ring)
            .child(div().pt(px(5.0)).child(status_dot(tone)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_meta()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(solid(theme().text))
                            .truncate()
                            .child(name),
                    )
                    .child(
                        div()
                            .text_meta()
                            .when(tone == Tone::Bad, |line| {
                                line.text_color(solid(theme().bad_text))
                            })
                            .truncate()
                            .child(words),
                    ),
            )
            .on_click(cx.listener(|shell, _: &ClickEvent, _, cx| {
                shell.select_page(Page::Settings, cx);
            })),
    )
}

pub(super) const fn page_icon(page: Page) -> Icon {
    match page {
        Page::Dashboard => Icon::Dashboard,
        Page::Devices => Icon::Devices,
        Page::Topology => Icon::Topology,
        Page::Services => Icon::Services,
        Page::Containers => Icon::Containers,
        Page::Terminal => Icon::Terminal,
        Page::Files => Icon::Files,
        Page::RemoteView => Icon::RemoteView,
        Page::Logs => Icon::Logs,
        Page::Alerts => Icon::Alerts,
        Page::Actions => Icon::Actions,
        Page::Webhooks => Icon::Webhooks,
        Page::Schedules => Icon::Schedules,
        Page::Groups => Icon::Groups,
        Page::Health => Icon::Health,
        Page::Users => Icon::Users,
        Page::Security => Icon::Security,
        Page::AuditLog => Icon::AuditLog,
        Page::Settings => Icon::Settings,
    }
}
