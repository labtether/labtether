//! Safe DXGI Desktop Duplication wrapper with persistent staging texture reuse and
//! hardware dirty-rect + move-rect metadata extraction.

use std::ffi::c_void;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_MORE_DATA, DXGI_OUTDUPL_MOVE_RECT, IDXGIOutputDuplication,
};
use windows_capture::d3d11::StagingTexture;
use windows_capture::dxgi_duplication_api::{
    DxgiDuplicationApi, DxgiDuplicationFormat, Error as CaptureError,
};
use windows_capture::monitor::Monitor as CaptureMonitor;

/// Above this many dirty rects, copy the full monitor once instead of many small sub-transfers.
const MAX_CROP_RECTS: usize = 16;

/// One changed rectangle in raw DXGI scanout coordinates (`0..frame_width`, `0..frame_height`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Copied BGRA pixels for one cropped sub-rectangle in raw DXGI scanout coordinates.
#[derive(Debug, Clone)]
pub struct FrameCrop {
    pub rect: RawRect,
    pub stride: usize,
    pub pixels: Vec<u8>,
}

/// Either a complete monitor image or only the sub-rectangles reported changed by DXGI.
#[derive(Debug, Clone)]
pub enum FrameData {
    Full { stride: usize, pixels: Vec<u8> },
    Crops(Vec<FrameCrop>),
}

/// Captured DXGI monitor update in raw scanout coordinates together with its rotation code
/// (`1` = 0°, `2` = 90°, `3` = 180°, `4` = 270°).
#[derive(Debug, Clone)]
pub struct AcquiredFrame {
    pub width: u32,
    pub height: u32,
    pub rotation: i32,
    pub data: FrameData,
}

/// Outcome of one [`Duplication::acquire`] call.
pub enum AcquireOutcome {
    Frame(AcquiredFrame),
    /// Timed out or pointer-only update with no desktop image change.
    NoChange,
    /// Desktop switched, display mode changed, or duplication lost.
    Lost(String),
}

/// Persistent per-monitor DXGI duplication session with a reused D3D11 staging texture.
pub struct Duplication {
    api: DxgiDuplicationApi,
    staging: Option<StagingTexture>,
    staging_dims: (u32, u32),
    dirty_buf: Vec<RECT>,
    move_buf: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    has_first_frame: bool,
}

impl Duplication {
    /// Opens DXGI Desktop Duplication for a raw `HMONITOR`.
    pub fn open(hmonitor: *mut c_void) -> Result<Self, String> {
        let handle = CaptureMonitor::from_raw_hmonitor(hmonitor);
        let formats = [DxgiDuplicationFormat::Bgra8];
        let api =
            DxgiDuplicationApi::new_options(handle, &formats).map_err(|err| err.to_string())?;
        Ok(Self {
            api,
            staging: None,
            staging_dims: (0, 0),
            dirty_buf: Vec::new(),
            move_buf: Vec::new(),
            has_first_frame: false,
        })
    }

    /// Acquires the next changed desktop frame, copying only dirty + move-destination rectangles
    /// from the GPU when feasible and reusing one persistent D3D11 staging texture across frames.
    pub fn acquire(&mut self, timeout_ms: u32) -> AcquireOutcome {
        let rotation = self.api.duplication_desc().Rotation.0;
        let mut frame = match self.api.acquire_next_frame(timeout_ms) {
            Ok(frame) => frame,
            Err(CaptureError::Timeout) => return AcquireOutcome::NoChange,
            Err(err) => return AcquireOutcome::Lost(err.to_string()),
        };
        // Pointer-only update without desktop image presentation.
        if frame.frame_info().LastPresentTime == 0 {
            return AcquireOutcome::NoChange;
        }
        let width = frame.width();
        let height = frame.height();
        if width == 0 || height == 0 {
            return AcquireOutcome::NoChange;
        }

        // Ensure persistent staging texture matches the current frame dimensions and format.
        if self.staging.is_none() || self.staging_dims != (width, height) {
            let format = frame.texture_desc().Format;
            match StagingTexture::new(frame.device(), width, height, format) {
                Ok(tex) => {
                    self.staging = Some(tex);
                    self.staging_dims = (width, height);
                }
                Err(err) => return AcquireOutcome::Lost(err.to_string()),
            }
        }

        let changed_rects =
            if self.has_first_frame && frame.frame_info().TotalMetadataBufferSize > 0 {
                read_changed_rects(
                    frame.duplication(),
                    width,
                    height,
                    &mut self.dirty_buf,
                    &mut self.move_buf,
                )
            } else {
                None
            };

        let staging = self.staging.as_mut().expect("staging texture initialized");
        let data = match changed_rects {
            Some(rects) => {
                let mut crops = Vec::with_capacity(rects.len());
                for rect in rects {
                    let mut buf = match frame.buffer_crop_with(
                        staging,
                        rect.x,
                        rect.y,
                        rect.x + rect.width,
                        rect.y + rect.height,
                    ) {
                        Ok(buf) => buf,
                        Err(err) => return AcquireOutcome::Lost(err.to_string()),
                    };
                    let stride = buf.row_pitch() as usize;
                    let pixels = buf.as_raw_buffer().to_vec();
                    crops.push(FrameCrop {
                        rect,
                        stride,
                        pixels,
                    });
                }
                FrameData::Crops(crops)
            }
            None => {
                let mut buf = match frame.buffer_with(staging) {
                    Ok(buf) => buf,
                    Err(err) => return AcquireOutcome::Lost(err.to_string()),
                };
                let stride = buf.row_pitch() as usize;
                let pixels = buf.as_raw_buffer().to_vec();
                FrameData::Full { stride, pixels }
            }
        };

        self.has_first_frame = true;
        AcquireOutcome::Frame(AcquiredFrame {
            width,
            height,
            rotation,
            data,
        })
    }
}

/// Queries both `GetFrameDirtyRects` and `GetFrameMoveRects` from DXGI and returns clamped
/// scanout-space rectangles, or `None` when a full-frame copy is safer or cheaper.
fn read_changed_rects(
    dupl: &IDXGIOutputDuplication,
    width: u32,
    height: u32,
    dirty_buf: &mut Vec<RECT>,
    move_buf: &mut Vec<DXGI_OUTDUPL_MOVE_RECT>,
) -> Option<Vec<RawRect>> {
    let dirty_count = query_dirty_rects(dupl, dirty_buf)?;
    let move_count = query_move_rects(dupl, move_buf)?;
    let total = dirty_count.saturating_add(move_count);
    if total == 0 || total > MAX_CROP_RECTS {
        return None;
    }

    let mut rects = Vec::with_capacity(total);
    let mut area = 0_u64;
    let raw_iter = dirty_buf[..dirty_count]
        .iter()
        .copied()
        .chain(move_buf[..move_count].iter().map(|m| m.DestinationRect));

    for r in raw_iter {
        let x0 = r.left.max(0) as u32;
        let y0 = r.top.max(0) as u32;
        let x1 = (r.right.max(0) as u32).min(width);
        let y1 = (r.bottom.max(0) as u32).min(height);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let rect = RawRect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        };
        area = area.saturating_add(u64::from(rect.width) * u64::from(rect.height));
        rects.push(rect);
    }

    let frame_area = u64::from(width) * u64::from(height);
    if rects.is_empty() || area * 2 >= frame_area {
        return None;
    }
    Some(rects)
}

fn query_dirty_rects(dupl: &IDXGIOutputDuplication, buf: &mut Vec<RECT>) -> Option<usize> {
    if buf.is_empty() {
        buf.resize(16, RECT::default());
    }
    let elem_size = size_of::<RECT>();
    for _ in 0..2 {
        let cap_bytes = u32::try_from(buf.len().checked_mul(elem_size)?).ok()?;
        let mut required = 0_u32;
        // SAFETY: `buf` is valid writable memory of `cap_bytes` bytes and `required` is a valid out-pointer.
        let res = unsafe { dupl.GetFrameDirtyRects(cap_bytes, buf.as_mut_ptr(), &mut required) };
        match res {
            Ok(()) => return Some((required as usize) / elem_size),
            Err(err) if err.code() == DXGI_ERROR_MORE_DATA => {
                let needed = (required as usize).div_ceil(elem_size).max(buf.len() * 2);
                buf.resize(needed, RECT::default());
            }
            Err(_) => return None,
        }
    }
    None
}

fn query_move_rects(
    dupl: &IDXGIOutputDuplication,
    buf: &mut Vec<DXGI_OUTDUPL_MOVE_RECT>,
) -> Option<usize> {
    if buf.is_empty() {
        buf.resize(8, DXGI_OUTDUPL_MOVE_RECT::default());
    }
    let elem_size = size_of::<DXGI_OUTDUPL_MOVE_RECT>();
    for _ in 0..2 {
        let cap_bytes = u32::try_from(buf.len().checked_mul(elem_size)?).ok()?;
        let mut required = 0_u32;
        // SAFETY: `buf` is valid writable memory of `cap_bytes` bytes and `required` is a valid out-pointer.
        let res = unsafe { dupl.GetFrameMoveRects(cap_bytes, buf.as_mut_ptr(), &mut required) };
        match res {
            Ok(()) => return Some((required as usize) / elem_size),
            Err(err) if err.code() == DXGI_ERROR_MORE_DATA => {
                let needed = (required as usize).div_ceil(elem_size).max(buf.len() * 2);
                buf.resize(needed, DXGI_OUTDUPL_MOVE_RECT::default());
            }
            Err(_) => return None,
        }
    }
    None
}
