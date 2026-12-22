//! Finds the key that gives a character on the keyboard of the device, which may have another
//! layout than the one of the viewer.

use xkeysym::Keysym;

/// A key with nothing on it.
const NOTHING: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub keycode: u8,
    pub shift: bool,
    /// AltGr, which X11 calls the third level.
    pub level3: bool,
    /// Caps Lock changes what this key gives.
    pub is_letter: bool,
}

/// The modifiers that are down now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub shift: bool,
    pub caps_lock: bool,
    /// Ctrl, Alt or the Windows key: the person means a shortcut.
    pub shortcut: bool,
    pub level3: bool,
}

impl Place {
    /// Whether Shift and AltGr have to be down for `keysym`.
    pub fn needs(self, keysym: u32, held: Held) -> (bool, bool) {
        // Shift belongs to Tab, the arrows and so on: it goes back, or selects.
        if character(keysym).is_none() {
            return (self.shift || held.shift, self.level3 || held.level3);
        }
        if held.shortcut && !self.level3 {
            return (held.shift, held.level3);
        }
        let shift = self.shift != (self.is_letter && held.caps_lock);
        (shift, self.level3)
    }
}

/// What each key gives, as the X server tells it.
pub struct Layout {
    first: u8,
    /// Characters for each key.
    columns: usize,
    keysyms: Vec<u32>,
    /// The layout that the person at the device has chosen, from 0.
    group: usize,
}

impl Layout {
    pub fn new(first: u8, columns: u8, keysyms: Vec<u32>, group: u8) -> Self {
        Self {
            first,
            columns: usize::from(columns).max(1),
            keysyms,
            group: group.into(),
        }
    }

    /// The key that gives `keysym` with the fewest other keys.
    pub fn find(&self, keysym: u32) -> Option<Place> {
        let wanted = character(keysym);
        let gives = |found: u32| found != NOTHING && (found == keysym || is_same(found, wanted));
        (0..4_usize).find_map(|level| {
            let keys = self.keysyms.chunks_exact(self.columns).enumerate();
            let mut keys = keys.filter(|(_, key)| self.at(key, level).is_some_and(gives));
            let (index, key) = keys.next()?;
            let pair = [level & !1, level | 1].map(|level| self.at(key, level).and_then(character));
            Some(Place {
                keycode: u8::try_from(usize::from(self.first) + index).ok()?,
                shift: level & 1 == 1,
                level3: level & 2 == 2,
                is_letter: matches!(pair, [Some(small), Some(large)]
                    if small != large && small.to_uppercase().eq([large])),
            })
        })
    }

    /// Keys that give nothing at all, the last ones first: they are the rarest on keyboards.
    pub fn spare(&self) -> impl Iterator<Item = u8> {
        let keys = self.keysyms.chunks_exact(self.columns).enumerate();
        let spare = keys.filter(|(_, key)| key.iter().all(|keysym| *keysym == NOTHING));
        spare
            .rev()
            .filter_map(|(index, _)| u8::try_from(usize::from(self.first) + index).ok())
    }

    /// X11 keeps the first two characters of the first two layouts, and then their other two.
    fn at(&self, key: &[u32], level: usize) -> Option<u32> {
        let get = |column: usize| key.get(column).copied().unwrap_or(NOTHING);
        let column = |group: usize| [0, 1, 4, 5][level] + 2 * group;
        // A key with characters for one layout only gives those in all layouts.
        let has_group = |group: usize| (0..2).any(|side| get(2 * group + side) != NOTHING);
        let group = match self.group {
            0 => 0,
            1 if has_group(1) => 1,
            1 => 0,
            // X11 has no columns for more. Characters then come from spare keys.
            _ => return (key[0] != NOTHING && character(key[0]).is_none()).then_some(key[0]),
        };
        // A key with one letter gives the large one with Shift.
        if level == 1 && get(column(group)) == NOTHING {
            let small = get(column(group) - 1);
            let large = character(small)?.to_uppercase().next()?;
            return Some(Keysym::from_char(large).raw()).filter(|large| *large != small);
        }
        Some(get(column(group)))
    }
}

fn character(keysym: u32) -> Option<char> {
    Keysym::new(keysym)
        .key_char()
        .filter(|letter| !letter.is_control())
}

/// Many characters have two numbers: an old one and the one of Unicode.
fn is_same(found: u32, wanted: Option<char>) -> bool {
    // The keys of the number block give the same characters and mean something else.
    const NUMBER_BLOCK: std::ops::RangeInclusive<u32> = 0xff80..=0xffbd;
    wanted.is_some() && !NUMBER_BLOCK.contains(&found) && character(found) == wanted
}

#[cfg(test)]
mod tests {
    use super::*;

    const CYRILLIC_EF: u32 = 0x6c6;
    const CYRILLIC_EF_LARGE: u32 = 0x6e6;
    const RETURN: u32 = 0xff0d;
    const UNICODE: u32 = 0x0100_0000;

    /// Keys 10 to 14 of a German keyboard with a second, Russian layout.
    fn layout(group: u8) -> Layout {
        let q = [0x71, 0x51, 0, 0, 0x40, 0];
        let a = [0x61, 0x41, CYRILLIC_EF, CYRILLIC_EF_LARGE, 0, 0];
        let seven = [0x37, 0x2f, 0x37, 0x3f, 0x7b, 0];
        let enter = [RETURN, 0, 0, 0, 0, 0];
        let keysyms = [q, a, seven, enter, [0; 6]].concat();
        Layout::new(10, 6, keysyms, group)
    }

    fn place(group: u8, letter: char) -> Option<(u8, bool, bool)> {
        let keysym = match u32::from(letter) {
            number @ ..=0xff => number,
            number => UNICODE + number,
        };
        let place = layout(group).find(keysym)?;
        Some((place.keycode, place.shift, place.level3))
    }

    /// Risk: a person types on their layout and the device gets other characters, because its
    /// own layout has them on other keys.
    #[test]
    fn a_character_comes_from_the_key_that_gives_it_on_the_device() {
        assert_eq!(place(0, 'a'), Some((11, false, false)));
        assert_eq!(place(0, 'A'), Some((11, true, false)));
        assert_eq!(place(0, '/'), Some((12, true, false)));
        assert_eq!(place(0, '@'), Some((10, false, true)));
        assert_eq!(place(0, '{'), Some((12, false, true)));
        // Only on the Russian layout, which is not chosen.
        assert_eq!(place(0, 'ф'), None);
        assert_eq!(place(1, 'ф'), Some((11, false, false)));
        assert_eq!(place(1, 'Ф'), Some((11, true, false)));
        assert_eq!(place(1, '?'), Some((12, true, false)));
        assert_eq!(place(1, 'a'), None);
        // The same key in both.
        let enter = layout(1).find(RETURN).expect("Enter");
        assert_eq!((enter.keycode, enter.shift), (13, false));
        assert_eq!(layout(0).spare().collect::<Vec<_>>(), [14]);
    }

    /// Risk: with Caps Lock on, a password arrives with the wrong letters.
    #[test]
    fn caps_lock_counts_for_letters_only() {
        let is_letter = |letter| layout(0).find(u32::from(letter)).map(|key| key.is_letter);
        assert_eq!(is_letter('a'), Some(true));
        assert_eq!(is_letter('/'), Some(false));
    }

    /// Risk: Shift with an arrow or Tab arrives without Shift, so no text is selected and Tab
    /// goes forward.
    #[test]
    fn shift_stays_down_for_keys_without_a_character() {
        let held = Held {
            shift: true,
            caps_lock: false,
            shortcut: false,
            level3: false,
        };
        let enter = layout(0).find(RETURN).expect("Enter");
        assert_eq!(enter.needs(RETURN, held), (true, false));
        let small = layout(0).find(0x61).expect("a");
        assert_eq!(small.needs(0x61, held), (false, false));
    }
}
