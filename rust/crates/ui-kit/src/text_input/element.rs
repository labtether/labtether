//! Draws the text, the selection and the caret, and keeps the caret in view.

use gpui::{
    App, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity, GlobalElementId,
    InspectorElementId, LayoutId, PaintQuad, Pixels, ShapedLine, Style, TextAlign, TextRun,
    UnderlineStyle, Window, fill, point, px, relative, size,
};

use super::TextInput;
use crate::color::solid;
use crate::tokens::theme;

const CARET_WIDTH: Pixels = px(1.5);

pub(super) struct TextElement {
    input: Entity<TextInput>,
}

impl TextElement {
    pub(super) fn new(input: Entity<TextInput>) -> Self {
        Self { input }
    }
}

pub(super) struct Drawn {
    line: ShapedLine,
    caret: PaintQuad,
    selection: Option<PaintQuad>,
    scroll_x: Pixels,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<Drawn>;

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
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = window.line_height().into();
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
    ) -> Option<Drawn> {
        let input = self.input.read(cx);
        let style = window.text_style();
        let (text, color) = if input.content.is_empty() {
            (input.placeholder.clone(), solid(theme().text3))
        } else {
            (input.display_text(), solid(theme().text))
        };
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
        let runs: Vec<TextRun> = match &input.marked_range {
            Some(marked) => {
                let start = input.display_offset(marked.start);
                let end = input.display_offset(marked.end);
                [
                    run(start, false),
                    run(end - start, true),
                    run(text.len() - end, false),
                ]
                .into_iter()
                .filter(|run| run.len > 0)
                .collect()
            }
            None => vec![run(text.len(), false)],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(text, font_size, &runs, None);

        let x_for = |offset: usize| line.x_for_index(input.display_offset(offset));
        let caret_x = x_for(input.caret());
        let room = (bounds.size.width - CARET_WIDTH).max(px(0.0));
        let furthest = (line.width() - room).max(px(0.0));
        let scroll_x = if input.content.is_empty() {
            px(0.0)
        } else {
            input
                .scroll_x
                .max(caret_x - room)
                .min(caret_x)
                .min(furthest)
                .max(px(0.0))
        };

        let left = bounds.left() - scroll_x;
        let selection = (!input.selected_range.is_empty()).then(|| {
            fill(
                Bounds::from_corners(
                    point(left + x_for(input.selected_range.start), bounds.top()),
                    point(left + x_for(input.selected_range.end), bounds.bottom()),
                ),
                solid(theme().accent).opacity(0.4),
            )
        });
        let caret = fill(
            Bounds::new(
                point(left + caret_x, bounds.top() + px(1.0)),
                size(CARET_WIDTH, bounds.size.height - px(2.0)),
            ),
            solid(theme().text),
        );
        Some(Drawn {
            line,
            caret,
            selection,
            scroll_x,
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        drawn: &mut Option<Drawn>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(drawn) = drawn.take() else {
            return;
        };
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let focused = focus_handle.is_focused(window);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if focused && let Some(selection) = drawn.selection {
                window.paint_quad(selection);
            } else if focused {
                window.paint_quad(drawn.caret);
            }
            let origin = point(bounds.left() - drawn.scroll_x, bounds.top());
            // A line that cannot be drawn leaves the field empty; the text itself is kept.
            let _ = drawn.line.paint(
                origin,
                window.line_height(),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        });
        self.input.update(cx, |input, _| {
            input.last_layout = Some(drawn.line);
            input.last_bounds = Some(bounds);
            input.scroll_x = drawn.scroll_x;
        });
    }
}
