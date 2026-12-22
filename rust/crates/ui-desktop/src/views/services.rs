//! Services: what runs where, and a button that opens it.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{
    clickable, detail_panel, empty_state, key_value, list_row, primary_button, quiet_button,
    segment, segments, small,
};
use labtether_ui_state::forms::records::{RecordKind, ServiceForm};
use labtether_ui_state::{HubAction, ListFilter, ServiceItem, Target, title_case};

use super::long_list::{Row, equal_rows};
use super::parts::{
    ActionMenu, close_panel, device_link, health_tone, moment, no_rows, on_click, one_line,
    row_dot, state_word,
};
use super::record_buttons::{edit_item, with_new_button};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let infra = &ui.state.infra;
    let empty = || {
        if infra.services.is_empty() {
            empty_state("No services yet", "")
        } else {
            empty_state("No service has a problem", "")
        }
    };
    let choice = |id: &'static str, label: &'static str, filter: ListFilter| {
        segment(id, label, *infra.services.filter() == filter).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.state.infra.services.set_filter(filter);
                cx.notify();
            },
        ))
    };
    let service_row: Row = |ui, index, cx| {
        let service = ui.state.infra.services.shown_at(index)?;
        Some(row(ui, service, cx).into_any_element())
    };
    let page = match infra.services.shown_count() {
        0 => PageView::new(no_rows(ui, empty, cx)),
        count => equal_rows("services", count, None, service_row, cx),
    };
    let page = page
        .toolbar(
            div().flex().child(
                segments()
                    .child(choice("services-filter-all", "All", ListFilter::All))
                    .child(choice(
                        "services-filter-problems",
                        "Problems",
                        ListFilter::Narrow,
                    )),
            ),
        )
        .panel(
            infra.selected_service_id.clone().unwrap_or_default(),
            infra
                .selected_service()
                .map(|service| details(ui, service, cx)),
        );
    let new = || RecordKind::Service(ServiceForm::default());
    with_new_button(page, ui, Kind::Service, "New service", new, cx)
}

fn row(ui: &Ui, service: &ServiceItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let id = service.id.clone();
    let selected = ui.state.infra.selected_service_id.as_deref() == Some(id.as_str());
    let tone = health_tone(service.status);
    clickable(list_row(format!("service-row-{id}")), selected)
        .child(row_dot(tone))
        .child(one_line(
            SharedString::from(service.name.clone()),
            service.host_name.clone(),
        ))
        .child(state_word(tone, service.status.label()))
        .child(div().flex().flex_none().justify_end().w(px(56.0)).children(
            web_address(service).map(|url| {
                small(quiet_button(format!("service-open-{id}"), "Open")).on_click(cx.listener(
                    move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.open_url(&url);
                    },
                ))
            }),
        ))
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.state.infra.selected_service_id = Some(id.clone());
            cx.notify();
        }))
}

/// The address, when a browser can open it.
fn web_address(service: &ServiceItem) -> Option<String> {
    let url = service.url.as_deref()?;
    let is_web = url.starts_with("http://") || url.starts_with("https://");
    is_web.then(|| url.to_owned())
}

fn details(ui: &Ui, service: &ServiceItem, cx: &Context<DesktopShell>) -> Div {
    let tone = health_tone(service.status);
    let menu = ActionMenu::new(ui, "service-menu", &service.name, cx);
    let menu = edit_item(menu, ui, Kind::Service, &service.id)
        .hub(HubAction::DeleteService(Target::new(
            &*service.id,
            &*service.name,
        )))
        .build();
    let open = web_address(service).map(|url| {
        small(primary_button("service-open", "Open"))
            .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
    });
    detail_panel(service.name.clone(), close_panel(cx))
        .debug_selector(|| "service-detail".to_owned())
        .child(state_word(tone, service.status.label()))
        .when(open.is_some() || menu.is_some(), |panel| {
            panel.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .children(open)
                    .children(menu),
            )
        })
        .child(
            div()
                .flex()
                .flex_col()
                .children(service.url.clone().map(|url| key_value("Address", url)))
                .when(!service.host_id.is_empty(), |rows| {
                    rows.child(key_value(
                        "Device",
                        device_link(ui, "service-host", &service.host_id, &service.host_name, cx),
                    ))
                })
                .when(!service.category.trim().is_empty(), |rows| {
                    rows.child(key_value("Category", title_case(&service.category)))
                })
                .children(
                    service
                        .checked_unix
                        .map(|unix| key_value("Checked", moment(ui, unix))),
                ),
        )
}
