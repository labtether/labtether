//! Paints the cells. Each character is shaped once and then only placed, because a program that
//! writes a lot changes every cell in every frame.

use std::collections::HashMap;

use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{
    App, Bounds, ContentMask, DispatchPhase, Element, ElementId, ElementInputHandler, Entity, Font,
    FontId, FontStyle, FontWeight, GlobalElementId, GlyphId, Hsla, InspectorElementId, LayoutId,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Style, TextRun, Window, fill, font, outline,
    point, px, relative, size,
};
use labtether_ui_kit::{MONO_FONT, Rgb, solid, theme};

use super::screen::{Area, GridSize, Letter};
use super::view::{Layout, TerminalView};

const FONT_SIZE: Pixels = px(13.0);
/// Programs use a few hundred different characters. One that goes through all of Unicode must
/// not fill the memory.
const MOST_GLYPHS: usize = 4_096;

/// One character, ready to paint.
struct Shape {
    glyphs: Vec<(FontId, GlyphId, Point<Pixels>, bool)>,
}

/// The characters painted so far, by character, bold and italic.
#[derive(Default)]
pub(super) struct GlyphCache {
    /// Nearly all text of a terminal, and quicker to find than in a map.
    ascii: Vec<Option<Shape>>,
    others: HashMap<(char, bool, bool), Shape>,
    /// The colour painted last. The text next to it mostly has the same.
    color: Option<(Rgb, Hsla)>,
}

impl GlyphCache {
    fn paint(&mut self, letter: &Letter, origin: Point<Pixels>, window: &mut Window) {
        let with_marks;
        let shape: &Shape = if let Some(marks) = &letter.marks {
            with_marks = Shape::new(&format!("{}{marks}", letter.character), letter, window);
            &with_marks
        } else {
            let new = || Shape::new(letter.character.encode_utf8(&mut [0; 4]), letter, window);
            if letter.character.is_ascii() {
                let face = usize::from(letter.bold) + 2 * usize::from(letter.italic);
                self.ascii.resize_with(4 * 128, || None);
                self.ascii[face * 128 + letter.character as usize].get_or_insert_with(new)
            } else {
                if self.others.len() >= MOST_GLYPHS {
                    self.others.clear();
                }
                let key = (letter.character, letter.bold, letter.italic);
                self.others.entry(key).or_insert_with(new)
            }
        };
        let color = match self.color {
            Some((color, paint)) if color == letter.color => paint,
            _ => solid(letter.color),
        };
        self.color = Some((letter.color, color));
        for &(font, glyph, offset, is_emoji) in &shape.glyphs {
            let at = origin + offset;
            // A glyph that cannot be drawn leaves its cell empty.
            let _ = if is_emoji {
                window.paint_emoji(at, font, glyph, FONT_SIZE)
            } else {
                window.paint_glyph(at, font, glyph, FONT_SIZE, color)
            };
        }
    }
}

fn face(bold: bool, italic: bool) -> Font {
    Font {
        weight: if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..font(MONO_FONT)
    }
}

impl Shape {
    fn new(text: &str, letter: &Letter, window: &Window) -> Self {
        let run = TextRun {
            len: text.len(),
            font: face(letter.bold, letter.italic),
            color: solid(letter.color),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let fonts = window.text_system();
        let line = fonts.shape_line(text.to_owned().into(), FONT_SIZE, &[run], None);
        let glyphs = line.runs.iter().flat_map(|run| {
            let place =
                |glyph: &gpui::ShapedGlyph| (run.font_id, glyph.id, glyph.position, glyph.is_emoji);
            run.glyphs.iter().map(place).collect::<Vec<_>>()
        });
        Self {
            glyphs: glyphs.collect(),
        }
    }
}

/// How much room this many cells take.
pub(super) fn room_for(grid: GridSize, window: &Window) -> gpui::Size<Pixels> {
    let cell = Metrics::measure(window).cell;
    // A little more, so that rounding never takes the last cell.
    size(
        cell.width * f32::from(grid.columns) + px(1.0),
        cell.height * f32::from(grid.rows) + px(1.0),
    )
}

/// The size of a cell in whole pixels of the display, so that lines drawn with characters join.
struct Metrics {
    cell: gpui::Size<Pixels>,
    baseline: Pixels,
}

impl Metrics {
    fn measure(window: &Window) -> Self {
        let fonts = window.text_system();
        let id = fonts.resolve_font(&face(false, false));
        let scale = window.scale_factor();
        let whole = |value: Pixels| px((f32::from(value) * scale).round().max(1.0) / scale);
        let width = fonts
            .advance(id, FONT_SIZE, 'm')
            .map_or(FONT_SIZE * 0.6, |advance| advance.width);
        let (above, below) = (fonts.ascent(id, FONT_SIZE), fonts.descent(id, FONT_SIZE));
        // Some platforms count down from the baseline with negative numbers.
        let below = px(f32::from(below).abs());
        Self {
            cell: size(whole(width), whole(above + below)),
            baseline: whole(above),
        }
    }
}

impl Layout {
    pub(super) fn cells(&self, at: Area) -> Bounds<Pixels> {
        let left = self.cell.width * f32::from(at.column);
        let top = self.cell.height * f32::from(at.row);
        Bounds::new(
            self.bounds.origin + point(left, top),
            size(self.cell.width * f32::from(at.width), self.cell.height),
        )
    }
}

pub(super) struct TerminalElement {
    view: Entity<TerminalView>,
}

impl TerminalElement {
    pub(super) fn new(view: Entity<TerminalView>) -> Self {
        Self { view }
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Pixels;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.flex_grow = 1.0;
        style.min_size.height = px(0.0).into();
        (window.request_layout(style, [], cx), ())
    }

    /// Returns how far the baseline is below the top of a cell.
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Pixels {
        let Metrics { cell, baseline } = Metrics::measure(window);
        let count = |room: Pixels, one: Pixels| (room / one).floor().max(1.0) as u16;
        let grid = GridSize::new(
            count(bounds.size.width, cell.width),
            count(bounds.size.height, cell.height),
        );
        let origin = point(
            window.pixel_snap(bounds.origin.x),
            window.pixel_snap(bounds.origin.y),
        );
        let layout = Layout {
            bounds: Bounds::new(origin, bounds.size),
            cell,
        };
        self.view.update(cx, |view, _| {
            view.fit(layout, grid);
            let focused = view.focus.is_focused(window) && window.is_window_active();
            view.shared.screen().draw(focused, &mut view.picture);
        });
        baseline
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        baseline: &mut Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.view.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                view.update(cx, |view, cx| view.on_mouse_move(event, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                view.update(cx, |view, cx| view.on_mouse_up(event, cx));
            }
        });
        let mask = ContentMask { bounds };
        self.view.update(cx, |view, _| {
            window.with_content_mask(Some(mask), |window| view.paint(*baseline, window));
        });
    }
}

impl TerminalView {
    fn paint(&mut self, baseline: Pixels, window: &mut Window) {
        let Some(layout) = self.layout else {
            return;
        };
        let picture = &self.picture;
        window.paint_layer(|window| {
            for &(at, color) in &picture.fills {
                window.paint_quad(fill(layout.cells(at), solid(color)));
            }
        });
        let glyphs = &mut self.glyphs;
        window.paint_layer(|window| {
            for letter in &picture.letters {
                let origin = layout.cells(letter.at).origin + point(px(0.0), baseline);
                glyphs.paint(letter, origin, window);
            }
        });
        for stroke in &picture.strokes {
            let mut line = layout.cells(stroke.at);
            line.origin.y += if stroke.through {
                baseline * 0.68
            } else {
                baseline + px(2.0)
            };
            line.size.height = px(1.0);
            window.paint_quad(fill(line, solid(stroke.color)));
        }
        if let Some((at, shape)) = picture.cursor {
            paint_cursor(layout.cells(at), shape, window);
            self.paint_composing(layout.cells(at).origin, baseline, window);
        }
    }

    /// Text of an input method that is not sent yet, over the cells after the cursor.
    fn paint_composing(&mut self, origin: Point<Pixels>, baseline: Pixels, window: &mut Window) {
        let Some(layout) = self.layout.filter(|_| !self.composing.is_empty()) else {
            return;
        };
        let mut left = origin.x;
        for character in self.composing.chars() {
            let at = Area {
                row: 0,
                column: 0,
                width: if character.is_ascii() { 1 } else { 2 },
            };
            let mut cell = layout.cells(at);
            cell.origin = point(left, origin.y);
            window.paint_quad(fill(cell, solid(theme().accent)));
            let letter = Letter {
                at,
                character,
                marks: None,
                bold: false,
                italic: false,
                color: theme().on_accent,
            };
            let place = cell.origin + point(px(0.0), baseline);
            window.paint_layer(|window| self.glyphs.paint(&letter, place, window));
            left += cell.size.width;
        }
    }
}

/// A solid block is a part of its cell, so that the character stays readable on it.
fn paint_cursor(cell: Bounds<Pixels>, shape: CursorShape, window: &mut Window) {
    let color = solid(theme().text);
    let mut line = cell;
    match shape {
        CursorShape::Block | CursorShape::Hidden => {}
        CursorShape::HollowBlock => {
            window.paint_quad(outline(cell, color, gpui::BorderStyle::Solid));
        }
        CursorShape::Underline => {
            line.origin.y += cell.size.height - px(2.0);
            line.size.height = px(2.0);
            window.paint_quad(fill(line, color));
        }
        CursorShape::Beam => {
            line.size.width = px(2.0);
            window.paint_quad(fill(line, color));
        }
    }
}
