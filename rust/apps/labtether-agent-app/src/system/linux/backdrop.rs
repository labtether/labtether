//! The clear window under the panel on Wayland. An app cannot see clicks on other windows there,
//! so this one lies over them while the panel is open and closes it at the first click.

use gpui::layer_shell::{Anchor as Edge, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, Render, Styled, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, div, point, px, size,
};

struct Backdrop {
    panel: AnyWindowHandle,
}

impl Render for Backdrop {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let panel = self.panel;
        let close = move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
            let _ = panel.update(cx, |_, window, _| window.remove_window());
        };
        div()
            .size_full()
            .on_mouse_down(MouseButton::Left, close)
            .on_mouse_down(MouseButton::Right, close)
    }
}

/// Fills the screen except for the bars, so that a click on the icon still reaches the bar.
fn options() -> WindowOptions {
    WindowOptions {
        // A layer without a size that holds on to all edges gets the size from the compositor.
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(0.0), px(0.0)),
        ))),
        titlebar: None,
        focus: false,
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: "labtether-agent".to_owned(),
            layer: Layer::Top,
            anchor: Edge::all(),
            keyboard_interactivity: KeyboardInteractivity::None,
            ..LayerShellOptions::default()
        }),
        window_background: WindowBackgroundAppearance::Transparent,
        ..WindowOptions::default()
    }
}

/// Lies there as long as the panel `cx` belongs to.
pub fn put<T: 'static>(window: &Window, cx: &mut Context<T>) {
    let panel = window.window_handle();
    let opening = cx.open_window(options(), move |_, cx| cx.new(|_| Backdrop { panel }));
    cx.spawn(async move |view, cx| {
        let backdrop = match opening.await {
            Ok(backdrop) => backdrop,
            Err(error) => {
                eprintln!("a click beside the panel will not close it: {error}");
                return;
            }
        };
        let take_away = move |cx: &mut App| {
            let _ = backdrop.update(cx, |_, window, _| window.remove_window());
        };
        let watched = view.update(cx, |_, cx| {
            cx.on_release(move |_, cx| take_away(cx)).detach();
        });
        if watched.is_err() {
            cx.update(take_away);
        }
    })
    .detach();
}
