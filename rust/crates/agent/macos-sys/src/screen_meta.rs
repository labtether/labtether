//! ScreenCaptureKit sample metadata (frame status + dirty rects) and unread-frame patch merging.

use std::ffi::c_void;

use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFType, CGRect};
use objc2_core_graphics::CGRectMakeWithDictionaryRepresentation;
use objc2_core_media::CMSampleBuffer;
use objc2_screen_capture_kit::{
    SCFrameStatus, SCStreamFrameInfo, SCStreamFrameInfoContentScale, SCStreamFrameInfoDirtyRects,
    SCStreamFrameInfoScaleFactor, SCStreamFrameInfoStatus,
};

const PIXEL_BYTES: usize = 4;
/// Above this many dirty rects, copy the full display instead of building dozens of small patches.
const MAX_PATCHES: usize = 32;

/// Dirty rectangle in output pixel buffer coordinates (`0..width`, `0..height`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Compact BGRA pixel copy for one changed rectangle of a display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirtyPatch {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub pixels: Vec<u8>,
}

/// Either a complete display frame or only the rectangles that changed since the last frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PictureContent {
    Full { stride: usize, pixels: Vec<u8> },
    Patches(Vec<DirtyPatch>),
}

/// One picture of a display: blue, green, red and an unused byte for each pixel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub content: PictureContent,
}

/// Extracted status and optional dirty rectangles for one `CMSampleBuffer`.
pub(crate) struct FrameMeta {
    pub is_complete: bool,
    /// `None` means the full frame should be copied.
    pub dirty_rects: Option<Vec<DirtyRect>>,
}

/// Reads `SCStreamFrameInfoStatus` and `SCStreamFrameInfoDirtyRects` from a ScreenCaptureKit
/// sample buffer. Returns `is_complete = false` for idle, blank, suspended, started, or stopped
/// samples so callers never copy stale or blank frames.
pub(crate) fn read_frame_meta(sample: &CMSampleBuffer, width: usize, height: usize) -> FrameMeta {
    // SAFETY: `sample` is a live `CMSampleBuffer` delivered by ScreenCaptureKit.
    let Some(attachments) = (unsafe { sample.sample_attachments_array(false) }) else {
        return FrameMeta {
            is_complete: false,
            dirty_rects: None,
        };
    };
    if attachments.count() <= 0 {
        return FrameMeta {
            is_complete: false,
            dirty_rects: None,
        };
    }
    // SAFETY: index 0 is within `0..attachments.count()`.
    let first_ptr = unsafe { attachments.value_at_index(0) };
    let Some(first_type) = cf_ref(first_ptr) else {
        return FrameMeta {
            is_complete: false,
            dirty_rects: None,
        };
    };
    let Some(dict) = first_type.downcast_ref::<CFDictionary>() else {
        return FrameMeta {
            is_complete: false,
            dirty_rects: None,
        };
    };
    // SAFETY: static ScreenCaptureKit attachment key pointer is valid for the process lifetime.
    let status_key = unsafe { SCStreamFrameInfoStatus };
    let status = dict_number(dict, status_key).and_then(|n| n.as_isize());
    if status != Some(SCFrameStatus::Complete.0) {
        return FrameMeta {
            is_complete: false,
            dirty_rects: None,
        };
    }
    // SAFETY: static ScreenCaptureKit attachment keys are valid for the process lifetime.
    let scale_key = unsafe { SCStreamFrameInfoScaleFactor };
    // SAFETY: static ScreenCaptureKit attachment keys are valid for the process lifetime.
    let content_scale_key = unsafe { SCStreamFrameInfoContentScale };
    // SAFETY: static ScreenCaptureKit attachment keys are valid for the process lifetime.
    let dirty_key = unsafe { SCStreamFrameInfoDirtyRects };

    let scale_factor = dict_number(dict, scale_key)
        .and_then(|n| n.as_f64())
        .unwrap_or(1.0);
    let content_scale = dict_number(dict, content_scale_key)
        .and_then(|n| n.as_f64())
        .unwrap_or(1.0);

    let raw_rects = read_dirty_rects(dict, dirty_key);
    let dirty_rects =
        normalize_dirty_rects(&raw_rects, (width, height), scale_factor, content_scale);
    FrameMeta {
        is_complete: true,
        dirty_rects,
    }
}

fn cf_ref<'a>(ptr: *const c_void) -> Option<&'a CFType> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: caller passes a non-null CoreFoundation object borrowed from a live collection.
    Some(unsafe { &*ptr.cast::<CFType>() })
}

fn dict_value<'a>(dict: &'a CFDictionary, key: &SCStreamFrameInfo) -> Option<&'a CFType> {
    let key_ptr: *const SCStreamFrameInfo = key;
    // SAFETY: `key` is a live NSString (toll-free bridged to CFString) and `dict` is valid.
    let ptr = unsafe { dict.value(key_ptr.cast::<c_void>()) };
    cf_ref(ptr)
}

fn dict_number<'a>(dict: &'a CFDictionary, key: &SCStreamFrameInfo) -> Option<&'a CFNumber> {
    dict_value(dict, key)?.downcast_ref::<CFNumber>()
}

fn read_dirty_rects(dict: &CFDictionary, key: &SCStreamFrameInfo) -> Vec<(f64, f64, f64, f64)> {
    let Some(array) = dict_value(dict, key).and_then(|val| val.downcast_ref::<CFArray>()) else {
        return Vec::new();
    };
    let count = array.count().max(0);
    let mut rects = Vec::with_capacity(count as usize);
    for idx in 0..count {
        // SAFETY: `idx` is within `0..array.count()`.
        let elem_ptr = unsafe { array.value_at_index(idx) };
        let Some(elem_dict) = cf_ref(elem_ptr).and_then(|val| val.downcast_ref::<CFDictionary>())
        else {
            continue;
        };
        let mut cg = CGRect::ZERO;
        // SAFETY: `cg` is a valid mutable `CGRect` pointer; `elem_dict` is a valid `CFDictionary`.
        let ok = unsafe { CGRectMakeWithDictionaryRepresentation(Some(elem_dict), &mut cg) };
        if ok {
            rects.push((cg.origin.x, cg.origin.y, cg.size.width, cg.size.height));
        }
    }
    rects
}

/// Converts raw ScreenCaptureKit dirty rects into clamped buffer-pixel [`DirtyRect`]s.
/// Returns `None` when the full frame should be copied (missing/empty rects, too many rects,
/// or dirty area covering at least half of the frame).
pub(crate) fn normalize_dirty_rects(
    raw: &[(f64, f64, f64, f64)],
    (width, height): (usize, usize),
    scale_factor: f64,
    content_scale: f64,
) -> Option<Vec<DirtyRect>> {
    if raw.is_empty() || width == 0 || height == 0 || raw.len() > MAX_PATCHES {
        return None;
    }
    let ratio = if scale_factor.is_finite()
        && content_scale.is_finite()
        && scale_factor > 0.0
        && content_scale > 0.0
    {
        content_scale / scale_factor
    } else {
        1.0
    };
    // Inflate by 1 px when downscaling (e.g. 2x Retina into 1x points) to cover filter bleed.
    let pad = if ratio < 0.999 { 1_u32 } else { 0 };
    let (max_w, max_h) = (width as u32, height as u32);
    let mut out = Vec::with_capacity(raw.len());
    let mut total_area = 0_u64;

    for &(rx, ry, rw, rh) in raw {
        if !rx.is_finite() || !ry.is_finite() || !rw.is_finite() || !rh.is_finite() {
            return None;
        }
        if rw <= 0.0 || rh <= 0.0 {
            continue;
        }
        let x0 = ((rx * ratio).floor().max(0.0) as u32).saturating_sub(pad);
        let y0 = ((ry * ratio).floor().max(0.0) as u32).saturating_sub(pad);
        let x1 = (((rx + rw) * ratio).ceil().max(0.0) as u32)
            .saturating_add(pad)
            .min(max_w);
        let y1 = (((ry + rh) * ratio).ceil().max(0.0) as u32)
            .saturating_add(pad)
            .min(max_h);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let rect = DirtyRect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        };
        total_area = total_area.saturating_add(u64::from(rect.width) * u64::from(rect.height));
        out.push(rect);
    }

    let frame_area = (width as u64).saturating_mul(height as u64);
    if out.is_empty() || total_area * 2 >= frame_area {
        return None;
    }
    Some(out)
}

/// Copies only the pixels inside `rects` from a locked BGRA display buffer.
pub(crate) fn extract_patches(
    pixels: &[u8],
    stride: usize,
    rects: &[DirtyRect],
) -> Vec<DirtyPatch> {
    let mut patches = Vec::with_capacity(rects.len());
    for &rect in rects {
        let row_bytes = rect.width as usize * PIXEL_BYTES;
        let mut buf = Vec::with_capacity(row_bytes * rect.height as usize);
        let x_off = rect.x as usize * PIXEL_BYTES;
        for row in rect.y..rect.y + rect.height {
            let start = row as usize * stride + x_off;
            let Some(slice) = pixels.get(start..start + row_bytes) else {
                break;
            };
            buf.extend_from_slice(slice);
        }
        if buf.len() == row_bytes * rect.height as usize {
            patches.push(DirtyPatch {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                stride: row_bytes,
                pixels: buf,
            });
        }
    }
    patches
}

/// Merges a newly arrived `newer` picture onto an unread `existing` picture for the same display
/// so intermediate dirty regions are never dropped while the painter thread is busy.
pub(crate) fn merge_pictures(existing: Picture, newer: Picture) -> Picture {
    if existing.width != newer.width || existing.height != newer.height {
        return newer;
    }
    match (existing.content, newer.content) {
        (_, PictureContent::Full { stride, pixels }) => Picture {
            width: newer.width,
            height: newer.height,
            content: PictureContent::Full { stride, pixels },
        },
        (PictureContent::Full { stride, mut pixels }, PictureContent::Patches(patches)) => {
            for patch in patches {
                blit_patch(&mut pixels, stride, &patch);
            }
            Picture {
                width: existing.width,
                height: existing.height,
                content: PictureContent::Full { stride, pixels },
            }
        }
        (PictureContent::Patches(mut old), PictureContent::Patches(new)) => {
            old.extend(new);
            Picture {
                width: existing.width,
                height: existing.height,
                content: PictureContent::Patches(old),
            }
        }
    }
}

fn blit_patch(dst: &mut [u8], dst_stride: usize, patch: &DirtyPatch) {
    let row_bytes = patch.width as usize * PIXEL_BYTES;
    let x_off = patch.x as usize * PIXEL_BYTES;
    for row in 0..patch.height as usize {
        let src_start = row * patch.stride;
        let dst_start = (patch.y as usize + row) * dst_stride + x_off;
        if let (Some(src_row), Some(dst_row)) = (
            patch.pixels.get(src_start..src_start + row_bytes),
            dst.get_mut(dst_start..dst_start + row_bytes),
        ) {
            dst_row.copy_from_slice(src_row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: Retina 2x->1x scaling drops border pixels or falls through with invalid coords.
    #[test]
    fn normalizes_retina_and_fallback_dirty_rects() {
        // 2x Retina display captured at 1x points (1000x600): 200..220 -> 100..110 inflated +/-1.
        let rects = normalize_dirty_rects(&[(200.0, 100.0, 20.0, 40.0)], (1000, 600), 2.0, 1.0)
            .expect("small patch");
        assert_eq!(
            rects,
            vec![DirtyRect {
                x: 99,
                y: 49,
                width: 12,
                height: 22,
            }]
        );
        // Native 1x scale: no inflation needed.
        let rects = normalize_dirty_rects(&[(10.0, 20.0, 30.0, 40.0)], (1000, 600), 1.0, 1.0)
            .expect("native patch");
        assert_eq!(
            rects,
            vec![DirtyRect {
                x: 10,
                y: 20,
                width: 30,
                height: 40,
            }]
        );
        // Empty, NaN, or >=50% area falls back to full frame (`None`).
        assert_eq!(normalize_dirty_rects(&[], (1000, 600), 1.0, 1.0), None);
        assert_eq!(
            normalize_dirty_rects(&[(f64::NAN, 0.0, 10.0, 10.0)], (1000, 600), 1.0, 1.0),
            None
        );
        assert_eq!(
            normalize_dirty_rects(&[(0.0, 0.0, 600.0, 500.0)], (1000, 600), 1.0, 1.0),
            None
        );
    }

    /// Risk: dropping an unread frame loses dirty patches or leaves a stale Full buffer.
    #[test]
    fn merges_unread_full_and_patch_pictures_without_losing_pixels() {
        let full = Picture {
            width: 4,
            height: 2,
            content: PictureContent::Full {
                stride: 16,
                pixels: vec![1; 32],
            },
        };
        let patch = DirtyPatch {
            x: 1,
            y: 1,
            width: 2,
            height: 1,
            stride: 8,
            pixels: vec![9; 8],
        };
        let merged = merge_pictures(
            full,
            Picture {
                width: 4,
                height: 2,
                content: PictureContent::Patches(vec![patch]),
            },
        );
        let PictureContent::Full { pixels, .. } = merged.content else {
            panic!("expected merged Full");
        };
        assert_eq!(&pixels[0..16], &[1; 16]);
        assert_eq!(&pixels[16..20], &[1; 4]);
        assert_eq!(&pixels[20..28], &[9; 8]);
        assert_eq!(&pixels[28..32], &[1; 4]);
    }
}
