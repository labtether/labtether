//! The connection to the system's text input, including input methods that compose text.
//! The system counts in UTF-16 units; the field counts in bytes.

use std::ops::Range;

use gpui::{Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window, point};

use super::{MASK, TextInput};

fn bytes_from_utf16(text: &str, offset: usize) -> usize {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        if units >= offset {
            return index;
        }
        units += ch.len_utf16();
    }
    text.len()
}

fn utf16_from_bytes(text: &str, offset: usize) -> usize {
    text[..offset].encode_utf16().count()
}

impl TextInput {
    fn byte_range(&self, range: &Range<usize>) -> Range<usize> {
        bytes_from_utf16(&self.content, range.start)..bytes_from_utf16(&self.content, range.end)
    }

    fn utf16_range(&self, range: &Range<usize>) -> Range<usize> {
        utf16_from_bytes(&self.content, range.start)..utf16_from_bytes(&self.content, range.end)
    }

    fn x_for(&self, offset: usize, bounds: &Bounds<Pixels>) -> Option<Pixels> {
        let line = self.last_layout.as_ref()?;
        Some(bounds.left() + line.x_for_index(self.display_offset(offset)) - self.scroll_x)
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.byte_range(&range_utf16);
        let actual = self.utf16_range(&range);
        let text = if self.masked {
            // The system may show or learn what it reads, so a secret stays a row of dots.
            std::iter::repeat_n(MASK, actual.len()).collect()
        } else {
            self.content[range].to_owned()
        };
        actual_range.replace(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.utf16_range(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.byte_range(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.utf16_range(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|range| self.byte_range(&range));
        self.replace(range, new_text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .map(|range| self.byte_range(&range))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        self.content.replace_range(range.clone(), new_text);
        let start = range.start;
        self.marked_range = (!new_text.is_empty()).then(|| start..start + new_text.len());
        self.selected_range = match new_selected_range_utf16 {
            Some(selected) => {
                start + bytes_from_utf16(new_text, selected.start)
                    ..start + bytes_from_utf16(new_text, selected.end)
            }
            None => start + new_text.len()..start + new_text.len(),
        };
        self.selection_reversed = false;
        self.text_changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if let Some(area) = &self.area {
            return self.area_bounds(area, &self.byte_range(&range_utf16), &bounds);
        }
        if self.last_layout.as_ref()?.text != self.display_text() {
            return None;
        }
        let range = self.byte_range(&range_utf16);
        Some(Bounds::from_corners(
            point(self.x_for(range.start, &bounds)?, bounds.top()),
            point(self.x_for(range.end, &bounds)?, bounds.bottom()),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.last_bounds?;
        Some(utf16_from_bytes(
            &self.content,
            self.index_for_position(point),
        ))
    }
}
