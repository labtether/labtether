//! Draws a field with several lines. Only the lines in view are shaped.

use gpui::{
    App, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, PaintQuad, Pixels, ShapedLine, SharedString, Style,
    TextAlign, TextRun, UnderlineStyle, Window, fill, point, px, relative, size,
};

use super::TextInput;
use super::area::{LINE, line_starts};
use crate::color::solid;
use crate::tokens::theme;

const CARET_WIDTH: Pixels = px(1.5);
/// Shown behind the end of a line when its line break is selected, too.
const BREAK_WIDTH: Pixels = px(5.0);
const NUMBER_GAP: Pixels = px(12.0);

pub(super) struct AreaElement {
    input: Entity<TextInput>,
}

impl AreaElement {
    pub(super) fn new(input: Entity<TextInput>) -> Self {
        Self { input }
    }
}

pub(super) struct DrawnArea {
    text: Bounds<Pixels>,
    lines: Vec<(usize, ShapedLine)>,
    numbers: Vec<(usize, ShapedLine)>,
    selection: Vec<PaintQuad>,
    caret: PaintQuad,
    scroll_x: Pixels,
    scroll_y: Pixels,
}

impl IntoElement for AreaElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for AreaElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<DrawnArea>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let area = self.input.read(cx).area.as_ref();
        let rows = area.map_or(1, |area| area.rows);
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = (LINE * rows as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<DrawnArea> {
        let input = self.input.read(cx);
        let area = input.area.as_ref()?;
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let shape = |text: String, color, composing: Option<std::ops::Range<usize>>| {
            let run = |len: usize, composing: bool| TextRun {
                len,
                font: style.font(),
                color,
                background_color: None,
                underline: composing.then_some(UnderlineStyle {
                    color: Some(color),
                    thickness: px(1.0),
                    wavy: false,
                }),
                strikethrough: None,
            };
            let marked = composing.unwrap_or(0..0);
            let runs: Vec<TextRun> = [
                run(marked.start, false),
                run(marked.len(), true),
                run(text.len() - marked.end, false),
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect();
            let text = SharedString::from(text);
            window
                .text_system()
                .shape_line(text, font_size, &runs, None)
        };
        let is_empty = input.content.is_empty();
        let (content, color) = if is_empty {
            (input.placeholder.as_ref(), solid(theme().text3))
        } else {
            (input.content.as_str(), solid(theme().text))
        };
        let starts: Vec<usize> = line_starts(content).collect();
        let line_at = |number: usize| {
            let end = starts
                .get(number + 1)
                .map_or(content.len(), |next| next - 1);
            starts[number]..end
        };

        // Up and down.
        let caret = input.caret();
        let caret_line = if is_empty {
            0
        } else {
            starts.partition_point(|&start| start <= caret) - 1
        };
        let height = bounds.size.height;
        let caret_top = LINE * caret_line as f32;
        let mut scroll_y = area.scroll_y;
        if area.follow {
            scroll_y = scroll_y.max(caret_top + LINE - height).min(caret_top);
        }
        let furthest = (LINE * starts.len() as f32 - height).max(px(0.0));
        let scroll_y = scroll_y.min(furthest).max(px(0.0));
        let first = (scroll_y / LINE) as usize;
        let after_last = (((scroll_y + height) / LINE).ceil() as usize).min(starts.len());

        let numbers: Vec<_> = if area.numbered {
            let number = |line: usize| {
                (
                    line,
                    shape((line + 1).to_string(), solid(theme().text3), None),
                )
            };
            (first..after_last).map(number).collect()
        } else {
            Vec::new()
        };
        let widest = numbers.iter().map(|(_, line)| line.width()).max();
        let gutter = widest.map_or(px(0.0), |width| width.max(px(14.0)) + NUMBER_GAP);
        let text = Bounds::from_corners(
            point(bounds.left() + gutter, bounds.top()),
            bounds.bottom_right(),
        );

        let lines: Vec<(usize, ShapedLine)> = (first..after_last)
            .map(|number| {
                let line = line_at(number);
                let marked = input.marked_range.as_ref().filter(|marked| {
                    !is_empty && marked.start >= line.start && marked.end <= line.end
                });
                let marked = marked.map(|it| it.start - line.start..it.end - line.start);
                // A tab is one byte, like the space drawn for it, so all places stay the same.
                let words = content[line].replace('\t', " ");
                (number, shape(words, color, marked))
            })
            .collect();

        // Left and right.
        let shaped = |number: usize| {
            let found = lines.iter().find(|(drawn, _)| *drawn == number);
            found.map(|(_, line)| line)
        };
        let caret_x = match shaped(caret_line) {
            Some(line) if !is_empty => line.x_for_index(caret - starts[caret_line]),
            _ => px(0.0),
        };
        let room = (text.size.width - CARET_WIDTH).max(px(0.0));
        let mut scroll_x = input.scroll_x;
        if area.follow {
            scroll_x = scroll_x.max(caret_x - room).min(caret_x);
        }
        let widest = lines.iter().map(|(_, line)| line.width()).max();
        let furthest = (widest.unwrap_or_default() - room).max(px(0.0));
        let scroll_x = scroll_x.min(furthest).max(px(0.0));

        let left = text.left() - scroll_x;
        let top = |number: usize| text.top() + LINE * number as f32 - scroll_y;
        let selected = &input.selected_range;
        let selection = lines.iter().filter_map(|(number, shaped)| {
            let line = line_at(*number);
            if is_empty || selected.end <= line.start || selected.start > line.end {
                return None;
            }
            let from = shaped.x_for_index(selected.start.max(line.start) - line.start);
            let mut to = shaped.x_for_index(selected.end.min(line.end) - line.start);
            if selected.end > line.end {
                to += BREAK_WIDTH;
            }
            let area = Bounds::from_corners(
                point(left + from, top(*number)),
                point(left + to, top(*number) + LINE),
            );
            Some(fill(area, solid(theme().accent).opacity(0.4)))
        });
        let selection = selection.collect();
        let caret = fill(
            Bounds::new(
                point(left + caret_x, top(caret_line) + px(1.0)),
                size(CARET_WIDTH, LINE - px(2.0)),
            ),
            solid(theme().text),
        );
        Some(DrawnArea {
            text,
            lines,
            numbers,
            selection,
            caret,
            scroll_x,
            scroll_y,
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        drawn: &mut Option<DrawnArea>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(drawn) = drawn.take() else {
            return;
        };
        let focus_handle = self.input.read(cx).focus_handle.clone();
        let nothing_selected = self.input.read(cx).selected_range.is_empty();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(drawn.text, self.input.clone()),
            cx,
        );
        let focused = focus_handle.is_focused(window);
        let top = |number: usize| drawn.text.top() + LINE * number as f32 - drawn.scroll_y;
        // A line that cannot be drawn stays empty; the text itself is kept.
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (number, line) in &drawn.numbers {
                let right = drawn.text.left() - NUMBER_GAP - line.width();
                let origin = point(right, top(*number));
                let _ = line.paint(origin, LINE, TextAlign::Left, None, window, cx);
            }
        });
        let mask = ContentMask { bounds: drawn.text };
        window.with_content_mask(Some(mask), |window| {
            if focused {
                for selection in drawn.selection {
                    window.paint_quad(selection);
                }
                if nothing_selected {
                    window.paint_quad(drawn.caret);
                }
            }
            for (number, line) in &drawn.lines {
                let origin = point(drawn.text.left() - drawn.scroll_x, top(*number));
                let _ = line.paint(origin, LINE, TextAlign::Left, None, window, cx);
            }
        });
        self.input.update(cx, |input, _| {
            input.last_bounds = Some(drawn.text);
            input.scroll_x = drawn.scroll_x;
            if let Some(area) = &mut input.area {
                area.drawn = drawn.lines;
                area.scroll_y = drawn.scroll_y;
                area.follow = false;
            }
        });
    }
}
