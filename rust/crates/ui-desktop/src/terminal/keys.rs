//! Keys and mouse buttons as the bytes that programs in a terminal expect (xterm).

use alacritty_terminal::term::TermMode;
use gpui::{Keystroke, Modifiers};

use super::screen::Spot;

const ESC: char = '\x1b';

/// The bytes for a key, or `None` when it is text that the system's text input delivers, or a
/// key that means nothing to a shell. `on_mac` is about the computer of the person.
pub(super) fn encode(key: &Keystroke, mode: TermMode, on_mac: bool) -> Option<Vec<u8>> {
    let held = key.modifiers;
    if held.platform || held.function && key.key.chars().count() == 1 {
        return None;
    }
    let text = named_key(&key.key, held, mode).or_else(|| character(key, on_mac))?;
    Some(text.into_bytes())
}

/// Whether this key pastes outside of a Mac.
pub(super) fn is_paste(key: &Keystroke) -> bool {
    let Modifiers { control, shift, .. } = key.modifiers;
    match key.key.as_str() {
        "v" => control && shift,
        "insert" => shift && !control,
        _ => false,
    }
}

/// How xterm counts the modifiers of a key: 1 is none.
const fn modifier_number(held: Modifiers) -> u8 {
    1 + held.shift as u8 + 2 * held.alt as u8 + 4 * held.control as u8
}

fn named_key(name: &str, held: Modifiers, mode: TermMode) -> Option<String> {
    let number = modifier_number(held);
    let after_escape = |text: &str| {
        if held.alt {
            format!("{ESC}{text}")
        } else {
            text.to_owned()
        }
    };
    let arrow = |letter: char| {
        if number > 1 {
            format!("{ESC}[1;{number}{letter}")
        } else if mode.contains(TermMode::APP_CURSOR) {
            format!("{ESC}O{letter}")
        } else {
            format!("{ESC}[{letter}")
        }
    };
    let first_four = |letter: char| {
        if number > 1 {
            format!("{ESC}[1;{number}{letter}")
        } else {
            format!("{ESC}O{letter}")
        }
    };
    let tilde = |code: u8| {
        if number > 1 {
            format!("{ESC}[{code};{number}~")
        } else {
            format!("{ESC}[{code}~")
        }
    };
    Some(match name {
        "enter" if mode.contains(TermMode::LINE_FEED_NEW_LINE) => after_escape("\r\n"),
        "enter" => after_escape("\r"),
        "tab" if held.shift => format!("{ESC}[Z"),
        "tab" => after_escape("\t"),
        "escape" => after_escape("\x1b"),
        "backspace" if held.control => after_escape("\x08"),
        "backspace" => after_escape("\x7f"),
        "space" if held.control => after_escape("\0"),
        "up" => arrow('A'),
        "down" => arrow('B'),
        "right" => arrow('C'),
        "left" => arrow('D'),
        "home" => arrow('H'),
        "end" => arrow('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" => first_four('P'),
        "f2" => first_four('Q'),
        "f3" => first_four('R'),
        "f4" => first_four('S'),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        _ => return None,
    })
}

/// Ctrl and Alt with a character.
fn character(key: &Keystroke, on_mac: bool) -> Option<String> {
    let held = key.modifiers;
    let mut name = key.key.chars();
    let character = match (name.next(), name.next()) {
        (Some(character), None) => character,
        _ if key.key == "space" => ' ',
        _ => return None,
    };
    // AltGr on Windows arrives as both, and writes a character.
    if held.control && held.alt && key.key_char.is_some() {
        return None;
    }
    if held.control {
        let control = control_character(character)?;
        return Some(if held.alt {
            format!("{ESC}{control}")
        } else {
            control.to_string()
        });
    }
    // On macOS, Option writes characters such as "#" and "@" on many keyboards.
    if held.alt && !on_mac {
        let character = if held.shift {
            character.to_uppercase().next().unwrap_or(character)
        } else {
            character
        };
        return Some(format!("{ESC}{character}"));
    }
    None
}

fn control_character(character: char) -> Option<char> {
    let byte = match character.to_ascii_lowercase() {
        letter @ 'a'..='z' => letter as u8 & 0x1f,
        ' ' | '@' | '2' | '`' => 0x00,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' | '~' => 0x1e,
        '_' | '7' | '/' | '-' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    };
    Some(char::from(byte))
}

/// Text from the clipboard as a program expects it. A program that asked for it learns where
/// the text begins and ends, so that a shell does not run a pasted line on its own.
pub(super) fn pasted(text: &str, mode: TermMode) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        // The text must not be able to say that it ends here.
        let text = text.replace([ESC, '\x03'], "");
        format!("{ESC}[200~{text}{ESC}[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

/// What the mouse did, for a program that asked to hear of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mouse {
    /// 0 is left, 1 middle, 2 right, 64 wheel up and 65 wheel down.
    Down(u8),
    Up(u8),
    /// Moved with this button held, or with none.
    Moved(Option<u8>),
}

/// `None` when the program did not ask for this.
pub(super) fn mouse(what: Mouse, spot: Spot, held: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let wanted = match what {
        Mouse::Down(_) | Mouse::Up(_) => mode.intersects(TermMode::MOUSE_MODE),
        Mouse::Moved(Some(_)) => mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION),
        Mouse::Moved(None) => mode.contains(TermMode::MOUSE_MOTION),
    };
    if !wanted {
        return None;
    }
    let button = match what {
        Mouse::Down(button) | Mouse::Up(button) => button,
        Mouse::Moved(button) => 32 + button.unwrap_or(3),
    };
    let code = button + 4 * held.shift as u8 + 8 * held.alt as u8 + 16 * held.control as u8;
    let (column, row) = (spot.column + 1, spot.row + 1);
    let is_up = matches!(what, Mouse::Up(_));
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if is_up { 'm' } else { 'M' };
        return Some(format!("{ESC}[<{code};{column};{row}{end}").into_bytes());
    }
    // The old form has one byte for each number and does not say which button came up.
    let code = if is_up { 3 + (code & !3) } else { code };
    let place = |at: u16| u8::try_from(at + 32).ok();
    Some(vec![
        ESC as u8,
        b'[',
        b'M',
        32 + code,
        place(column)?,
        place(row)?,
    ])
}
