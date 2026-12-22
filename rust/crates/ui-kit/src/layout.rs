//! Sheets, rows and the other parts pages are built from.

use gpui::{
    Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, transparent_black,
};

use crate::buttons::{focus_ring, named};
use crate::color::solid;
use crate::text::TextStyles;
use crate::tokens::theme;

/// The one title of a page. Add actions with `.child(...)`; they go to the right.
pub fn page_title(title: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_none()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .min_h(px(32.0))
        .child(div().flex_1().text_title().child(title.into()))
}

/// Title above a sheet. Add a link or a count with `.child(...)`; it goes to the right.
pub fn section_title(title: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(16.0))
        .child(div().flex_1().text_section().child(title.into()))
}

/// A titled sheet: the usual block of a page.
pub fn section(title: impl IntoElement, sheet: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(8.0))
        .child(title)
        .child(sheet)
}

/// The raised area that holds rows.
pub fn sheet() -> Div {
    let theme = theme();
    div()
        .flex()
        .flex_col()
        .flex_none()
        .p(px(4.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(solid(theme.ring))
        .bg(solid(theme.surface))
}

fn row(id: impl Into<SharedString>, height: f32) -> Stateful<Div> {
    named(id)
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .min_h(px(height))
        .px(px(11.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(transparent_black())
}

/// A 36 px row with one line of text.
pub fn list_row(id: impl Into<SharedString>) -> Stateful<Div> {
    row(id, 36.0)
}

/// A 48 px row for [`two_lines`].
pub fn tall_row(id: impl Into<SharedString>) -> Stateful<Div> {
    row(id, 48.0)
}

/// Makes a row open something: pointer, hover, chosen state and keyboard focus.
pub fn clickable(row: Stateful<Div>, selected: bool) -> Stateful<Div> {
    let theme = theme();
    row.role(Role::Button)
        .aria_selected(selected)
        .tab_index(0)
        .cursor_pointer()
        .when(selected, |row| row.bg(solid(theme.selected)))
        .when(!selected, |row| {
            row.hover(move |style| style.bg(solid(theme.hover)))
        })
        .focus_visible(focus_ring)
}

/// Name above detail. Both are cut short with an ellipsis when the row is too narrow.
pub fn two_lines(name: impl IntoElement, detail: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .child(div().text_name().truncate().child(name))
        .child(div().text_meta().truncate().child(detail))
}

/// A quiet sentence inside a sheet, such as why a list could not load.
pub fn note(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(12.0))
        .py(px(10.0))
        .text_body()
        .text_color(solid(theme().text2))
        .child(text.into())
}

/// What an empty page shows: a short fact and at most one button, added with `.child(...)`.
pub fn empty_state(title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    let detail: SharedString = detail.into();
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(12.0))
        .px(px(24.0))
        .py(px(40.0))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.0))
                .child(div().text_name().text_center().child(title.into()))
                .when(!detail.is_empty(), |block| {
                    block.child(
                        div()
                            .max_w(px(420.0))
                            .text_meta()
                            .text_center()
                            .child(detail),
                    )
                }),
        )
}

/// A label and its value on one line, for detail panels and settings.
pub fn key_value(label: impl Into<SharedString>, value: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_start()
        .gap(px(12.0))
        .py(px(4.0))
        .child(
            div()
                .w(px(108.0))
                .flex_none()
                .text_body()
                .text_color(solid(theme().text3))
                .child(label.into()),
        )
        .child(div().flex_1().min_w(px(0.0)).text_body().child(value))
}

/// A small label for a short word such as a feature of a device.
pub fn chip(label: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px(px(6.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .bg(solid(theme().track))
        .text_micro()
        .font_weight(FontWeight::MEDIUM)
        .text_color(solid(theme().text2))
        .child(label.into())
}

/// The panel beside a list that shows the chosen item. `close` is its close button.
pub fn detail_panel(title: impl Into<SharedString>, close: impl IntoElement) -> Div {
    sheet().w(px(320.0)).p(px(16.0)).gap(px(12.0)).child(
        div()
            .flex()
            .flex_none()
            .flex_row()
            .items_start()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_head()
                    .child(title.into()),
            )
            .child(close),
    )
}
