//! Keys and clicks. Windows itself drops them where a program of this person may not act: on the
//! secure desktop, and in windows of a program that runs as administrator.

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VkKeyScanW,
};

/// One step of the wheel.
const NOTCH: i32 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// Presses or releases a key by its number, for example `VK_RETURN`. The arrows and some others
/// are `extended`, which tells them from the number block.
pub fn key(number: u16, extended: bool, down: bool) {
    let extended = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
    keyboard(number, 0, extended | up_flag(down));
}

/// Types a character that needs no key on this keyboard.
pub fn character(letter: char, down: bool) {
    let mut units = [0; 2];
    for unit in letter.encode_utf16(&mut units) {
        keyboard(0, *unit, KEYEVENTF_UNICODE | up_flag(down));
    }
}

/// The key that gives this character on the keyboard of the device, for shortcuts.
pub fn key_for(letter: char) -> Option<u16> {
    let unit = u16::try_from(u32::from(letter)).ok()?;
    // SAFETY: the call takes a number and returns one.
    let found = unsafe { VkKeyScanW(unit) };
    // The upper half says which other keys the character needs.
    (found != -1).then_some(found as u16 & 0xff)
}

/// Moves the pointer. `x` and `y` go from 0 to 65535 over all monitors together.
pub fn move_to(x: i32, y: i32) {
    let where_to = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    mouse(x, y, 0, where_to);
}

/// Turns the monitors on when Windows turned them off. The pointer stays where it is.
pub fn wake() {
    mouse(0, 0, 0, MOUSEEVENTF_MOVE);
}

pub fn button(button: Button, down: bool) {
    let flag = match (button, down) {
        (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (Button::Left, false) => MOUSEEVENTF_LEFTUP,
        (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
    };
    mouse(0, 0, 0, flag);
}

/// Turns the wheel by whole steps up and to the right, or back.
pub fn wheel(up: i32, across: i32) {
    if up != 0 {
        mouse(0, 0, up * NOTCH, MOUSEEVENTF_WHEEL);
    }
    if across != 0 {
        mouse(0, 0, across * NOTCH, MOUSEEVENTF_HWHEEL);
    }
}

const fn up_flag(down: bool) -> u32 {
    if down { 0 } else { KEYEVENTF_KEYUP }
}

fn keyboard(number: u16, unit: u16, flags: u32) {
    send(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: number,
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    });
}

fn mouse(dx: i32, dy: i32, wheel: i32, flags: MOUSE_EVENT_FLAGS) {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: wheel as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    });
}

fn send(input: INPUT) {
    // SAFETY: one complete `INPUT` of the size that is passed, which lives across the call.
    unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
}
