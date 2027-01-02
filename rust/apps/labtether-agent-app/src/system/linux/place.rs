//! Where the panel opens, and what makes it behave like a panel on X11 and on Wayland.

use gpui::layer_shell::{Anchor as Edge, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui::{App, Bounds, Context, Pixels, Size, Window, WindowKind, WindowOptions, point, px};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::super::Anchor;
use super::x11::{self, Area};
use super::{backdrop, wayland};

const WAYLAND: &str = "Wayland";
const X11: &str = "X11";
/// Between the panel and the bar or the edge of the screen.
const GAP: f32 = 8.0;

/// Beside the click. Wayland does not let an app place its windows; see [`as_panel`].
pub fn place(anchor: Option<Anchor>, size: Size<Pixels>, cx: &App) -> Bounds<Pixels> {
    let middle = Bounds::centered(None, size, cx);
    let (Some(click), X11) = (anchor, cx.compositor_name()) else {
        return middle;
    };
    let (area, width) = match x11::free_area(click.x, click.y) {
        Ok(found) => found,
        Err(error) => {
            eprintln!("cannot place the panel: {error}");
            return middle;
        }
    };
    // The click and the area are in pixels of the screen, windows are in units of GPUI.
    let units = cx
        .primary_display()
        .map_or(width, |it| f32::from(it.bounds().size.width));
    let scale = if units > 0.0 { width / units } else { 1.0 };
    let panel = (
        f32::from(size.width) * scale,
        f32::from(size.height) * scale,
    );
    let (x, y) = beside((click.x, click.y), panel, area, GAP * scale);
    Bounds::new(point(px(x / scale), px(y / scale)), size)
}

/// Under, over or next to the click, whichever side the bar is on: the free area ends at the bar.
fn beside(click: (f32, f32), panel: (f32, f32), area: Area, gap: f32) -> (f32, f32) {
    let fit = |wanted: f32, length: f32, from: f32, to: f32| {
        wanted.min(to - gap - length).max(from + gap)
    };
    (
        fit(click.0 - panel.0 / 2.0, panel.0, area.left, area.right),
        fit(click.1, panel.1, area.top, area.bottom),
    )
}

/// On Wayland the panel is a layer in the corner where the icons are, if the compositor has
/// layers. Otherwise it is a window that the compositor places.
pub fn as_panel(mut options: WindowOptions, anchor: Option<Anchor>, cx: &App) -> WindowOptions {
    if cx.compositor_name() != WAYLAND {
        x11::remember_keyboard();
        return options;
    }
    if !wayland::has_layers() {
        options.kind = WindowKind::Normal;
        return options;
    }
    let half = cx
        .displays()
        .first()
        .map_or(f32::MAX, |it| f32::from(it.bounds().size.height) / 2.0);
    let edge = if anchor.is_some_and(|click| click.y > half) {
        Edge::BOTTOM
    } else {
        Edge::TOP
    };
    let gap = px(GAP);
    options.kind = WindowKind::LayerShell(LayerShellOptions {
        namespace: "labtether-agent".to_owned(),
        layer: Layer::Overlay,
        anchor: edge | Edge::RIGHT,
        margin: Some((gap, gap, gap, gap)),
        // sway takes the keyboard away at once from a layer that only may have it.
        keyboard_interactivity: KeyboardInteractivity::Exclusive,
        ..LayerShellOptions::default()
    });
    options
}

/// Gives the open panel the keyboard until somebody clicks beside it.
pub fn hold<T: 'static>(window: &Window, cx: &mut Context<T>) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    match handle.as_raw() {
        RawWindowHandle::Xcb(handle) => hold_on_x11(handle.window.get()),
        RawWindowHandle::Wayland(_) if wayland::has_layers() => backdrop::put(window, cx),
        _ => {}
    }
}

fn hold_on_x11(panel: u32) {
    let thread = std::thread::Builder::new().name("panel-keyboard".to_owned());
    let started = thread.spawn(move || {
        if let Err(error) = x11::hold(panel) {
            eprintln!("the panel has no keyboard: {error}");
        }
    });
    if let Err(error) = started {
        eprintln!("the panel has no keyboard: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANEL: (f32, f32) = (300.0, 400.0);

    /// Risk: the panel covers the bar with the icon, or hangs over the edge of the screen.
    #[test]
    fn the_panel_stays_beside_the_bar_and_on_the_screen() {
        let under_a_bar = Area {
            left: 0.0,
            top: 28.0,
            right: 1280.0,
            bottom: 800.0,
        };
        let over_a_bar = Area {
            top: 0.0,
            bottom: 760.0,
            ..under_a_bar
        };
        assert_eq!(
            beside((1240.0, 12.0), PANEL, under_a_bar, 8.0),
            (972.0, 36.0)
        );
        assert_eq!(
            beside((1240.0, 780.0), PANEL, over_a_bar, 8.0),
            (972.0, 352.0)
        );
        assert_eq!(beside((10.0, 780.0), PANEL, over_a_bar, 8.0), (8.0, 352.0));
    }
}
