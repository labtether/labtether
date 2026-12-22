//! The mouse, in the words of VNC: one bit for each button, and the wheel as buttons, too.

use gpui::{MouseButton, Point, ScrollDelta, px};

const LEFT: u8 = 1;
const MIDDLE: u8 = 2;
const RIGHT: u8 = 4;
const WHEEL_UP: u8 = 8;
const WHEEL_DOWN: u8 = 16;
const WHEEL_LEFT: u8 = 32;
const WHEEL_RIGHT: u8 = 64;

/// A mouse wheel sends three lines for each notch, and a touchpad sends pixels.
const LINES_PER_NOTCH: f32 = 3.0;
const PIXELS_PER_LINE: f32 = 16.0;
/// A swing of the touchpad must not keep the device scrolling.
const MOST_NOTCHES: f32 = 10.0;

const fn bit(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => LEFT,
        MouseButton::Middle => MIDDLE,
        MouseButton::Right => RIGHT,
        MouseButton::Navigate(_) => 0,
    }
}

/// Which buttons the device thinks are down.
#[derive(Debug, Default)]
pub(super) struct Pointer {
    pub buttons: u8,
    /// Lines that are less than a notch.
    rest: Point<f32>,
}

impl Pointer {
    pub fn press(&mut self, button: MouseButton) {
        self.buttons |= bit(button);
    }

    pub fn release(&mut self, button: MouseButton) {
        self.buttons &= !bit(button);
    }

    /// Whether `button` went down on the picture.
    pub fn holds(&self, button: MouseButton) -> bool {
        self.buttons & bit(button) != 0
    }

    /// The buttons to press and release for this turn of the wheel, one for each notch.
    pub fn turn(&mut self, delta: ScrollDelta) -> Vec<u8> {
        let lines = match delta {
            ScrollDelta::Lines(lines) => lines,
            ScrollDelta::Pixels(pixels) => pixels.map(|way| way / px(PIXELS_PER_LINE)),
        };
        let notches = |rest: &mut f32, lines: f32, back: u8, forth: u8| {
            *rest += lines / LINES_PER_NOTCH;
            let whole = rest.trunc().clamp(-MOST_NOTCHES, MOST_NOTCHES);
            *rest = rest.fract();
            let button = if whole > 0.0 { back } else { forth };
            vec![button; whole.abs() as usize]
        };
        let mut turns = notches(&mut self.rest.y, lines.y, WHEEL_UP, WHEEL_DOWN);
        turns.extend(notches(&mut self.rest.x, lines.x, WHEEL_LEFT, WHEEL_RIGHT));
        turns
    }

    /// `None` when nothing was down.
    pub fn release_all(&mut self) -> Option<u8> {
        let was_down = self.buttons != 0;
        *self = Self::default();
        was_down.then_some(self.buttons)
    }
}

#[cfg(test)]
mod tests {
    use gpui::point;

    use super::*;

    /// Risk: a touchpad does not scroll the device at all, or a wheel scrolls it the wrong way.
    #[test]
    fn small_steps_of_a_touchpad_add_up_to_a_notch() {
        let mut pointer = Pointer::default();
        let step = ScrollDelta::Pixels(point(px(0.0), px(-16.0)));
        let turns: Vec<u8> = (0..6).flat_map(|_| pointer.turn(step)).collect();
        assert_eq!(turns, [WHEEL_DOWN; 2]);
        let notch = ScrollDelta::Lines(point(0.0, 3.0));
        assert_eq!(Pointer::default().turn(notch), [WHEEL_UP]);
    }
}
