//! What the pointer looks like.

use labtether_rfb::{Overlay, PointerKind};
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use super::Failure;

#[derive(Default)]
pub struct Shape {
    pub kind: PointerKind,
    /// From the corner of the picture to the point that clicks.
    hot: (i32, i32),
    size: (u32, u32),
    /// Blue, green, red and cover, already multiplied.
    pixels: Vec<u8>,
}

impl Shape {
    pub fn read(conn: &RustConnection) -> Result<Self, Failure> {
        let shape = conn.xfixes_get_cursor_image_and_name()?.reply()?;
        let pixels = shape.cursor_image.iter();
        Ok(Self {
            kind: kind(&String::from_utf8_lossy(&shape.name)),
            hot: (shape.xhot.into(), shape.yhot.into()),
            size: (shape.width.into(), shape.height.into()),
            pixels: pixels.flat_map(|pixel| pixel.to_le_bytes()).collect(),
        })
    }

    /// The picture with its point at this place. `None` for a hidden pointer.
    pub fn at(&self, x: i32, y: i32) -> Option<Overlay> {
        let is_visible = self.pixels.iter().any(|value| *value != 0);
        is_visible.then(|| Overlay {
            x: x - self.hot.0,
            y: y - self.hot.1,
            width: self.size.0,
            height: self.size.1,
            pixels: self.pixels.clone(),
        })
    }
}

/// Pointers have the names of CSS, or the older ones of X11 and KDE. A program may also draw one
/// without a name.
fn kind(name: &str) -> PointerKind {
    match name {
        "text" | "xterm" | "ibeam" | "vertical-text" => PointerKind::Text,
        "pointer" | "hand" | "hand1" | "hand2" | "pointing_hand" => PointerKind::Hand,
        "crosshair" | "cross" | "tcross" | "cell" => PointerKind::Cross,
        "grab" | "openhand" | "move" | "all-scroll" | "fleur" | "size_all" => PointerKind::Grab,
        "grabbing" | "closedhand" | "dnd-move" => PointerKind::Grabbing,
        "ew-resize" | "col-resize" | "e-resize" | "w-resize" | "sb_h_double_arrow"
        | "h_double_arrow" | "left_side" | "right_side" | "size_hor" | "split_h" => {
            PointerKind::ResizeAcross
        }
        "ns-resize" | "row-resize" | "n-resize" | "s-resize" | "sb_v_double_arrow"
        | "v_double_arrow" | "top_side" | "bottom_side" | "size_ver" | "split_v" => {
            PointerKind::ResizeDown
        }
        "nwse-resize"
        | "nw-resize"
        | "se-resize"
        | "top_left_corner"
        | "bottom_right_corner"
        | "size_fdiag"
        | "bd_double_arrow" => PointerKind::ResizeFalling,
        "nesw-resize" | "ne-resize" | "sw-resize" | "top_right_corner" | "bottom_left_corner"
        | "size_bdiag" | "fd_double_arrow" => PointerKind::ResizeRising,
        "not-allowed" | "no-drop" | "crossed_circle" | "forbidden" => PointerKind::NotAllowed,
        _ => PointerKind::Arrow,
    }
}
