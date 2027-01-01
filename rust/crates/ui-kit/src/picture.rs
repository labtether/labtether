//! The picture at the start of a row, and the bar that shows how full something is.

use gpui::{
    Div, InteractiveElement, IntoElement, ParentElement, Styled, div, prelude::FluentBuilder, px,
    relative,
};

use crate::color::solid;
use crate::icons::{Icon, icon};
use crate::status::{Tone, status_dot};
use crate::tokens::theme;

/// An outlined tile for any picture. A warning or a fault puts a dot on its corner; a word next
/// to the tile says the same.
pub fn tile(size: f32, tone: Tone, picture: impl IntoElement) -> Div {
    framed(size, tone, picture, |frame| frame)
}

/// A [`tile`] with a line icon.
pub fn icon_tile(shape: Icon, size: f32, tone: Tone) -> Div {
    tile(size, tone, line_icon(shape, size))
}

/// An [`icon_tile`] that opens something by itself, outside a row. The line around it shows that
/// the pointer is on it, or that it is chosen.
pub fn open_tile(shape: Icon, size: f32, tone: Tone, chosen: bool) -> Div {
    framed(size, tone, line_icon(shape, size), |frame| {
        if chosen {
            frame.border_color(solid(theme().text2))
        } else {
            frame.hover(|style| style.border_color(solid(theme().text3)))
        }
    })
}

fn line_icon(shape: Icon, size: f32) -> impl IntoElement {
    icon(shape, (size * 0.5).round(), solid(theme().text2))
}

fn framed(size: f32, tone: Tone, picture: impl IntoElement, line: impl FnOnce(Div) -> Div) -> Div {
    let theme = theme();
    let frame = div()
        .flex()
        .items_center()
        .justify_center()
        .size_full()
        .rounded(px((size * 0.25).round()))
        .border_1()
        .border_color(solid(theme.field_line))
        .bg(solid(theme.surface))
        .child(picture);
    // GPUI draws the border of an element over its children, so the dot stands beside the frame.
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .child(line(frame))
        .when(matches!(tone, Tone::Warn | Tone::Bad), |tile| {
            tile.child(
                div()
                    .absolute()
                    .top(px(-4.0))
                    .right(px(-4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(12.0))
                    .rounded_full()
                    .bg(solid(theme.surface))
                    .child(status_dot(tone)),
            )
        })
}

/// A thin bar that is `percent` full. It has a colour only for a warning or a fault.
pub fn meter(percent: f64, tone: Tone) -> Div {
    let theme = theme();
    let fill = match tone {
        Tone::Warn | Tone::Bad => tone.dot(),
        Tone::Ok | Tone::Neutral => theme.text3,
    };
    let part = (percent / 100.0).clamp(0.0, 1.0) as f32;
    div()
        .h(px(4.0))
        .rounded_full()
        .bg(solid(theme.track))
        .child(
            div()
                .h_full()
                .w(relative(part))
                .rounded_full()
                .bg(solid(fill)),
        )
}
