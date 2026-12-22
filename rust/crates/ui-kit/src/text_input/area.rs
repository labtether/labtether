//! Several lines of text, such as a Compose file. Lines do not wrap; long ones scroll sideways,
//! so the indentation stays visible.

use std::ops::Range;

use gpui::{
    App, Bounds, Context, Div, InteractiveElement, KeyBinding, Pixels, Point, ScrollWheelEvent,
    ShapedLine, Stateful, Window, actions, point, px,
};
use unicode_segmentation::UnicodeSegmentation;

use super::TextInput;

pub(super) const CONTEXT: &str = "LtTextArea";
/// Height of a line of code.
pub(super) const LINE: Pixels = px(18.0);
const PAGE: usize = 10;

actions!(
    labtether_text_area,
    [
        NewLine,
        Up,
        Down,
        PageUp,
        PageDown,
        TextStart,
        TextEnd,
        SelectUp,
        SelectDown,
        SelectTextStart,
        SelectTextEnd,
    ]
);

/// What a field with several lines knows on top of the others.
pub(super) struct Area {
    /// How many lines the field is high.
    pub rows: usize,
    pub numbered: bool,
    /// How far the text is moved up.
    pub scroll_y: Pixels,
    /// The caret moved, so it has to come into view.
    pub follow: bool,
    /// The column that Up and Down aim for in lines of different length.
    column: Option<usize>,
    /// The lines in view as they were drawn, with their numbers.
    pub drawn: Vec<(usize, ShapedLine)>,
}

impl Area {
    pub(super) fn new(rows: usize) -> Self {
        Self {
            rows,
            numbered: false,
            scroll_y: px(0.0),
            follow: false,
            column: None,
            drawn: Vec::new(),
        }
    }

    pub(super) fn caret_moved(&mut self) {
        self.follow = true;
        self.column = None;
    }
}

pub(super) fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    let mac = cfg!(target_os = "macos");
    let keys = |on_mac: &'static str, elsewhere: &'static str| if mac { on_mac } else { elsewhere };
    cx.bind_keys([
        KeyBinding::new("enter", NewLine, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("shift-up", SelectUp, context),
        KeyBinding::new("shift-down", SelectDown, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new(keys("cmd-up", "ctrl-home"), TextStart, context),
        KeyBinding::new(keys("cmd-down", "ctrl-end"), TextEnd, context),
        KeyBinding::new(
            keys("cmd-shift-up", "ctrl-shift-home"),
            SelectTextStart,
            context,
        ),
        KeyBinding::new(
            keys("cmd-shift-down", "ctrl-shift-end"),
            SelectTextEnd,
            context,
        ),
    ]);
}

pub(super) fn on_area_actions(field: Stateful<Div>, cx: &mut Context<TextInput>) -> Stateful<Div> {
    macro_rules! on {
        ($field:expr, $($action:ident => $run:expr),+ $(,)?) => {
            $field$(.on_action(cx.listener(
                |input: &mut TextInput, _: &$action, window, cx| {
                    let run: fn(&mut TextInput, &mut Window, &mut Context<TextInput>) = $run;
                    run(input, window, cx);
                },
            )))+
        };
    }
    on!(field,
        NewLine => |input, window, cx| {
            let text = format!("\n{}", input.indentation());
            input.replace(None, &text, window, cx);
        },
        Up => |input, window, cx| input.move_lines(false, 1, false, window, cx),
        Down => |input, window, cx| input.move_lines(true, 1, false, window, cx),
        SelectUp => |input, window, cx| input.move_lines(false, 1, true, window, cx),
        SelectDown => |input, window, cx| input.move_lines(true, 1, true, window, cx),
        PageUp => |input, window, cx| input.move_lines(false, PAGE, false, window, cx),
        PageDown => |input, window, cx| input.move_lines(true, PAGE, false, window, cx),
        TextStart => |input, window, cx| input.move_to(0, window, cx),
        TextEnd => |input, window, cx| input.move_to(input.content.len(), window, cx),
        SelectTextStart => |input, window, cx| input.select_to(0, window, cx),
        SelectTextEnd => |input, window, cx| input.select_to(input.content.len(), window, cx),
    )
    .on_scroll_wheel(cx.listener(TextInput::on_wheel))
}

/// The line around `offset`, without its line break.
fn line_around(text: &str, offset: usize) -> Range<usize> {
    let start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    let end = text[offset..]
        .find('\n')
        .map_or(text.len(), |at| offset + at);
    start..end
}

/// The place `lines` further up or down, as close to `column` as that line allows.
fn place_after(text: &str, from: usize, down: bool, lines: usize, column: usize) -> usize {
    let mut line = line_around(text, from);
    for _ in 0..lines {
        if down {
            if line.end == text.len() {
                return text.len();
            }
            line = line_around(text, line.end + 1);
        } else {
            if line.start == 0 {
                return 0;
            }
            line = line_around(text, line.start - 1);
        }
    }
    let mut places = text[line.clone()].grapheme_indices(true);
    places
        .nth(column)
        .map_or(line.end, |(at, _)| line.start + at)
}

/// Text for several lines: every line break becomes `\n`, and control characters go.
pub(super) fn several_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .collect()
}

impl TextInput {
    /// Where Home goes: the start of the text, or of the line in a field with several.
    pub(super) fn line_start(&self) -> usize {
        match self.area {
            Some(_) => line_around(&self.content, self.caret()).start,
            None => 0,
        }
    }

    pub(super) fn line_end(&self) -> usize {
        match self.area {
            Some(_) => line_around(&self.content, self.caret()).end,
            None => self.content.len(),
        }
    }

    /// The spaces in front of the line that the caret is on, up to the caret.
    fn indentation(&self) -> &str {
        let start = self.line_start();
        let before = &self.content[start..self.selected_range.start.max(start)];
        let end = before.find(|c| c != ' ').unwrap_or(before.len());
        &before[..end]
    }

    fn move_lines(
        &mut self,
        down: bool,
        lines: usize,
        select: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let caret = self.caret();
        let known = self.area.as_ref().and_then(|area| area.column);
        let column = known.unwrap_or_else(|| {
            let start = line_around(&self.content, caret).start;
            self.content[start..caret].graphemes(true).count()
        });
        let to = place_after(&self.content, caret, down, lines, column);
        if select {
            self.select_to(to, window, cx);
        } else {
            self.move_to(to, window, cx);
        }
        if let Some(area) = &mut self.area {
            area.column = Some(column);
        }
    }

    fn on_wheel(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(area) = &mut self.area else {
            return;
        };
        cx.stop_propagation();
        let by = event.delta.pixel_delta(LINE);
        // Drawing keeps both within the text.
        area.scroll_y -= by.y;
        self.scroll_x -= by.x;
        area.follow = false;
        cx.notify();
    }

    /// The place in the text that is drawn at `position`.
    pub(super) fn area_index(&self, area: &Area, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.last_bounds else {
            return self.content.len();
        };
        let y = (position.y - bounds.top() + area.scroll_y).max(px(0.0));
        let number = (y / LINE) as usize;
        let mut starts = line_starts(&self.content);
        let Some(start) = starts.nth(number) else {
            return self.content.len();
        };
        let line = line_around(&self.content, start);
        let drawn = area.drawn.iter().find(|(drawn, _)| *drawn == number);
        let Some((_, shaped)) = drawn else {
            return line.end;
        };
        let x = position.x - bounds.left() + self.scroll_x;
        (line.start + shaped.closest_index_for_x(x)).min(line.end)
    }

    /// Where a range of one line is drawn.
    pub(super) fn area_bounds(
        &self,
        area: &Area,
        range: &Range<usize>,
        bounds: &Bounds<Pixels>,
    ) -> Option<Bounds<Pixels>> {
        let before = &self.content[..range.start];
        let number = before.matches('\n').count();
        let line = line_around(&self.content, range.start);
        let (_, shaped) = area.drawn.iter().find(|(drawn, _)| *drawn == number)?;
        let origin = self.last_bounds.unwrap_or(*bounds).origin;
        let top = origin.y + LINE * number as f32 - area.scroll_y;
        let x = |offset: usize| {
            origin.x + shaped.x_for_index(offset.min(line.end) - line.start) - self.scroll_x
        };
        Some(Bounds::from_corners(
            point(x(range.start), top),
            point(x(range.end.max(range.start)), top + LINE),
        ))
    }
}

pub(super) fn line_starts(text: &str) -> impl Iterator<Item = usize> {
    std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1))
}

#[cfg(test)]
mod tests {
    use super::{place_after, several_lines};

    /// Risk: Up and Down jump into the middle of a character, or lose the column behind a short
    /// line, and a person edits another line of a Compose file than they see.
    #[test]
    fn up_and_down_keep_the_column() {
        let text = "services:\n\n  wéb: 1\n";
        let at = |needle: &str| text.find(needle).unwrap();
        let start = at("vices");
        let web = place_after(text, start, true, 2, 3);
        assert_eq!(&text[web..], "éb: 1\n");
        assert_eq!(place_after(text, start, true, 1, 3), 10);
        assert_eq!(place_after(text, web, false, 2, 3), start);
        assert_eq!(place_after(text, web, false, 9, 3), 0);
        assert_eq!(place_after(text, web, true, 9, 3), text.len());
        assert_eq!(several_lines("a:\r\n\tb\u{7}\r"), "a:\n\tb\n");
    }
}
