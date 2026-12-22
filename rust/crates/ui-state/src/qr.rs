//! QR codes as squares to draw.

use qrcodegen::{QrCode, QrCodeEcc};

/// Light squares around the code. Without them many cameras do not find it.
const QUIET: usize = 4;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QrPicture {
    /// Squares on each side, with the light border.
    pub side: usize,
    pub bars: Vec<QrBar>,
}

/// Dark squares next to each other in one row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QrBar {
    pub row: usize,
    pub start: usize,
    pub length: usize,
}

/// `None` when `text` does not fit into a QR code.
pub fn qr_picture(text: &str) -> Option<QrPicture> {
    let code = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
    let mut bars: Vec<QrBar> = Vec::new();
    for y in 0..code.size() {
        for x in (0..code.size()).filter(|&x| code.get_module(x, y)) {
            let (row, start) = (QUIET + usize_of(y), QUIET + usize_of(x));
            match bars.last_mut() {
                Some(bar) if bar.row == row && bar.start + bar.length == start => bar.length += 1,
                _ => bars.push(QrBar {
                    row,
                    start,
                    length: 1,
                }),
            }
        }
    }
    let side = usize_of(code.size()) + 2 * QUIET;
    Some(QrPicture { side, bars })
}

fn usize_of(number: i32) -> usize {
    usize::try_from(number).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: the code on screen is shifted or has no light border, so no app can read it. Every
    /// QR code has the same square of seven in three of its corners.
    #[test]
    fn the_corners_of_the_code_are_where_a_camera_looks_for_them() {
        let picture = qr_picture("otpauth://totp/LabTether:demo?secret=GEZDGNBV").expect("fits");
        let dark = |row: usize, column: usize| {
            let mut bars = picture.bars.iter();
            bars.any(|bar| bar.row == row && (bar.start..bar.start + bar.length).contains(&column))
        };
        let far = picture.side - QUIET - 7;
        for (top, left) in [(QUIET, QUIET), (QUIET, far), (far, QUIET)] {
            for step in 0..7 {
                assert!(dark(top, left + step) && dark(top + 6, left + step));
                assert!(dark(top + step, left) && dark(top + step, left + 6));
            }
            assert!(!dark(top + 1, left + 1) && dark(top + 3, left + 3));
        }
        assert!(
            picture
                .bars
                .iter()
                .all(|bar| bar.row >= QUIET && bar.start >= QUIET)
        );
    }
}
