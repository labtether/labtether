//! The picture beside the clock, drawn for the size that the taskbar asks for: a screen with a
//! tick, with three dots, or full of colour with an exclamation mark. So the three differ
//! without their colours, too.

use crate::system::Look;

/// The picture is thought of as this many units in each direction.
const UNITS: f32 = 16.0;
/// Each pixel is looked at in this many places in each direction, for smooth edges.
const FINE: u32 = 4;

/// Blue, green, red, as Windows has them.
type Color = [u8; 3];
/// A shape that covers a place or not, and its colour. A later one lies on an earlier one.
type Layer = (fn(&Grid, f32, f32) -> bool, Color);
const WHITE: Color = [0xff, 0xff, 0xff];
const BLACK: Color = [0x1b, 0x1a, 0x1a];
const RED_ON_LIGHT: Color = [0x2b, 0x2b, 0xc4];
const RED_ON_DARK: Color = [0x4a, 0x4a, 0xe5];

pub fn number(look: Look) -> u8 {
    match look {
        Look::Connected => 0,
        Look::Waiting => 1,
        Look::Problem => 2,
    }
}

pub fn paint(picture: u8, size: u32, is_light: bool) -> Vec<[u8; 4]> {
    let plain = if is_light { BLACK } else { WHITE };
    let red = if is_light { RED_ON_LIGHT } else { RED_ON_DARK };
    let layers: &[Layer] = match picture {
        0 => &[(frame, plain), (stand, plain), (tick, plain)],
        1 => &[(frame, plain), (stand, plain), (dots, plain)],
        _ => &[(screen, red), (stand, red), (mark, WHITE)],
    };
    let grid = Grid::new(size);
    let mut pixels = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            pixels.push(pixel(&grid, layers, x, y));
        }
    }
    pixels
}

fn pixel(grid: &Grid, layers: &[Layer], x: u32, y: u32) -> [u8; 4] {
    let mut sum = [0u32; 3];
    let mut hits = 0;
    let at = |pixel: u32, part: u32| pixel as f32 + (part as f32 + 0.5) / FINE as f32;
    for part in 0..FINE * FINE {
        let (x, y) = (at(x, part % FINE), at(y, part / FINE));
        let top = layers.iter().rev().find(|(covers, _)| covers(grid, x, y));
        if let Some((_, color)) = top {
            hits += 1;
            for (sum, value) in sum.iter_mut().zip(color) {
                *sum += u32::from(*value);
            }
        }
    }
    if hits == 0 {
        return [0; 4];
    }
    let [blue, green, red] = sum.map(|it| (it / hits) as u8);
    [blue, green, red, (hits * 255 / (FINE * FINE)) as u8]
}

/// Straight lines lie on whole pixels at every size, or they would be grey.
struct Grid {
    scale: f32,
    line: f32,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

impl Grid {
    fn new(size: u32) -> Self {
        let scale = size as f32 / UNITS;
        let whole = |units: f32| (units * scale).round();
        Self {
            scale,
            line: whole(1.0).max(1.0),
            left: 0.0,
            right: size as f32,
            top: whole(1.0),
            bottom: whole(12.0),
        }
    }

    fn middle(&self) -> (f32, f32) {
        (
            (self.left + self.right) / 2.0,
            (self.top + self.bottom) / 2.0,
        )
    }

    /// The distance from the line between two points, which are given from the middle.
    fn off_line(&self, x: f32, y: f32, start: (f32, f32), end: (f32, f32)) -> f32 {
        let middle = self.middle();
        let (x, y) = ((x - middle.0) / self.scale, (y - middle.1) / self.scale);
        let along = (end.0 - start.0, end.1 - start.1);
        let length = along.0 * along.0 + along.1 * along.1;
        let share = if length == 0.0 {
            0.0
        } else {
            (((x - start.0) * along.0 + (y - start.1) * along.1) / length).clamp(0.0, 1.0)
        };
        (x - start.0 - share * along.0).hypot(y - start.1 - share * along.1)
    }
}

fn rounded(x: f32, y: f32, edges: (f32, f32, f32, f32), corner: f32) -> bool {
    let (left, top, right, bottom) = edges;
    let beyond = |at: f32, from: f32, to: f32| (from + corner - at).max(at - to + corner).max(0.0);
    let is_inside = x >= left && x <= right && y >= top && y <= bottom;
    is_inside && beyond(x, left, right).hypot(beyond(y, top, bottom)) <= corner
}

fn screen(grid: &Grid, x: f32, y: f32) -> bool {
    let edges = (grid.left, grid.top, grid.right, grid.bottom);
    rounded(x, y, edges, 2.5 * grid.scale)
}

fn frame(grid: &Grid, x: f32, y: f32) -> bool {
    let line = grid.line;
    let inner = (
        grid.left + line,
        grid.top + line,
        grid.right - line,
        grid.bottom - line,
    );
    screen(grid, x, y) && !rounded(x, y, inner, 2.5 * grid.scale - line)
}

fn stand(grid: &Grid, x: f32, y: f32) -> bool {
    let whole = |units: f32| (units * grid.scale).round();
    let top = grid.bottom + whole(1.0).max(1.0);
    (whole(4.0)..=grid.right - whole(4.0)).contains(&x) && (top..=top + grid.line).contains(&y)
}

fn tick(grid: &Grid, x: f32, y: f32) -> bool {
    let (left, low, right) = ((-3.0, 0.2), (-0.9, 2.2), (3.2, -2.0));
    grid.off_line(x, y, left, low)
        .min(grid.off_line(x, y, low, right))
        <= 0.75
}

fn dots(grid: &Grid, x: f32, y: f32) -> bool {
    let far = |at: f32| grid.off_line(x, y, (at, 0.0), (at, 0.0));
    far(-3.5).min(far(0.0)).min(far(3.5)) <= 1.05
}

fn mark(grid: &Grid, x: f32, y: f32) -> bool {
    grid.off_line(x, y, (0.0, -3.0), (0.0, 0.4)) <= 0.95
        || grid.off_line(x, y, (0.0, 3.1), (0.0, 3.1)) <= 1.05
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: somebody who does not see red from green, or a small taskbar, gets three icons that
    /// look the same; or one that is invisible on its taskbar.
    #[test]
    fn the_pictures_differ_by_shape_at_every_scaling() {
        for size in [16, 20, 24, 28, 32, 40, 48, 64] {
            for is_light in [false, true] {
                let shapes: Vec<Vec<bool>> = [Look::Connected, Look::Waiting, Look::Problem]
                    .map(|look| {
                        let pixels = paint(number(look), size, is_light);
                        assert_eq!(pixels.len(), (size * size) as usize);
                        pixels.iter().map(|pixel| pixel[3] > 127).collect()
                    })
                    .into();
                for (one, other) in [(0, 1), (0, 2), (1, 2)] {
                    let pairs = shapes[one].iter().zip(&shapes[other]);
                    let different = pairs.filter(|(a, b)| a != b).count();
                    assert!(
                        different * 20 > (size * size) as usize,
                        "{size} {one} {other}"
                    );
                }
                let connected = paint(0, size, is_light);
                let solid = connected.iter().filter(|pixel| pixel[3] == 255);
                let is_dark = solid.clone().all(|pixel| pixel[1] < 64);
                assert!(solid.count() > 0);
                assert_eq!(is_dark, is_light);
            }
        }
    }
}
