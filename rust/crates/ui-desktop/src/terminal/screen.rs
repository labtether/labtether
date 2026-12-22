//! What the shell drew: the terminal emulator, and one picture of it to paint. Free of GPUI.

use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::Selection;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Config, Osc52, Term, TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::{
    Color, CursorShape, NamedColor, Processor, Rgb as VteRgb, Timeout,
};
use labtether_ui_kit::{Rgb, Tint, terminal_color, theme};
use tokio::sync::mpsc;

use crate::tasks::time::Instant;

pub(super) use alacritty_terminal::selection::SelectionType;

/// Lines that stay readable after they left the screen.
const SCROLLBACK_LINES: usize = 5_000;
/// The Hub takes no larger window, and one column cannot hold a wide character.
const COLUMNS: std::ops::RangeInclusive<u16> = 2..=500;
const ROWS: std::ops::RangeInclusive<u16> = 1..=500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GridSize {
    pub columns: u16,
    pub rows: u16,
}

impl GridSize {
    pub fn new(columns: u16, rows: u16) -> Self {
        Self {
            columns: columns.clamp(*COLUMNS.start(), *COLUMNS.end()),
            rows: rows.clamp(*ROWS.start(), *ROWS.end()),
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.rows)
    }

    fn columns(&self) -> usize {
        usize::from(self.columns)
    }
}

/// How far a terminal is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Phase {
    Connecting,
    Open,
    /// A sentence for a person, and when it happened.
    Ended {
        reason: String,
        unix: i64,
    },
}

/// A place in the part of the screen that is in view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Spot {
    pub column: u16,
    pub row: u16,
    /// Whether it is the right half of the cell. A selection starts between two characters.
    pub right_half: bool,
}

/// Answers questions that programs ask the terminal, such as where the cursor is.
struct Answers(mpsc::WeakSender<Vec<u8>>);

impl EventListener for Answers {
    fn send_event(&self, event: Event) {
        let answer = match event {
            Event::PtyWrite(text) => text,
            Event::ColorRequest(index, format) => {
                let Rgb { r, g, b } = numbered(index);
                format(VteRgb { r, g, b })
            }
            // A program on a device gets neither the clipboard nor the window title.
            _ => return,
        };
        if let Some(input) = self.0.upgrade() {
            // A device that does not read gets no more answers either.
            let _ = input.try_send(answer.into_bytes());
        }
    }
}

/// When to show a picture that a program has not finished.
#[derive(Default)]
struct ShowAt(Option<Instant>);

impl Timeout for ShowAt {
    fn set_timeout(&mut self, duration: Duration) {
        self.0 = Some(Instant::now() + duration);
    }

    fn clear_timeout(&mut self) {
        self.0 = None;
    }

    fn pending_timeout(&self) -> bool {
        self.0.is_some()
    }
}

pub(crate) struct Screen {
    term: Term<Answers>,
    parser: Processor<ShowAt>,
    pub phase: Phase,
}

impl Screen {
    pub fn new(size: GridSize, input: mpsc::WeakSender<Vec<u8>>) -> Self {
        let config = Config {
            scrolling_history: SCROLLBACK_LINES,
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &size, Answers(input)),
            parser: Processor::new(),
            phase: Phase::Connecting,
        }
    }

    /// Takes output of the shell. A program can ask to be drawn only when its picture is whole;
    /// then this returns when [`Self::show_all`] must be called if it never finishes.
    pub fn feed(&mut self, bytes: &[u8]) -> Option<Instant> {
        self.parser.advance(&mut self.term, bytes);
        self.parser.sync_timeout().0
    }

    pub fn show_all(&mut self) {
        self.parser.stop_sync(&mut self.term);
    }

    pub fn resize(&mut self, size: GridSize) {
        self.term.resize(size);
    }

    pub fn size(&self) -> GridSize {
        let count = |cells: usize| u16::try_from(cells).unwrap_or(u16::MAX);
        GridSize::new(count(self.term.columns()), count(self.term.screen_lines()))
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// Moves through the lines that left the screen. Up is positive.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_page(&mut self, up: bool) {
        let page = if up { Scroll::PageUp } else { Scroll::PageDown };
        self.term.scroll_display(page);
    }

    pub fn scroll_to_end(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    fn point(&self, spot: Spot) -> (Point, Side) {
        let last = |count: usize| count.saturating_sub(1);
        let row = usize::from(spot.row).min(last(self.term.screen_lines()));
        let column = usize::from(spot.column).min(last(self.term.columns()));
        let offset = self.term.grid().display_offset();
        let point = viewport_to_point(offset, Point::new(row, Column(column)));
        let side = if spot.right_half {
            Side::Right
        } else {
            Side::Left
        };
        (point, side)
    }

    pub fn select_from(&mut self, kind: SelectionType, spot: Spot) {
        let (point, side) = self.point(spot);
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    pub fn select_to(&mut self, spot: Spot) {
        let (point, side) = self.point(spot);
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    pub fn selected_text(&self) -> Option<String> {
        self.term
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    /// Fills `picture` with what is in view. `focused` says whether typing goes here.
    pub fn draw(&self, focused: bool, picture: &mut Picture) {
        picture.clear();
        let content = self.term.renderable_content();
        let offset = i32::try_from(content.display_offset).unwrap_or(i32::MAX);
        let shape = match (&self.phase, content.cursor.shape) {
            (Phase::Open, shape @ CursorShape::Hidden) => shape,
            (Phase::Open, shape) if focused => shape,
            (Phase::Open, _) => CursorShape::HollowBlock,
            _ => CursorShape::Hidden,
        };
        for indexed in content.display_iter {
            let cell = indexed.cell;
            let row = u16::try_from(indexed.point.line.0 + offset).unwrap_or(u16::MAX);
            let column = u16::try_from(indexed.point.column.0).unwrap_or(u16::MAX);
            let width = if cell.flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            let at = Area { row, column, width };
            let selected = content
                .selection
                .is_some_and(|range| range.contains(indexed.point));
            let has_cursor = shape != CursorShape::Hidden && indexed.point == content.cursor.point;
            if has_cursor {
                picture.cursor = Some((at, shape));
            }
            let solid_cursor = has_cursor && shape == CursorShape::Block;
            picture.add(cell, at, content.colors, selected, solid_cursor);
        }
    }
}

/// Some cells next to each other in one row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    pub row: u16,
    pub column: u16,
    pub width: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Letter {
    pub at: Area,
    pub character: char,
    /// Accents and other marks on top of `character`.
    pub marks: Option<Box<str>>,
    pub bold: bool,
    pub italic: bool,
    pub color: Rgb,
}

/// A line below or through some text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stroke {
    pub at: Area,
    pub through: bool,
    pub color: Rgb,
}

/// Everything that is not plain background, from left to right and from top to bottom.
#[derive(Default)]
pub(crate) struct Picture {
    pub fills: Vec<(Area, Rgb)>,
    pub letters: Vec<Letter>,
    pub strokes: Vec<Stroke>,
    pub cursor: Option<(Area, CursorShape)>,
}

impl Picture {
    fn clear(&mut self) {
        self.fills.clear();
        self.letters.clear();
        self.strokes.clear();
        self.cursor = None;
    }

    fn add(&mut self, cell: &Cell, at: Area, colors: &Colors, selected: bool, solid_cursor: bool) {
        let flags = cell.flags;
        let plain = theme().sunk;
        let mut color = resolve(cell.fg, colors);
        let mut below = resolve(cell.bg, colors);
        if flags.contains(Flags::DIM) {
            color = Tint::new(color, 0.66).over(below);
        }
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut color, &mut below);
        }
        if selected {
            below = Tint::new(theme().accent, 0.4).over(plain);
        }
        if solid_cursor {
            (color, below) = (plain, theme().text);
        }
        if below != plain {
            self.fill(at, below);
        }
        if flags.contains(Flags::HIDDEN) {
            return;
        }
        if flags.intersects(Flags::ALL_UNDERLINES) {
            let color = cell
                .underline_color()
                .map_or(color, |color| resolve(color, colors));
            self.stroke(at, false, color);
        }
        if flags.contains(Flags::STRIKEOUT) {
            self.stroke(at, true, color);
        }
        // The second half of a wide character holds a space.
        let marks = cell.zerowidth();
        if matches!(cell.c, ' ' | '\t' | '\0') && marks.is_none() {
            return;
        }
        self.letters.push(Letter {
            at,
            character: cell.c,
            marks: marks.map(|marks| marks.iter().collect::<String>().into_boxed_str()),
            bold: flags.contains(Flags::BOLD),
            italic: flags.contains(Flags::ITALIC),
            color,
        });
    }

    fn fill(&mut self, at: Area, color: Rgb) {
        if let Some((last, last_color)) = self.fills.last_mut()
            && *last_color == color
            && joins(last, at)
        {
            return;
        }
        self.fills.push((at, color));
    }

    fn stroke(&mut self, at: Area, through: bool, color: Rgb) {
        if let Some(last) = self.strokes.last_mut()
            && (last.through, last.color) == (through, color)
            && joins(&mut last.at, at)
        {
            return;
        }
        self.strokes.push(Stroke { at, through, color });
    }
}

/// Makes `last` longer when `next` follows it. The second half of a wide character is already
/// in it.
fn joins(last: &mut Area, next: Area) -> bool {
    let end = last.column + last.width;
    if last.row != next.row || next.column > end {
        return false;
    }
    last.width = last.width.max(next.column + next.width - last.column);
    true
}

fn resolve(color: Color, colors: &Colors) -> Rgb {
    let index = match color {
        Color::Spec(VteRgb { r, g, b }) => return Rgb::new(r, g, b),
        Color::Indexed(index) => usize::from(index),
        Color::Named(name) => name as usize,
    };
    // A program can change what a number stands for.
    match colors[index] {
        Some(VteRgb { r, g, b }) => Rgb::new(r, g, b),
        None => numbered(index),
    }
}

/// The colour for one of the emulator's numbers: 256 colours and then the ones with a role.
fn numbered(index: usize) -> Rgb {
    const BACKGROUND: usize = NamedColor::Background as usize;
    const DIM_FIRST: usize = NamedColor::DimBlack as usize;
    const DIM_LAST: usize = NamedColor::DimWhite as usize;
    const DIM_TEXT: usize = NamedColor::DimForeground as usize;
    let dim = |color: Rgb| Tint::new(color, 0.66).over(theme().sunk);
    match index {
        0..=255 => terminal_color(index as u8),
        BACKGROUND => theme().sunk,
        DIM_FIRST..=DIM_LAST => dim(terminal_color((index - DIM_FIRST) as u8)),
        DIM_TEXT => dim(theme().text),
        _ => theme().text,
    }
}
