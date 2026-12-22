//! The 256 colours that programs in a terminal can ask for by number, for both themes.

use crate::tokens::{Rgb, light_theme_in_use};

/// Black, red, green, yellow, blue, magenta, cyan and white, then their bright versions.
/// Programs write text in them, so all but black are readable on `sunk`.
const DARK_ANSI: [u32; 16] = [
    0x26262B, 0xF4787D, 0x5FCB93, 0xE9AC55, 0x7AA2F7, 0xD58BE0, 0x5CC5CF, 0xC8C8CE, 0x8B8B94,
    0xFF9A9E, 0x86E0B0, 0xF5C67E, 0xA0BEFF, 0xE9B0F1, 0x8ADDE5, 0xFFFFFF,
];

const LIGHT_ANSI: [u32; 16] = [
    0x18181B, 0xC42424, 0x17743F, 0x8A5200, 0x2456C7, 0x94309F, 0x0E6E78, 0x5C5C66, 0x686871,
    0xB01E1E, 0x125F33, 0x744500, 0x1B47AB, 0x7C2586, 0x0B5A63, 0x3A3A42,
];

/// The colour with this number: 16 named ones, a cube of 216, and 24 greys.
pub fn terminal_color(index: u8) -> Rgb {
    let named = if light_theme_in_use() {
        &LIGHT_ANSI
    } else {
        &DARK_ANSI
    };
    match index {
        0..=15 => Rgb::from_hex(named[usize::from(index)]),
        16..=231 => {
            let step = |part: u8| if part == 0 { 0 } else { 55 + part * 40 };
            let index = index - 16;
            Rgb::new(step(index / 36), step(index / 6 % 6), step(index % 6))
        }
        232..=255 => {
            let grey = 8 + (index - 232) * 10;
            Rgb::new(grey, grey, grey)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DARK_ANSI, LIGHT_ANSI, Rgb};
    use crate::tokens::{DARK, LIGHT};

    /// Risk: coloured output of a program, such as the names in `ls`, is too faint to read
    /// (WCAG AA 4.5:1).
    #[test]
    fn coloured_text_is_readable_in_both_themes() {
        for (theme, colors, below) in [
            ("dark", DARK_ANSI, DARK.sunk),
            ("light", LIGHT_ANSI, LIGHT.sunk),
        ] {
            for (index, hex) in colors.into_iter().enumerate().skip(1) {
                let ratio = Rgb::from_hex(hex).contrast_ratio(below);
                assert!(ratio >= 4.5, "{theme}: colour {index} is {ratio:.2}:1");
            }
        }
    }
}
