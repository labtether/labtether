//! The mark of LabTether for the menu bar: the small computer with a face. It is black with holes,
//! and macOS gives it the colour that fits the bar.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_app_kit::{NSBezierPath, NSColor, NSImage, NSLineCapStyle, NSWindingRule};
use objc2_foundation::{NSPoint, NSRect, NSSize};

/// The three icons differ in their shape, because a template has no colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// The computer with its face.
    Face,
    /// The computer with three dots.
    Dots,
    /// The computer filled, with an exclamation mark.
    Alarm,
}

const SIDE: f64 = 18.0;
const LINE: f64 = 1.4;

pub(crate) fn picture(icon: Icon) -> Retained<NSImage> {
    let draw = RcBlock::new(move |_: NSRect| -> Bool {
        draw(icon);
        Bool::YES
    });
    let size = NSSize::new(SIDE, SIDE);
    // Drawn again for each display, so it is sharp on all of them.
    let image = NSImage::imageWithSize_flipped_drawingHandler(size, true, &draw);
    image.setTemplate(true);
    image
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

/// A dot, or a bar with round ends.
fn add_bar(path: &NSBezierPath, x: f64, y: f64, width: f64, height: f64) {
    let round = width.min(height) / 2.0;
    path.appendBezierPathWithRoundedRect_xRadius_yRadius(rect(x, y, width, height), round, round);
}

/// A bow from one point to another. `depth` is how far its middle hangs down.
fn add_bow(path: &NSBezierPath, from: f64, to: f64, y: f64, depth: f64) {
    let (third, pull) = ((to - from) / 3.0, y + depth * 4.0 / 3.0);
    path.moveToPoint(NSPoint::new(from, y));
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(to, y),
        NSPoint::new(from + third, pull),
        NSPoint::new(to - third, pull),
    );
}

fn draw(icon: Icon) {
    NSColor::blackColor().set();
    let marks = NSBezierPath::bezierPath();
    // The line and the button under the screen.
    add_bar(&marks, 4.4, 12.3, 4.2, 1.2);
    add_bar(&marks, 12.1, 12.1, 1.6, 1.6);
    if icon == Icon::Alarm {
        let body = rect(1.3, 1.8, 15.4, 14.4);
        let whole = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(body, 3.4, 3.4);
        add_bar(&marks, 8.15, 3.6, 1.7, 4.4);
        add_bar(&marks, 8.1, 8.9, 1.8, 1.8);
        whole.appendBezierPath(&marks);
        whole.setWindingRule(NSWindingRule::EvenOdd);
        whole.fill();
        return;
    }
    let body = rect(2.0, 2.5, 14.0, 13.0);
    let edge = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(body, 2.8, 2.8);
    edge.setLineWidth(LINE);
    edge.stroke();
    if icon == Icon::Dots {
        for x in [4.7, 8.1, 11.5] {
            add_bar(&marks, x, 6.5, 1.8, 1.8);
        }
    } else {
        let face = NSBezierPath::bezierPath();
        add_bow(&face, 4.8, 7.4, 6.9, -1.3);
        add_bow(&face, 10.6, 13.2, 6.9, -1.3);
        add_bow(&face, 7.6, 10.4, 8.9, 1.2);
        face.setLineWidth(1.2);
        face.setLineCapStyle(NSLineCapStyle::Round);
        face.stroke();
    }
    marks.fill();
}
