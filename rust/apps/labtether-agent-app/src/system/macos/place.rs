//! Where the panel opens: under the icon, and whole on the screen.

use gpui::{Bounds, Pixels, Size, point, px};
use labtether_agent_macos_sys::tray::{Place, Screen};

use crate::system::Anchor;

/// Between the menu bar and the panel, and between the panel and the edge of the screen.
const GAP: f32 = 6.0;

/// Without an icon the panel opens in the corner where the icons are. `None` without a screen.
pub fn under(
    anchor: Option<Anchor>,
    size: Size<Pixels>,
    screens: &[Screen],
) -> Option<Bounds<Pixels>> {
    let holding = |anchor: Anchor| {
        let middle = (
            anchor.x + anchor.width / 2.0,
            anchor.y + anchor.height / 2.0,
        );
        screens
            .iter()
            .find(|screen| screen.whole.holds(middle.0.into(), middle.1.into()))
    };
    let free = anchor.and_then(holding).or(screens.first())?.free;
    let Place {
        x,
        y,
        width,
        height,
    } = free;
    let (left, top) = (x as f32, y as f32);
    let (right, bottom) = ((x + width) as f32, (y + height) as f32);
    let (wide, high) = (size.width.as_f32(), size.height.as_f32());
    let wanted = match anchor {
        Some(anchor) => (
            anchor.x + (anchor.width - wide) / 2.0,
            anchor.y + anchor.height + GAP,
        ),
        None => (right, top + GAP),
    };
    // The left and the upper edge win on a screen that is too small.
    let x = wanted.0.min(right - GAP - wide).max(left + GAP);
    let y = wanted.1.max(top + GAP).min(bottom - GAP - high).max(top);
    Some(Bounds::new(point(px(x), px(y)), size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    fn screen(x: f64, y: f64, width: f64, height: f64) -> Screen {
        let whole = Place {
            x,
            y,
            width,
            height,
        };
        let free = Place {
            y: y + 24.0,
            height: height - 24.0,
            ..whole
        };
        Screen { whole, free }
    }

    fn icon(x: f32, y: f32) -> Option<Anchor> {
        Some(Anchor {
            x,
            y,
            width: 30.0,
            height: 24.0,
        })
    }

    /// Risk: a part of the panel is outside the screen, or it opens on another display than the
    /// icon. Displays can lie to the left of the first one and above it.
    #[test]
    fn the_panel_is_whole_on_the_screen_of_its_icon() {
        let screens = [
            screen(0.0, 0.0, 1440.0, 900.0),
            screen(-1920.0, -300.0, 1920.0, 1080.0),
        ];
        let at = |anchor| {
            let origin = under(anchor, size(px(300.0), px(400.0)), &screens)
                .unwrap()
                .origin;
            (origin.x.as_f32(), origin.y.as_f32())
        };
        assert_eq!(at(icon(1000.0, 0.0)), (865.0, 30.0));
        assert_eq!(at(icon(1400.0, 0.0)), (1134.0, 30.0));
        assert_eq!(at(icon(-60.0, -300.0)), (-306.0, -270.0));
        assert_eq!(at(None), (1134.0, 30.0));
    }
}
