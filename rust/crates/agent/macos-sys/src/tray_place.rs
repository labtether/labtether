//! Where things are on the displays of a Mac, in points from the top left corner of the first
//! display, with `y` downwards.

use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_foundation::{NSPoint, NSRect};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Place {
    pub fn holds(&self, x: f64, y: f64) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }

    pub(crate) fn middle(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    pub whole: Place,
    /// Without the menu bar and the Dock.
    pub free: Place,
}

/// The first one has the menu bar of the whole desktop.
pub fn screens() -> Vec<Screen> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let screens = NSScreen::screens(mtm);
    let screens = screens.iter().map(|screen| Screen {
        whole: from_top(screen.frame(), mtm),
        free: from_top(screen.visibleFrame(), mtm),
    });
    screens.collect()
}

/// macOS counts `y` upwards from the bottom of the first display.
pub(crate) fn from_top(rect: NSRect, mtm: MainThreadMarker) -> Place {
    let height = NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |first| first.frame().size.height);
    let NSPoint { x, y } = rect.origin;
    Place {
        x,
        y: height - y - rect.size.height,
        width: rect.size.width,
        height: rect.size.height,
    }
}

/// Each display has its own menu bar with this icon, but macOS may tell the place of only one.
/// The one under the pointer counts.
pub(crate) fn on_screen_of(icon: Place, pointer: (f64, f64), screens: &[Screen]) -> Place {
    let (x, y) = icon.middle();
    let clicked = screens
        .iter()
        .find(|screen| screen.whole.holds(pointer.0, pointer.1));
    match clicked {
        Some(screen) if !screen.whole.holds(x, y) => Place {
            x: pointer.0 - icon.width / 2.0,
            y: screen.whole.y,
            ..icon
        },
        _ => icon,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(x: f64, y: f64, width: f64, height: f64) -> Place {
        Place {
            x,
            y,
            width,
            height,
        }
    }

    /// Risk: with two displays the panel opens on the display where nobody clicked.
    #[test]
    fn the_icon_is_on_the_display_of_the_click() {
        let screen = |whole| Screen { whole, free: whole };
        let screens = [
            screen(place(0.0, 0.0, 1440.0, 900.0)),
            screen(place(1440.0, -180.0, 1920.0, 1080.0)),
        ];
        let icon = place(1000.0, 0.0, 30.0, 24.0);
        let same = on_screen_of(icon, (1010.0, 10.0), &screens);
        assert_eq!(same, icon);
        let other = on_screen_of(icon, (2900.0, -170.0), &screens);
        assert_eq!(other, place(2885.0, -180.0, 30.0, 24.0));
    }
}
