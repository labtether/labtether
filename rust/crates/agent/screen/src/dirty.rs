//! Cross-platform dirty-rectangle geometry, signed clipping, rotation transforms, and
//! multi-viewer delta history shared by the OS screen capture backends.

use std::collections::VecDeque;

use labtether_rfb::Rect;

const PIXEL_BYTES: usize = 4;
const MAX_HISTORY: usize = 16;

/// Clips a signed-coordinate rectangle (such as X11 XDamage or RandR output geometry) to
/// `bounds`, returning `None` if nothing overlaps. Prevents negative origins from shifting width
/// or height onto the visible screen.
#[allow(
    dead_code,
    reason = "used on Linux X11 and verified by cross-platform tests"
)]
pub(crate) fn clip_signed_rect(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    bounds: Rect,
) -> Option<Rect> {
    if width == 0 || height == 0 || bounds.is_empty() {
        return None;
    }
    let bx0 = i64::from(bounds.x);
    let by0 = i64::from(bounds.y);
    let bx1 = i64::from(bounds.right());
    let by1 = i64::from(bounds.bottom());

    let rx0 = i64::from(x).max(bx0);
    let ry0 = i64::from(y).max(by0);
    let rx1 = (i64::from(x) + i64::from(width)).min(bx1);
    let ry1 = (i64::from(y) + i64::from(height)).min(by1);
    if rx1 <= rx0 || ry1 <= ry0 {
        return None;
    }
    Some(Rect {
        x: rx0 as u32,
        y: ry0 as u32,
        width: (rx1 - rx0) as u32,
        height: (ry1 - ry0) as u32,
    })
}

/// Dimensions of a monitor after applying DXGI `rotation` (`1`=0°, `2`=90°, `3`=180°, `4`=270°).
#[allow(
    dead_code,
    reason = "used on Windows DXGI and verified by cross-platform tests"
)]
pub(crate) const fn upright_size(width: u32, height: u32, rotation: i32) -> (u32, u32) {
    if rotation == 2 || rotation == 4 {
        (height, width)
    } else {
        (width, height)
    }
}

/// Maps a scanout-space rectangle `src` inside `(src_w, src_h)` into upright monitor coordinates.
#[allow(
    dead_code,
    reason = "used on Windows DXGI and verified by cross-platform tests"
)]
pub(crate) fn rotate_rect(src: Rect, (src_w, src_h): (u32, u32), rotation: i32) -> Rect {
    match rotation {
        2 => Rect {
            x: src_h.saturating_sub(src.bottom()),
            y: src.x,
            width: src.height,
            height: src.width,
        },
        3 => Rect {
            x: src_w.saturating_sub(src.right()),
            y: src_h.saturating_sub(src.bottom()),
            width: src.width,
            height: src.height,
        },
        4 => Rect {
            x: src.y,
            y: src_w.saturating_sub(src.right()),
            width: src.height,
            height: src.width,
        },
        _ => src,
    }
}

/// Blits a cropped scanout-space BGRA rectangle `crop` into an upright monitor buffer `dst`
/// (with `dst_stride` bytes per row), applying DXGI `rotation` (`1`, `2`, `3`, `4`) only to
/// pixels inside `crop`.
#[allow(clippy::too_many_arguments)]
#[allow(
    dead_code,
    reason = "used on Windows DXGI and verified by cross-platform tests"
)]
pub(crate) fn blit_rotated_crop(
    dst: &mut [u8],
    dst_stride: usize,
    (src_w, src_h): (u32, u32),
    crop: Rect,
    src: &[u8],
    src_stride: usize,
    rotation: i32,
) {
    let crop_w = crop.width as usize;
    let crop_h = crop.height as usize;
    if crop_w == 0 || crop_h == 0 || src_stride < crop_w * PIXEL_BYTES {
        return;
    }
    if rotation <= 1 {
        let row_bytes = crop_w * PIXEL_BYTES;
        let dst_x_off = crop.x as usize * PIXEL_BYTES;
        for row in 0..crop_h {
            let s_off = row * src_stride;
            let d_off = (crop.y as usize + row) * dst_stride + dst_x_off;
            if let (Some(s_row), Some(d_row)) = (
                src.get(s_off..s_off + row_bytes),
                dst.get_mut(d_off..d_off + row_bytes),
            ) {
                d_row.copy_from_slice(s_row);
            }
        }
        return;
    }
    let (src_w, src_h) = (src_w as usize, src_h as usize);
    for ly in 0..crop_h {
        let s_row_start = ly * src_stride;
        let Some(s_row) = src.get(s_row_start..s_row_start + crop_w * PIXEL_BYTES) else {
            break;
        };
        let sy = crop.y as usize + ly;
        for (lx, px) in s_row.as_chunks::<PIXEL_BYTES>().0.iter().enumerate() {
            let sx = crop.x as usize + lx;
            let (dx, dy) = match rotation {
                2 => (src_h - 1 - sy, sx),
                3 => (src_w - 1 - sx, src_h - 1 - sy),
                _ => (sy, src_w - 1 - sx),
            };
            let d_off = dy * dst_stride + dx * PIXEL_BYTES;
            if let Some(slot) = dst.get_mut(d_off..d_off + PIXEL_BYTES) {
                slot.copy_from_slice(px);
            }
        }
    }
}

/// Bounded ring of per-frame dirty rectangles so multiple concurrent viewers can each fetch
/// only the rectangles changed since their last seen generation number.
#[derive(Default)]
#[allow(
    dead_code,
    reason = "used on Windows multi-viewer desk and verified by tests"
)]
pub(crate) struct DirtyRing {
    /// Highest generation evicted from `entries` due to capacity (or cleared on resize).
    dropped_through: u64,
    /// `(generation_number, Some(dirty_rects) | None_for_full_frame)`.
    entries: VecDeque<(u64, Option<Vec<Rect>>)>,
}

#[allow(
    dead_code,
    reason = "used on Windows multi-viewer desk and verified by tests"
)]
impl DirtyRing {
    pub(crate) fn clear(&mut self) {
        if let Some((last, _)) = self.entries.back() {
            self.dropped_through = self.dropped_through.max(*last);
        }
        self.entries.clear();
    }

    pub(crate) fn push(&mut self, number: u64, dirty: Option<Vec<Rect>>) {
        if self.entries.len() >= MAX_HISTORY
            && let Some((evicted, _)) = self.entries.pop_front()
        {
            self.dropped_through = self.dropped_through.max(evicted);
        }
        self.entries.push_back((number, dirty));
    }

    /// Collects all dirty rectangles with generation strictly greater than `seen`.
    /// Returns `None` when the viewer needs the full monitor (first frame, fell behind history,
    /// or any intermediate frame was a full update).
    pub(crate) fn since(&self, seen: u64) -> Option<Vec<Rect>> {
        if seen == 0 || seen < self.dropped_through {
            return None;
        }
        let mut out = Vec::new();
        for (num, rects) in &self.entries {
            if *num <= seen {
                continue;
            }
            out.extend_from_slice(rects.as_deref()?);
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn r(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Risk: negative XDamage coordinates shift dirty regions onto `(0, 0)` or read past edges.
    #[test]
    fn clip_signed_rect_trims_negative_and_out_of_bounds_edges() {
        let bounds = r(0, 0, 1920, 1080);
        // Partially off-left & off-top: only the overlapping visible portion survives.
        assert_eq!(
            clip_signed_rect(-50, -20, 200, 100, bounds),
            Some(r(0, 0, 150, 80))
        );
        // Completely off-screen to the left: must produce None (not x=0, width=100!).
        assert_eq!(clip_signed_rect(-200, 10, 100, 50, bounds), None);
        // Extends past right & bottom edge: clamped strictly inside bounds.
        assert_eq!(
            clip_signed_rect(1900, 1070, 50, 50, bounds),
            Some(r(1900, 1070, 20, 10))
        );
    }

    /// Risk: partial dirty-rect rotation diverges from full-frame rotation on portrait monitors.
    #[test]
    fn rotated_crop_blit_matches_full_rotation_and_maps_dirty_rect_for_all_orientations() {
        let (w, h) = (6_u32, 4_u32);
        let src_stride = w as usize * 4;
        let mut full_src = vec![0_u8; h as usize * src_stride];
        for y in 0..h {
            for x in 0..w {
                let off = y as usize * src_stride + x as usize * 4;
                full_src[off..off + 4].copy_from_slice(&[(x * 30) as u8, (y * 50) as u8, 77, 255]);
            }
        }
        let crop = r(2, 1, 3, 2);
        let crop_stride = crop.width as usize * 4;
        let mut crop_buf = vec![0_u8; crop.height as usize * crop_stride];
        for ly in 0..crop.height as usize {
            let s = (crop.y as usize + ly) * src_stride + crop.x as usize * 4;
            let d = ly * crop_stride;
            crop_buf[d..d + crop_stride].copy_from_slice(&full_src[s..s + crop_stride]);
        }

        for rot in [1, 2, 3, 4] {
            let (uw, uh) = upright_size(w, h, rot);
            let dst_stride = uw as usize * 4;
            let mut expected = vec![0_u8; uh as usize * dst_stride];
            blit_rotated_crop(
                &mut expected,
                dst_stride,
                (w, h),
                r(0, 0, w, h),
                &full_src,
                src_stride,
                rot,
            );

            let mut partial = vec![0_u8; uh as usize * dst_stride];
            blit_rotated_crop(
                &mut partial,
                dst_stride,
                (w, h),
                crop,
                &crop_buf,
                crop_stride,
                rot,
            );

            let mapped = rotate_rect(crop, (w, h), rot);
            for y in 0..uh {
                for x in 0..uw {
                    let off = y as usize * dst_stride + x as usize * 4;
                    let inside =
                        x >= mapped.x && x < mapped.right() && y >= mapped.y && y < mapped.bottom();
                    if inside {
                        assert_eq!(
                            &partial[off..off + 4],
                            &expected[off..off + 4],
                            "rot={rot} ({x},{y}) inside {mapped:?}"
                        );
                    } else {
                        assert_eq!(
                            &partial[off..off + 4],
                            &[0, 0, 0, 0],
                            "rot={rot} ({x},{y}) outside {mapped:?}"
                        );
                    }
                }
            }
        }
    }

    /// Risk: a second viewer misses intermediate dirty rects or fails to fall back after overflow.
    #[test]
    fn dirty_ring_accumulates_deltas_and_falls_back_on_overflow_or_full_frame() {
        let mut ring = DirtyRing::default();
        ring.push(1, None);
        ring.push(2, Some(vec![r(0, 0, 10, 10)]));
        ring.push(3, Some(vec![r(20, 20, 10, 10)]));
        assert_eq!(ring.since(0), None);
        assert_eq!(
            ring.since(1),
            Some(vec![r(0, 0, 10, 10), r(20, 20, 10, 10)])
        );
        assert_eq!(ring.since(2), Some(vec![r(20, 20, 10, 10)]));
        assert_eq!(ring.since(3), Some(vec![]));

        // Pushing >16 frames forces fallback to full frame for a lagging viewer.
        for seq in 4..25 {
            ring.push(seq, Some(vec![r(0, 0, 4, 4)]));
        }
        assert_eq!(ring.since(3), None);
        assert_eq!(ring.since(23), Some(vec![r(0, 0, 4, 4)]));

        // Non-contiguous generations (other monitors ticked in between) still return exact deltas.
        let mut sparse = DirtyRing::default();
        sparse.push(2, Some(vec![r(1, 1, 5, 5)]));
        sparse.push(10, Some(vec![r(9, 9, 5, 5)]));
        assert_eq!(sparse.since(2), Some(vec![r(9, 9, 5, 5)]));
    }
}
