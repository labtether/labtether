//! Key presses in the numbers that a screen server knows, which are the ones of X11.

const SHIFT: u32 = 0xffe1;
const CONTROL: u32 = 0xffe3;
const ALT: u32 = 0xffe9;
const SUPER: u32 = 0xffeb;
const DELETE: u32 = 0xffff;
const FIRST_FUNCTION_KEY: u32 = 0xffbe;
/// Characters outside of Latin-1 have their Unicode number and this.
const UNICODE: u32 = 0x0100_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyPress {
    pub keysym: u32,
    pub down: bool,
}

impl KeyPress {
    /// The character of this key. `None` for Enter, Ctrl, the arrows and so on.
    pub fn letter(self) -> Option<char> {
        const UNICODE: std::ops::RangeInclusive<u32> = 0x0100_0100..=0x0110_ffff;
        match self.keysym {
            number @ (0x20..=0x7e | 0xa0..=0xff) => char::from_u32(number),
            number if UNICODE.contains(&number) => char::from_u32(number - 0x0100_0000),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    /// The Windows key.
    pub platform: bool,
}

impl Modifiers {
    const fn keys(self) -> [(bool, u32); 4] {
        [
            (self.control, CONTROL),
            (self.alt, ALT),
            (self.shift, SHIFT),
            (self.platform, SUPER),
        ]
    }
}

/// Knows which keys the device thinks are down, so that none of them stays down.
#[derive(Debug, Default)]
pub struct Keyboard {
    held: Modifiers,
    down: Vec<(String, u32)>,
}

impl Keyboard {
    /// Presses and releases Ctrl, Alt, Shift and the Windows key until they are as in `now`.
    pub fn hold(&mut self, now: Modifiers) -> Vec<KeyPress> {
        let changes = self.held.keys().into_iter().zip(now.keys());
        self.held = now;
        changes
            .filter(|((before, _), (after, _))| before != after)
            .map(|(_, (down, keysym))| KeyPress { keysym, down })
            .collect()
    }

    /// `key` is the name of the key and `typed` the text it gives, if any.
    pub fn press(&mut self, key: &str, typed: Option<&str>) -> Vec<KeyPress> {
        let typed = typed.and_then(only_character);
        if let Some(letter) = typed
            && self.is_composed(key, letter)
        {
            return self.type_without_modifiers(letter);
        }
        let shortcut = self.held.control || self.held.alt || self.held.platform;
        let keysym = match typed {
            Some(letter) if !shortcut => Some(character(letter)),
            _ => match only_character(key) {
                Some(letter) if self.held.shift => {
                    Some(character(letter.to_uppercase().next().unwrap_or(letter)))
                }
                _ => keysym(key),
            },
        };
        let Some(keysym) = keysym else {
            return Vec::new();
        };
        // It repeats, or was typed twice so fast that nobody told of the release in between.
        let before = self.down.iter().position(|(name, _)| name == key);
        let before = before.map(|index| self.down.swap_remove(index).1);
        self.down.push((key.to_owned(), keysym));
        let release = before.map(|keysym| KeyPress {
            keysym,
            down: false,
        });
        release
            .into_iter()
            .chain([KeyPress { keysym, down: true }])
            .collect()
    }

    pub fn release(&mut self, key: &str) -> Vec<KeyPress> {
        match self.down.iter().position(|(name, _)| name == key) {
            Some(index) => {
                let (_, keysym) = self.down.swap_remove(index);
                vec![KeyPress {
                    keysym,
                    down: false,
                }]
            }
            // "!" becomes "1" when Shift goes up first. Nothing may stay down.
            None => self.release_keys(),
        }
    }

    /// For when the keyboard goes somewhere else.
    pub fn release_all(&mut self) -> Vec<KeyPress> {
        let mut presses = self.release_keys();
        presses.extend(self.hold(Modifiers::default()));
        presses
    }

    /// Ctrl+Alt+Del, which no app gets from its own keyboard.
    pub fn ctrl_alt_del(&mut self) -> Vec<KeyPress> {
        let before = self.held;
        let with_both = Modifiers {
            control: true,
            alt: true,
            ..Modifiers::default()
        };
        let mut presses = self.hold(with_both);
        presses.extend([true, false].map(|down| KeyPress {
            keysym: DELETE,
            down,
        }));
        presses.extend(self.hold(before));
        presses
    }

    fn release_keys(&mut self) -> Vec<KeyPress> {
        let released = self.down.drain(..).map(|(_, keysym)| KeyPress {
            keysym,
            down: false,
        });
        released.collect()
    }

    /// AltGr on Windows arrives as Ctrl and Alt, and Option on a Mac as Alt. "@" is then a
    /// character and no shortcut. On a Mac Option gives a character with nearly every key, so
    /// there only the ones that a keyboard may have nowhere else count.
    fn is_composed(&self, key: &str, letter: char) -> bool {
        let of_the_key = only_character(key)
            .is_some_and(|key| key.to_lowercase().eq(letter.to_lowercase()))
            || (key == "space" && letter == ' ');
        self.held.alt && !of_the_key && (letter.is_ascii() || self.held.control)
    }

    fn type_without_modifiers(&mut self, letter: char) -> Vec<KeyPress> {
        let before = self.held;
        let mut presses = self.hold(Modifiers::default());
        presses.extend([true, false].map(|down| KeyPress {
            keysym: character(letter),
            down,
        }));
        presses.extend(self.hold(before));
        presses
    }
}

fn only_character(text: &str) -> Option<char> {
    let mut letters = text.chars();
    let first = letters.next().filter(|letter| !letter.is_control())?;
    letters.next().is_none().then_some(first)
}

fn character(letter: char) -> u32 {
    match u32::from(letter) {
        number @ (0x20..=0x7e | 0xa0..=0xff) => number,
        number => UNICODE + number,
    }
}

/// The number of a key by its name, such as "enter", "f5" or "a".
pub fn keysym(key: &str) -> Option<u32> {
    if let Some(letter) = only_character(key) {
        return Some(character(letter));
    }
    if let Some(number) = key
        .strip_prefix('f')
        .and_then(|rest| rest.parse::<u32>().ok())
        && (1..=24).contains(&number)
    {
        return Some(FIRST_FUNCTION_KEY + number - 1);
    }
    Some(match key {
        "space" => 0x20,
        "backspace" => 0xff08,
        "tab" => 0xff09,
        "enter" => 0xff0d,
        "pause" => 0xff13,
        "scroll_lock" => 0xff14,
        "escape" => 0xff1b,
        "home" => 0xff50,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "end" => 0xff57,
        "print" | "printscreen" => 0xff61,
        "insert" => 0xff63,
        "menu" => 0xff67,
        "delete" => DELETE,
        _ => return None,
    })
}
