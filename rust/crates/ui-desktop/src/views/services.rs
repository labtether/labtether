//! Services: what runs where, and a button that opens it.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{
    Icon, TextStyles, Tone, clickable, detail_panel, empty_state, icon_tile, key_value, list_row,
    quiet_button, secondary_button, segment, segments, service_logo, small, solid, tile,
};
use labtether_ui_state::forms::records::{RecordKind, ServiceForm};
use labtether_ui_state::{HubAction, ListFilter, Page, ServiceItem, Target, title_case};

use super::device_rows::problem_words;
use super::long_list::{Row, equal_rows};
use super::parts::{
    ActionMenu, DOT, close_panel, device_link, health_tone, moment, no_rows, on_click, state_word,
};
use super::record_buttons::{edit_item, with_new_button};
use super::{PageView, Ui};
use crate::DesktopShell;

const TILE: f32 = 28.0;
const ADDRESS_WIDTH: f32 = 220.0;
/// Below this a page has no room for every column.
const NARROW: f32 = 760.0;

pub(super) fn is_narrow(ui: &Ui) -> bool {
    ui.page_width < NARROW
}

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let infra = &ui.state.infra;
    let empty = || {
        if infra.services.is_empty() {
            empty_state("No services yet", "")
        } else if !infra.services.filter().query.trim().is_empty() {
            empty_state("No matches", "")
        } else {
            empty_state("No service has a problem", "")
        }
    };
    let choice = |id: &'static str, label: &'static str, filter: ListFilter| {
        segment(id, label, infra.services.filter().list == filter).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.state.infra.filter_services(filter);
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
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(div().w(px(360.0)).child(ui.inputs.services_filter.clone()))
                .child(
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
    let has_panel = ui.state.infra.selected_service_id.is_some();
    let has_room = !is_narrow(ui) && !has_panel;
    let tone = health_tone(service.status);
    let detail = match state(service) {
        // Beside the details there is room for one of the two, and the host is in the details.
        Some(state) if is_narrow(ui) && has_panel => problem_words(tone).truncate().child(state),
        state => place_and_state(service.host_name.clone(), tone, state),
    };
    clickable(list_row(format!("service-row-{id}")), selected)
        .aria_label(format!("{}, {}", service.name, service.status.label()))
        .child(picture(service))
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(10.0))
                .child(div().text_name().truncate().child(service.name.clone()))
                .child(detail.flex_1().min_w(px(0.0)).text_meta()),
        )
        .when(has_room, |row| {
            row.child(
                div()
                    .flex_none()
                    .w(px(ADDRESS_WIDTH))
                    .text_meta()
                    .truncate()
                    .child(short_address(service)),
            )
        })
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

/// The logo of the service, or a globe for one that the app does not know.
fn picture(service: &ServiceItem) -> Div {
    let tone = health_tone(service.status);
    logo_tile([&*service.name], Icon::Services, TILE, tone)
}

/// A tile with the logo that the first of `names` leads to, or with a line icon.
pub(super) fn logo_tile<'a>(
    names: impl IntoIterator<Item = &'a str>,
    other: Icon,
    size: f32,
    tone: Tone,
) -> Div {
    let logo_size = (size * 0.58).round();
    let mut names = names.into_iter();
    match names.find_map(|name| service_logo(name, logo_size)) {
        Some(logo) => tile(size, tone, logo),
        None => icon_tile(other, size, tone),
    }
}

/// The quiet line of a row: where something is, and behind it its state, which has a colour only
/// when it needs a person.
pub(super) fn place_and_state(
    place: impl IntoElement,
    tone: Tone,
    state: Option<impl Into<SharedString>>,
) -> Div {
    let line = div().flex().flex_row().min_w(px(0.0));
    let line = line.child(div().min_w(px(0.0)).truncate().child(place));
    match state {
        Some(state) => line.child(div().flex_none().child(DOT)).child(
            problem_words(tone)
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .child(state.into()),
        ),
        None => line,
    }
}

/// A service that is up needs no word.
fn state(service: &ServiceItem) -> Option<&'static str> {
    (health_tone(service.status) != Tone::Ok).then(|| service.status.label())
}

/// "192.0.2.30:3000" for "http://192.0.2.30:3000/".
fn short_address(service: &ServiceItem) -> SharedString {
    let url = service.url.as_deref().unwrap_or_default();
    let address = url.split_once("://").map_or(url, |(_, address)| address);
    SharedString::from(address.trim_end_matches('/').to_owned())
}

/// Logo and name. It opens the service in a browser, or its details when that is not possible.
pub(super) fn launcher(service: &ServiceItem, cx: &Context<DesktopShell>) -> Stateful<Div> {
    let (id, url) = (service.id.clone(), web_address(service));
    let tone = health_tone(service.status);
    let is_problem = service.status.is_problem();
    clickable(list_row(format!("launch-{id}")), false)
        .gap(px(10.0))
        .child(picture(service))
        .child(
            div()
                .min_w(px(0.0))
                .text_body()
                .truncate()
                .when(is_problem, |name| name.text_color(solid(tone.word())))
                .child(service.name.clone()),
        )
        .aria_label(format!("{}, {}", service.name, service.status.label()))
        .on_click(on_click(cx, move |shell, _, cx| match &url {
            Some(url) => cx.open_url(url),
            None => {
                shell.state.infra.selected_service_id = Some(id.clone());
                shell.select_page(Page::Services, cx);
            }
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
        small(secondary_button("service-open", "Open"))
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
