//! LabTether: build DirectWrite and warm the system UI font on a background thread at startup.
//!
//! DirectWrite startup and system font enumeration run in parallel with app initialization;
//! the first caller that needs text waits only for whatever remains.

use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use anyhow::Result;
use gpui::*;

use crate::DirectWriteTextSystem;

static MADE: OnceLock<Result<DirectWriteTextSystem, String>> = OnceLock::new();

pub(crate) struct EarlyTextSystem;

fn make() -> &'static Result<DirectWriteTextSystem, String> {
    MADE.get_or_init(|| DirectWriteTextSystem::new().map_err(|error| format!("{error:#}")))
}

fn made() -> &'static DirectWriteTextSystem {
    make()
        .as_ref()
        .unwrap_or_else(|error| panic!("Error creating DirectWriteTextSystem: {error}"))
}

/// Start DirectWrite initialization and application icon loading on background threads.
pub(crate) fn start() -> Arc<dyn PlatformTextSystem> {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        begin();
        let icon = std::thread::Builder::new().name("Icon".to_owned());
        if let Err(error) = icon.spawn(|| {
            crate::platform::icon();
        }) {
            log::warn!("the icon is loaded by the first window: {error}");
        }
    });
    Arc::new(EarlyTextSystem)
}

fn begin() {
    let thread = std::thread::Builder::new()
        .name("Fonts".to_owned())
        .spawn(|| {
            let Ok(text) = make() else { return };
            // Pre-shape one ASCII sample in Segoe UI so font files and tables are parsed ahead of the first frame.
            let Ok(id) = text.font_id(&font("Segoe UI")) else {
                return;
            };
            let line = "The quick brown fox jumps over the lazy dog 0123456789";
            let shaped = text.layout_line(
                line,
                px(14.),
                &[FontRun {
                    len: line.len(),
                    font_id: id,
                }],
            );
            std::hint::black_box(shaped);
        });
    if let Err(error) = thread {
        log::warn!("the text system is made by the first thread that needs it: {error}");
    }
}

impl PlatformTextSystem for EarlyTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        made().add_fonts(fonts)
    }
    fn set_missing_glyph_sink(&self, sink: Option<Arc<dyn MissingGlyphSink>>) {
        made().set_missing_glyph_sink(sink)
    }
    fn all_font_names(&self) -> Vec<String> {
        made().all_font_names()
    }
    fn font_id(&self, descriptor: &Font) -> Result<FontId> {
        made().font_id(descriptor)
    }
    fn prewarm_fonts(&self, font_ids: &[FontId]) {
        made().prewarm_fonts(font_ids)
    }
    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        made().font_metrics(font_id)
    }
    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        made().typographic_bounds(font_id, glyph_id)
    }
    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        made().advance(font_id, glyph_id)
    }
    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        made().glyph_for_char(font_id, ch)
    }
    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        made().glyph_raster_bounds(params)
    }
    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        made().rasterize_glyph(params, bounds)
    }
    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        made().layout_line(text, font_size, runs)
    }
    fn recommended_rendering_mode(&self, font_id: FontId, font_size: Pixels) -> TextRenderingMode {
        made().recommended_rendering_mode(font_id, font_size)
    }
    fn glyph_dilation_for_color(&self, color: Hsla) -> u8 {
        made().glyph_dilation_for_color(color)
    }
}
