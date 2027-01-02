//! The LabTether mark, small enough for a bar: the computer with its screen. What the screen
//! shows says how the agent is, so nobody has to know the colours: a face, three dots or an
//! exclamation mark. A light body with a dark edge can be seen on light and dark bars.

use super::super::Look;

/// Width, height and the pixels as the bus wants them: alpha, red, green, blue.
pub type Picture = (i32, i32, Vec<u8>);

/// What bars ask for at their usual heights and at twice that.
const SIZES: [i32; 7] = [16, 22, 24, 32, 44, 48, 64];
/// The side of the drawing that the shapes below are measured in.
const SIDE: f32 = 200.0;

type Colour = [f32; 3];
const EDGE: Colour = [58.0, 52.0, 43.0];
const BODY: Colour = [240.0, 235.0, 224.0];
const SCREEN: Colour = [26.0, 0.0, 18.0];
const FACE: Colour = [255.0, 121.0, 198.0];
const DOTS: Colour = [255.0, 255.0, 255.0];
const ALARM: Colour = [255.0, 138.0, 128.0];

#[derive(Clone, Copy)]
enum Shape {
    /// The middle, half of the width and of the height, and the corner.
    Block([f32; 2], [f32; 2], f32),
    /// A line with round ends and half of its thickness.
    Line([f32; 2], [f32; 2], f32),
}

impl Shape {
    /// How far a point is outside. Inside it is negative.
    fn distance(self, x: f32, y: f32) -> f32 {
        match self {
            Self::Block([cx, cy], [half_width, half_height], corner) => {
                let dx = (x - cx).abs() - (half_width - corner);
                let dy = (y - cy).abs() - (half_height - corner);
                dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - corner
            }
            Self::Line([ax, ay], [bx, by], half) => {
                let (dx, dy) = (bx - ax, by - ay);
                let length = (dx * dx + dy * dy).max(f32::EPSILON);
                let along = (((x - ax) * dx + (y - ay) * dy) / length).clamp(0.0, 1.0);
                (x - ax - along * dx).hypot(y - ay - along * dy) - half
            }
        }
    }
}

const fn dot(x: f32, y: f32, half: f32) -> Shape {
    Shape::Line([x, y], [x, y], half)
}

fn shapes(look: Look) -> Vec<(Shape, Colour)> {
    let mut shapes = vec![
        (Shape::Block([100.0, 100.0], [98.0, 94.0], 34.0), EDGE),
        (Shape::Block([100.0, 100.0], [87.0, 83.0], 26.0), BODY),
        (Shape::Block([100.0, 84.0], [71.0, 54.0], 14.0), SCREEN),
    ];
    match look {
        Look::Connected => shapes.extend([
            (Shape::Line([66.0, 62.0], [66.0, 72.0], 9.0), FACE),
            (Shape::Line([134.0, 62.0], [134.0, 72.0], 9.0), FACE),
            (Shape::Line([68.0, 97.0], [84.0, 110.0], 8.0), FACE),
            (Shape::Line([84.0, 110.0], [116.0, 110.0], 8.0), FACE),
            (Shape::Line([116.0, 110.0], [132.0, 97.0], 8.0), FACE),
        ]),
        Look::Waiting => shapes.extend([
            (dot(60.0, 84.0, 12.0), DOTS),
            (dot(100.0, 84.0, 12.0), DOTS),
            (dot(140.0, 84.0, 12.0), DOTS),
        ]),
        Look::Problem => shapes.extend([
            (Shape::Line([100.0, 50.0], [100.0, 84.0], 11.0), ALARM),
            (dot(100.0, 115.0, 12.0), ALARM),
        ]),
    }
    shapes
}

pub fn pictures(look: Look) -> Vec<Picture> {
    let shapes = shapes(look);
    SIZES.iter().map(|size| draw(&shapes, *size)).collect()
}

fn draw(shapes: &[(Shape, Colour)], size: i32) -> Picture {
    let unit = SIDE / size as f32;
    let mut pixels = Vec::new();
    for row in 0..size {
        for column in 0..size {
            let (x, y) = ((column as f32 + 0.5) * unit, (row as f32 + 0.5) * unit);
            let (mut color, mut alpha) = ([0.0; 3], 0.0);
            for (shape, paint) in shapes {
                let cover = (0.5 - shape.distance(x, y) / unit).clamp(0.0, 1.0);
                let below = alpha * (1.0 - cover);
                let all = cover + below;
                if all > 0.0 {
                    for (old, new) in color.iter_mut().zip(paint) {
                        *old = (new * cover + *old * below) / all;
                    }
                }
                alpha = all;
            }
            pixels.push((alpha * 255.0).round() as u8);
            pixels.extend(color.map(|part| part.round() as u8));
        }
    }
    (size, size, pixels)
}
