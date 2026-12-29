//! The sidebar: the pages in groups, and the Hub at the bottom.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, transparent_black,
};
use labtether_ui_kit::{Icon, TextStyles, Tone, focus_ring, icon, solid, status_dot, theme};
use labtether_ui_state::{Page, hub_name};

use super::Ui;
use super::parts::connection_words;
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let theme = theme();
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(220.0))
        .h_full()
        .px(px(12.0))
        .bg(solid(theme.surface))
        .border_r_1()
        .border_color(solid(theme.divider))
        .child(
            div()
                .flex_none()
                .px(px(10.0))
                .pt(px(16.0))
                .pb(px(10.0))
                .text_head()
                .child("LabTether"),
        )
        .child(
            div()
                .id("sidebar-pages")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .pb(px(12.0))
                .overflow_y_scroll()
                .restrict_scroll_to_axis()
                .children(Page::GROUPS.iter().filter_map(|group| {
                    let has_any = group
                        .pages
                        .iter()
                        .any(|&page| ui.state.rights.as_ref().is_none_or(|me| me.may_open(page)));
                    has_any.then(|| page_group(group.title, group.pages, ui, cx))
                })),
        )
        .child(hub_footer(ui, cx))
}

fn page_group(
    title: Option<&'static str>,
    pages: &'static [Page],
    ui: &Ui,
    cx: &Context<DesktopShell>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .children(title.map(|title| {
            div()
                .px(px(10.0))
                .pt(px(12.0))
                .pb(px(4.0))
                .text_micro()
                .child(title)
        }))
        .children(
            pages
                .iter()
                .copied()
                .filter(|&page| ui.state.rights.as_ref().is_none_or(|me| me.may_open(page)))
                .map(|page| nav_item(page, ui, cx)),
        )
}

fn nav_item(page: Page, ui: &Ui, cx: &Context<DesktopShell>) -> Stateful<Div> {
    let theme = theme();
    let active = page == ui.state.active_page;
    let color = solid(if active { theme.text } else { theme.text2 });
    let alerts = match page {
        Page::Alerts => ui.state.fleet_counts().active_alerts,
        _ => 0,
    };
    let id = format!("nav-{}", page.slug());
    div()
        .id(gpui::SharedString::from(id.clone()))
        .debug_selector(move || id)
        .role(Role::Link)
        .aria_label(page.title())
        .aria_selected(active)
        .tab_index(0)
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .h(px(29.0))
        .px(px(9.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(transparent_black())
        .cursor_pointer()
        .when(active, |item| item.bg(solid(theme.selected)))
        .when(!active, |item| {
            item.hover(move |style| style.bg(solid(theme.hover)))
        })
        .focus_visible(focus_ring)
        .child(icon(page_icon(page), 16.0, color))
        .child(
            div()
                .flex_1()
                .text_body()
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(page.title()),
        )
        .when(alerts > 0, |item| {
            item.child(
                div()
                    .text_meta()
                    .text_color(solid(theme.bad_text))
                    .child(alerts.to_string()),
            )
        })
        .on_click(cx.listener(move |shell, _: &ClickEvent, _, cx| shell.select_page(page, cx)))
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
    div()
        .flex_none()
        .py(px(12.0))
        .border_t_1()
        .border_color(solid(theme().divider))
        .child(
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
                .px(px(9.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(transparent_black())
                .cursor_pointer()
                .hover(|style| style.bg(solid(theme().hover)))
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
