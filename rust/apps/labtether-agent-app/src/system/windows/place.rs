//! Where the panel opens: beside the icon, off the taskbar, wherever that one is.

use gpui::{Bounds, Pixels, Point, Size, point, px, size};

use crate::system::Anchor;

/// The space that the panels of Windows keep to the taskbar and to the edges.
const SPACE: Pixels = px(12.0);
/// How thick a taskbar that hides itself can be.
const TASKBAR: Pixels = px(72.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    Left,
    Top,
    Right,
    Bottom,
}

/// `work` is the screen without the taskbar.
pub fn beside(
    anchor: Option<Anchor>,
    screen: Bounds<Pixels>,
    work: Bounds<Pixels>,
    wanted: Size<Pixels>,
) -> Bounds<Pixels> {
    let icon = anchor.map(|at| Bounds {
        origin: point(px(at.x), px(at.y)),
        size: size(px(at.width), px(at.height)),
    });
    let edge = edge(icon.map(|it| it.center()), screen, work);
    let (mut left, mut top) = (work.left(), work.top());
    let (mut right, mut bottom) = (work.right(), work.bottom());
    // A taskbar that hides itself takes nothing away from the screen, but covers it now.
    if let Some(icon) = icon {
        match edge {
            Edge::Left if icon.right() < screen.left() + TASKBAR => left = left.max(icon.right()),
            Edge::Top if icon.bottom() < screen.top() + TASKBAR => top = top.max(icon.bottom()),
            Edge::Right if icon.left() > screen.right() - TASKBAR => right = right.min(icon.left()),
            Edge::Bottom if icon.top() > screen.bottom() - TASKBAR => {
                bottom = bottom.min(icon.top());
            }
            _ => {}
        }
    }
    let (left, top) = (left + SPACE, top + SPACE);
    let (right, bottom) = (right - SPACE, bottom - SPACE);
    let width = wanted.width.min(right - left);
    let height = wanted.height.min(bottom - top);
    // Without the place of the icon: in the corner where the icons are.
    let middle = icon.map_or(point(right, bottom), |it| it.center());
    let along = |middle: Pixels, length: Pixels, from: Pixels, to: Pixels| {
        (middle - length / 2.0).min(to - length).max(from)
    };
    let (x, y) = match edge {
        Edge::Left => (left, along(middle.y, height, top, bottom)),
        Edge::Top => (along(middle.x, width, left, right), top),
        Edge::Right => (right - width, along(middle.y, height, top, bottom)),
        Edge::Bottom => (along(middle.x, width, left, right), bottom - height),
    };
    Bounds {
        origin: point(x, y),
        size: size(width, height),
    }
}

/// The edge of the taskbar: of those that lost some room, or of all when it hides itself, the
/// one that is next to the icon.
fn edge(icon: Option<Point<Pixels>>, screen: Bounds<Pixels>, work: Bounds<Pixels>) -> Edge {
    let none = px(0.0);
    let edges = [
        (Edge::Bottom, screen.bottom() - work.bottom()),
        (Edge::Right, screen.right() - work.right()),
        (Edge::Top, work.top() - screen.top()),
        (Edge::Left, work.left() - screen.left()),
    ];
    let is_hidden = edges.iter().all(|(_, lost)| *lost <= none);
    let far = |edge: Edge, at: Point<Pixels>| match edge {
        Edge::Left => at.x - screen.left(),
        Edge::Top => at.y - screen.top(),
        Edge::Right => screen.right() - at.x,
        Edge::Bottom => screen.bottom() - at.y,
    };
    let mut found = (Edge::Bottom, None);
    for (edge, lost) in edges {
        if lost <= none && !is_hidden {
            continue;
        }
        let distance = icon.map(|at| far(edge, at));
        let is_nearer = match (distance, found.1) {
            (_, None) => true,
            (Some(distance), Some(best)) => distance < best,
            (None, Some(_)) => false,
        };
        if is_nearer {
            found = (edge, Some(distance.unwrap_or(none)));
        }
    }
    found.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(width), px(height)),
        }
    }

    fn icon(x: f32, y: f32) -> Option<Anchor> {
        let (width, height) = (24.0, 40.0);
        Some(Anchor {
            x,
            y,
            width,
            height,
        })
    }

    /// Risk: with the taskbar at the left or at the top the panel covers the icon, lies under
    /// the taskbar or leaves the screen.
    #[test]
    fn the_panel_keeps_off_every_taskbar() {
        let screen = bounds(0.0, 0.0, 1280.0, 800.0);
        let panel = size(px(300.0), px(400.0));
        for (name, work, icon, place) in [
            (
                "bottom",
                bounds(0.0, 0.0, 1280.0, 752.0),
                icon(1000.0, 756.0),
                (862.0, 340.0),
            ),
            (
                "corner",
                bounds(0.0, 0.0, 1280.0, 752.0),
                icon(1240.0, 756.0),
                (968.0, 340.0),
            ),
            (
                "more icons",
                bounds(0.0, 0.0, 1280.0, 752.0),
                icon(1000.0, 690.0),
                (862.0, 340.0),
            ),
            (
                "unknown",
                bounds(0.0, 0.0, 1280.0, 752.0),
                None,
                (968.0, 340.0),
            ),
            (
                "top",
                bounds(0.0, 48.0, 1280.0, 752.0),
                icon(1000.0, 4.0),
                (862.0, 60.0),
            ),
            (
                "left",
                bounds(62.0, 0.0, 1218.0, 800.0),
                icon(19.0, 700.0),
                (74.0, 388.0),
            ),
            (
                "right",
                bounds(0.0, 0.0, 1218.0, 800.0),
                icon(1237.0, 300.0),
                (906.0, 120.0),
            ),
            ("hidden", screen, icon(1000.0, 756.0), (862.0, 344.0)),
        ] {
            let at = beside(icon, screen, work, panel);
            assert_eq!(
                (at.origin.x, at.origin.y),
                (px(place.0), px(place.1)),
                "{name}"
            );
            assert_eq!(at.size, panel, "{name}");
        }
    }

    /// Risk: on a small screen with large letters the top of the panel is above the screen.
    #[test]
    fn a_panel_that_is_too_high_is_cut() {
        let screen = bounds(0.0, 0.0, 640.0, 400.0);
        let work = bounds(0.0, 0.0, 640.0, 352.0);
        let at = beside(icon(500.0, 356.0), screen, work, size(px(300.0), px(400.0)));
        assert_eq!(at, bounds(328.0, 12.0, 300.0, 328.0));
    }
}
