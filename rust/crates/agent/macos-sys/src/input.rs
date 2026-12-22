//! Keys and clicks. macOS drops them without the permission from [`crate::session`], and while a
//! program takes a password.

use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventType, CGMouseButton, CGScrollEventUnit,
};

/// Any key: the character that comes with it counts.
const ANY_KEY: u16 = 0;
/// Where the numbers of the keys with characters end.
const LAST_CHARACTER_KEY: u16 = 50;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    pub shift: bool,
    pub control: bool,
    pub option: bool,
    pub command: bool,
}

impl Held {
    fn flags(self) -> CGEventFlags {
        let mut flags = CGEventFlags::empty();
        flags.set(CGEventFlags::MaskShift, self.shift);
        flags.set(CGEventFlags::MaskControl, self.control);
        flags.set(CGEventFlags::MaskAlternate, self.option);
        flags.set(CGEventFlags::MaskCommand, self.command);
        flags
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// Presses or releases a key by its number. `held` are the other keys that are down with it.
pub fn key(number: u16, down: bool, held: Held) {
    let event = CGEvent::new_keyboard_event(source().as_deref(), number, down);
    CGEvent::set_flags(event.as_deref(), held.flags());
    CGEvent::post(CGEventTapLocation::HIDEventTap, event.as_deref());
}

/// Types a character that needs no key on this keyboard.
pub fn character(letter: char, down: bool) {
    let event = CGEvent::new_keyboard_event(source().as_deref(), ANY_KEY, down);
    let mut units = [0; 2];
    let units = letter.encode_utf16(&mut units);
    // SAFETY: the address and the count belong to the same slice, which lives across the call.
    unsafe {
        CGEvent::keyboard_set_unicode_string(event.as_deref(), units.len() as _, units.as_ptr());
    }
    CGEvent::set_flags(event.as_deref(), CGEventFlags::empty());
    CGEvent::post(CGEventTapLocation::HIDEventTap, event.as_deref());
}

/// The key that gives this character on the keyboard of the device, for shortcuts. Nothing is
/// pressed for it.
pub fn key_for(letter: char) -> Option<u16> {
    let wanted = u16::try_from(u32::from(letter)).ok()?;
    let source = source();
    (0..=LAST_CHARACTER_KEY).find(|number| {
        let event = CGEvent::new_keyboard_event(source.as_deref(), *number, true);
        CGEvent::set_flags(event.as_deref(), CGEventFlags::empty());
        let (mut units, mut count) = ([0_u16; 4], 0);
        // SAFETY: macOS writes at most the given number of units to `units`, and how many there
        // are to `count`. Both live across the call.
        unsafe {
            CGEvent::keyboard_get_unicode_string(
                event.as_deref(),
                units.len() as _,
                &mut count,
                units.as_mut_ptr(),
            );
        }
        count == 1 && units[0] == wanted
    })
}

/// Moves the pointer to a place on the desktop, with `held` pressed.
pub fn move_to(x: f64, y: f64, held: Option<Button>) {
    let kind = match held {
        None => CGEventType::MouseMoved,
        Some(Button::Left) => CGEventType::LeftMouseDragged,
        Some(Button::Right) => CGEventType::RightMouseDragged,
        Some(Button::Middle) => CGEventType::OtherMouseDragged,
    };
    mouse(kind, x, y, held.unwrap_or(Button::Left), 0);
}

/// `clicks` is 2 for the second one of a double click.
pub fn button(button: Button, down: bool, x: f64, y: f64, clicks: i64) {
    let kind = match (button, down) {
        (Button::Left, true) => CGEventType::LeftMouseDown,
        (Button::Left, false) => CGEventType::LeftMouseUp,
        (Button::Right, true) => CGEventType::RightMouseDown,
        (Button::Right, false) => CGEventType::RightMouseUp,
        (Button::Middle, true) => CGEventType::OtherMouseDown,
        (Button::Middle, false) => CGEventType::OtherMouseUp,
    };
    mouse(kind, x, y, button, clicks);
}

fn mouse(kind: CGEventType, x: f64, y: f64, button: Button, clicks: i64) {
    let button = match button {
        Button::Left => CGMouseButton::Left,
        Button::Middle => CGMouseButton::Center,
        Button::Right => CGMouseButton::Right,
    };
    let event = CGEvent::new_mouse_event(source().as_deref(), kind, CGPoint { x, y }, button);
    if clicks > 0 {
        let field = CGEventField::MouseEventClickState;
        CGEvent::set_integer_value_field(event.as_deref(), field, clicks);
    }
    CGEvent::post(CGEventTapLocation::HIDEventTap, event.as_deref());
}

/// Scrolls by lines, up and to the left when they are positive.
pub fn wheel(up: i32, left: i32) {
    let unit = CGScrollEventUnit::Line;
    let event = CGEvent::new_scroll_wheel_event2(source().as_deref(), unit, 2, up, left, 0);
    CGEvent::post(CGEventTapLocation::HIDEventTap, event.as_deref());
}

fn source() -> Option<objc2_core_foundation::CFRetained<CGEventSource>> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState)
}
