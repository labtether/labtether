//! Pure-Rust perceptual YIQ PNG visual diff helper (`>= 98%` parity threshold).
//!
//! Uses the workspace-locked `png` crate (`0.18.1`, zero new lockfile entries)
//! to decode RGBA8 PNGs, composite alpha over LabTether's dark canvas, measure
//! NTSC YIQ perceptual pixel deltas with anti-aliasing detection, and emit
//! highlighted diff PNGs.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{atomic_write_bytes, take_flag_value};

pub const DEFAULT_MIN_PARITY_PCT: f64 = 98.0;
pub const DEFAULT_YIQ_THRESHOLD: f64 = 0.1;
pub const CANVAS_BG_RGB: [u8; 3] = [10, 10, 10];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualDiffReport {
    pub width: u32,
    pub height: u32,
    pub total_pixels: usize,
    pub diff_pixels: usize,
    pub aa_pixels: usize,
    pub parity_pct: f64,
    pub min_parity_pct: f64,
    pub passed: bool,
}

pub fn decode_png(bytes: &[u8]) -> Result<RgbaImage, String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("decode PNG header: {e}"))?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or("PNG output buffer size overflows usize")?;
    let mut raw = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut raw)
        .map_err(|e| format!("decode PNG frame: {e}"))?;
    let frame = &raw[..info.buffer_size()];
    let pixels = (info.width as usize)
        .checked_mul(info.height as usize)
        .ok_or("PNG dimensions overflow usize")?;
    let mut rgba = Vec::with_capacity(pixels.saturating_mul(4));

    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(frame),
        png::ColorType::Rgb => {
            for px in frame.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in frame {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in frame.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        png::ColorType::Indexed => return Err("unexpected indexed PNG after EXPAND".to_owned()),
    }
    Ok(RgbaImage {
        width: info.width,
        height: info.height,
        data: rgba,
    })
}

pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if rgba.len() != expected {
        return Err(format!(
            "RGBA buffer length {} != expected {expected}",
            rgba.len()
        ));
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("write PNG header: {e}"))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| format!("write PNG data: {e}"))?;
    }
    Ok(out)
}

pub fn diff_images(
    baseline: &RgbaImage,
    candidate: &RgbaImage,
    threshold: f64,
    min_parity_pct: f64,
    emit_diff: bool,
) -> Result<(VisualDiffReport, Option<RgbaImage>), String> {
    if baseline.width != candidate.width || baseline.height != candidate.height {
        return Err(format!(
            "image dimension mismatch: baseline {}x{} vs candidate {}x{}",
            baseline.width, baseline.height, candidate.width, candidate.height
        ));
    }
    let width = baseline.width as usize;
    let height = baseline.height as usize;
    let total_pixels = width.saturating_mul(height);
    if total_pixels == 0 {
        return Err("cannot diff empty 0-pixel image".to_owned());
    }

    let max_delta = 35_215.0 * threshold * threshold;
    let mut diff_buf = emit_diff.then(|| vec![0u8; total_pixels * 4]);
    let mut diff_pixels = 0usize;
    let mut aa_pixels = 0usize;

    for y in 0..height {
        for x in 0..width {
            let pos = (y * width + x) * 4;
            let delta = yiq_delta(&baseline.data, &candidate.data, pos, pos, false);
            if delta.abs() > max_delta {
                let is_aa = is_antialiased(&baseline.data, x, y, width, height, &candidate.data)
                    || is_antialiased(&candidate.data, x, y, width, height, &baseline.data);
                if is_aa {
                    aa_pixels += 1;
                    if let Some(buf) = diff_buf.as_mut() {
                        buf[pos..pos + 4].copy_from_slice(&[255, 210, 0, 255]);
                    }
                } else {
                    diff_pixels += 1;
                    if let Some(buf) = diff_buf.as_mut() {
                        buf[pos..pos + 4].copy_from_slice(&[235, 52, 52, 255]);
                    }
                }
            } else if let Some(buf) = diff_buf.as_mut() {
                let [r, g, b] = composite_rgb(&baseline.data, pos);
                let gray = (0.299 * r + 0.587 * g + 0.114 * b) * 0.25;
                let v = gray.clamp(0.0, 255.0) as u8;
                buf[pos..pos + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
    }

    let matching = total_pixels.saturating_sub(diff_pixels);
    let raw_pct = (matching as f64 / total_pixels as f64) * 100.0;
    let parity_pct = (raw_pct * 10_000.0).round() / 10_000.0;
    let report = VisualDiffReport {
        width: baseline.width,
        height: baseline.height,
        total_pixels,
        diff_pixels,
        aa_pixels,
        parity_pct,
        min_parity_pct,
        passed: parity_pct >= min_parity_pct,
    };
    let diff_img = diff_buf.map(|data| RgbaImage {
        width: baseline.width,
        height: baseline.height,
        data,
    });
    Ok((report, diff_img))
}

fn composite_rgb(rgba: &[u8], pos: usize) -> [f64; 3] {
    let a = f64::from(rgba[pos + 3]) / 255.0;
    let inv = 1.0 - a;
    [
        f64::from(rgba[pos]) * a + f64::from(CANVAS_BG_RGB[0]) * inv,
        f64::from(rgba[pos + 1]) * a + f64::from(CANVAS_BG_RGB[1]) * inv,
        f64::from(rgba[pos + 2]) * a + f64::from(CANVAS_BG_RGB[2]) * inv,
    ]
}

fn yiq_delta(img1: &[u8], img2: &[u8], k1: usize, k2: usize, y_only: bool) -> f64 {
    let [r1, g1, b1] = composite_rgb(img1, k1);
    let [r2, g2, b2] = composite_rgb(img2, k2);
    let dr = r1 - r2;
    let dg = g1 - g2;
    let db = b1 - b2;
    if dr == 0.0 && dg == 0.0 && db == 0.0 {
        return 0.0;
    }
    let y = dr * 0.298_895_31 + dg * 0.586_622_47 + db * 0.114_482_23;
    if y_only {
        return y;
    }
    let i = dr * 0.595_977_99 - dg * 0.274_176_10 - db * 0.321_801_89;
    let q = dr * 0.211_470_17 - dg * 0.522_617_11 + db * 0.311_146_94;
    let delta = 0.5053 * y * y + 0.299 * i * i + 0.1957 * q * q;
    if y > 0.0 { -delta } else { delta }
}

fn is_antialiased(
    img: &[u8],
    x1: usize,
    y1: usize,
    width: usize,
    height: usize,
    other: &[u8],
) -> bool {
    let x0 = x1.saturating_sub(1);
    let y0 = y1.saturating_sub(1);
    let x2 = (x1 + 1).min(width - 1);
    let y2 = (y1 + 1).min(height - 1);
    let pos = (y1 * width + x1) * 4;
    let mut zeroes = usize::from(x1 == x0 || x1 == x2 || y1 == y0 || y1 == y2);
    let (mut min_d, mut max_d) = (0.0f64, 0.0f64);
    let (mut min_xy, mut max_xy) = ((0usize, 0usize), (0usize, 0usize));

    for x in x0..=x2 {
        for y in y0..=y2 {
            if x == x1 && y == y1 {
                continue;
            }
            let d = yiq_delta(img, img, pos, (y * width + x) * 4, true);
            if d == 0.0 {
                zeroes += 1;
                if zeroes > 2 {
                    return false;
                }
            } else if d < min_d {
                min_d = d;
                min_xy = (x, y);
            } else if d > max_d {
                max_d = d;
                max_xy = (x, y);
            }
        }
    }
    if min_d == 0.0 || max_d == 0.0 {
        return false;
    }
    (has_many_siblings(img, min_xy.0, min_xy.1, width, height)
        && has_many_siblings(other, min_xy.0, min_xy.1, width, height))
        || (has_many_siblings(img, max_xy.0, max_xy.1, width, height)
            && has_many_siblings(other, max_xy.0, max_xy.1, width, height))
}

fn has_many_siblings(img: &[u8], x1: usize, y1: usize, width: usize, height: usize) -> bool {
    let x0 = x1.saturating_sub(1);
    let y0 = y1.saturating_sub(1);
    let x2 = (x1 + 1).min(width - 1);
    let y2 = (y1 + 1).min(height - 1);
    let pos = (y1 * width + x1) * 4;
    let mut zeroes = usize::from(x1 == x0 || x1 == x2 || y1 == y0 || y1 == y2);
    for x in x0..=x2 {
        for y in y0..=y2 {
            if x == x1 && y == y1 {
                continue;
            }
            let p2 = (y * width + x) * 4;
            if img[pos..pos + 4] == img[p2..p2 + 4] {
                zeroes += 1;
                if zeroes > 2 {
                    return true;
                }
            }
        }
    }
    false
}

pub fn diff_png_files(
    baseline_path: &Path,
    candidate_path: &Path,
    diff_out: Option<&Path>,
    threshold: f64,
    min_parity_pct: f64,
) -> Result<VisualDiffReport, String> {
    let base_bytes =
        fs::read(baseline_path).map_err(|e| format!("read {}: {e}", baseline_path.display()))?;
    let cand_bytes =
        fs::read(candidate_path).map_err(|e| format!("read {}: {e}", candidate_path.display()))?;
    let baseline = decode_png(&base_bytes)?;
    let candidate = decode_png(&cand_bytes)?;
    let (report, diff_img) = diff_images(
        &baseline,
        &candidate,
        threshold,
        min_parity_pct,
        diff_out.is_some(),
    )?;
    if let (Some(out_path), Some(img)) = (diff_out, diff_img) {
        let encoded = encode_png_rgba(img.width, img.height, &img.data)?;
        atomic_write_bytes(out_path, &encoded)?;
    }
    Ok(report)
}

pub fn cmd_visual_parity(args: &[String]) -> Result<(), String> {
    let (mut baseline, mut candidate, mut diff_out) = (None, None, None);
    let mut min_parity = DEFAULT_MIN_PARITY_PCT;
    let mut threshold = DEFAULT_YIQ_THRESHOLD;
    let mut idx = 0;

    while idx < args.len() {
        let (flag, val) = take_flag_value(args, &mut idx)?;
        match flag {
            "--baseline" => baseline = Some(PathBuf::from(val)),
            "--candidate" => candidate = Some(PathBuf::from(val)),
            "--diff-out" => diff_out = Some(PathBuf::from(val)),
            "--min-parity" => {
                min_parity = val
                    .parse::<f64>()
                    .map_err(|_| format!("invalid --min-parity: {val}"))?;
            }
            "--threshold" => {
                threshold = val
                    .parse::<f64>()
                    .map_err(|_| format!("invalid --threshold: {val}"))?;
            }
            other => return Err(format!("unknown flag for visual-parity: {other}")),
        }
    }
    let baseline = baseline.ok_or("missing required flag --baseline")?;
    let candidate = candidate.ok_or("missing required flag --candidate")?;
    let report = diff_png_files(
        &baseline,
        &candidate,
        diff_out.as_deref(),
        threshold,
        min_parity,
    )?;
    let status = if report.passed { "PASS" } else { "FAIL" };
    println!(
        "{status}  visual-parity {:.4}% (min {:.2}%, diff={}, aa={}, total={})",
        report.parity_pct,
        report.min_parity_pct,
        report.diff_pixels,
        report.aa_pixels,
        report.total_pixels
    );
    if report.passed {
        Ok(())
    } else {
        Err(format!(
            "visual parity {:.4}% is below threshold {:.2}%",
            report.parity_pct, report.min_parity_pct
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(w: u32, h: u32, px: [u8; 4]) -> RgbaImage {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            data.extend_from_slice(&px);
        }
        RgbaImage {
            width: w,
            height: h,
            data,
        }
    }

    /// Risk: unnoticed visual regressions in GPUI views could ship if PNG YIQ diffing
    /// miscomputes pixel parity or fails to enforce the 98% pass threshold.
    #[test]
    fn computes_yiq_png_parity_and_enforces_98_percent_threshold() {
        let base = solid_rgba(20, 20, [16, 24, 32, 255]);
        let png_bytes = encode_png_rgba(base.width, base.height, &base.data).unwrap();
        let decoded = decode_png(&png_bytes).unwrap();
        assert_eq!(decoded, base);

        let (identical, _) = diff_images(
            &base,
            &decoded,
            DEFAULT_YIQ_THRESHOLD,
            DEFAULT_MIN_PARITY_PCT,
            false,
        )
        .unwrap();
        assert!(identical.passed && (identical.parity_pct - 100.0).abs() < f64::EPSILON);

        // 1% changed block (4 of 400 pixels) stays >= 98% and passes.
        let mut slight = base.clone();
        for p in 0..4 {
            let k = p * 4;
            slight.data[k..k + 4].copy_from_slice(&[250, 40, 40, 255]);
        }
        let (pass_rep, _) = diff_images(
            &base,
            &slight,
            DEFAULT_YIQ_THRESHOLD,
            DEFAULT_MIN_PARITY_PCT,
            false,
        )
        .unwrap();
        assert!(pass_rep.passed && pass_rep.parity_pct >= 98.0);

        // 25% changed block (100 of 400 pixels) drops to 75% and fails with diff image.
        let mut major = base.clone();
        for y in 0..10 {
            for x in 0..10 {
                let k = ((y * 20 + x) * 4) as usize;
                major.data[k..k + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let (fail_rep, diff_img) = diff_images(
            &base,
            &major,
            DEFAULT_YIQ_THRESHOLD,
            DEFAULT_MIN_PARITY_PCT,
            true,
        )
        .unwrap();
        assert!(!fail_rep.passed && fail_rep.parity_pct < 90.0);
        let diff_png = encode_png_rgba(20, 20, &diff_img.unwrap().data).unwrap();
        assert_eq!(decode_png(&diff_png).unwrap().width, 20);

        // Dimension mismatch returns error.
        let small = solid_rgba(10, 10, [16, 24, 32, 255]);
        assert!(
            diff_images(
                &base,
                &small,
                DEFAULT_YIQ_THRESHOLD,
                DEFAULT_MIN_PARITY_PCT,
                false
            )
            .is_err()
        );
    }
}
