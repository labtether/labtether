//! GNOME leaves the title bar of a Wayland window to the app. Without one the window could not
//! be moved, and not be closed with the mouse.

use gpui::{
    Decorations, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use labtether_ui_kit::{Icon, TextStyles, icon_button, solid, theme};

/// The room that the page of the window leaves at its edges; the bar goes over it.
const PAGE_ROOM: f32 = 20.0;

/// The bar, where the desktop draws none.
pub fn title_bar(window: &Window) -> Option<impl IntoElement + use<>> {
    if !matches!(window.window_decorations(), Decorations::Client { .. }) {
        return None;
    }
    let close = icon_button("close-window", Icon::Close, "Close")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, window, _| window.remove_window());
    Some(
        div()
            .id("title-bar")
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(40.0))
            .mt(px(-PAGE_ROOM))
            .mx(px(-PAGE_ROOM))
            .pl(px(PAGE_ROOM))
            .pr(px(6.0))
            .border_b_1()
            .border_color(solid(theme().divider))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .child(div().text_meta().child("LabTether Agent"))
            .child(close),
    )
}
