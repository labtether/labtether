//! Caret movement, selection, deletion and clipboard.

use std::ops::Range;

use gpui::{
    App, ClipboardItem, Context, Div, InteractiveElement, KeyBinding, Pixels, Point, Stateful,
    Window, actions,
};
use unicode_segmentation::UnicodeSegmentation;

use super::TextInput;
use super::area::several_lines;

pub(super) const CONTEXT: &str = "LtTextInput";

actions!(
    labtether_text_input,
    [
        Backspace,
        BackspaceWord,
        Delete,
        DeleteWord,
        Left,
        Right,
        WordLeft,
        WordRight,
        Home,
        End,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectHome,
        SelectEnd,
        SelectAll,
        Arrive,
        Cut,
        Copy,
        Paste,
        ShowCharacterPalette,
    ]
);

/// Selects the text of the field that has the keyboard, as Tab does everywhere. Several lines
/// stay as they are: typing would replace them all.
pub fn select_focused_text(window: &mut Window, cx: &mut App) {
    window.dispatch_action(Box::new(Arrive), cx);
}

/// Binds the editing keys. Call once when the app starts. The keys work only while a field
/// has the keyboard.
pub fn bind_text_input_keys(cx: &mut App) {
    super::area::bind_keys(cx);
    let context = Some("LtTextInput || LtTextArea");
    // `KeyBinding::new` does not take GPUI's `secondary-` prefix.
    let mac = cx.platform_info().is_mac();
    let keys = |on_mac: &'static str, elsewhere: &'static str| if mac { on_mac } else { elsewhere };
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("shift-backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("shift-home", SelectHome, context),
        KeyBinding::new("shift-end", SelectEnd, context),
        KeyBinding::new(keys("cmd-a", "ctrl-a"), SelectAll, context),
        KeyBinding::new(keys("cmd-c", "ctrl-c"), Copy, context),
        KeyBinding::new(keys("cmd-x", "ctrl-x"), Cut, context),
        KeyBinding::new(keys("alt-left", "ctrl-left"), WordLeft, context),
        KeyBinding::new(keys("alt-right", "ctrl-right"), WordRight, context),
        KeyBinding::new(
            keys("alt-shift-left", "ctrl-shift-left"),
            SelectWordLeft,
            context,
        ),
        KeyBinding::new(
            keys("alt-shift-right", "ctrl-shift-right"),
            SelectWordRight,
            context,
        ),
        KeyBinding::new(
            keys("alt-backspace", "ctrl-backspace"),
            BackspaceWord,
            context,
        ),
        KeyBinding::new(keys("alt-delete", "ctrl-delete"), DeleteWord, context),
    ]);
    // A browser hands the clipboard to the page only when it does the pasting itself.
    if !cfg!(target_family = "wasm") {
        cx.bind_keys([KeyBinding::new(keys("cmd-v", "ctrl-v"), Paste, context)]);
    }
    if mac {
        cx.bind_keys([
            KeyBinding::new("cmd-left", Home, context),
            KeyBinding::new("cmd-right", End, context),
            KeyBinding::new("cmd-shift-left", SelectHome, context),
            KeyBinding::new("cmd-shift-right", SelectEnd, context),
            KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, context),
        ]);
    }
}

pub(super) fn on_edit_actions(field: Stateful<Div>, cx: &mut Context<TextInput>) -> Stateful<Div> {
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
        Backspace => |input, window, cx| input.erase(input.previous_char(input.caret()), window, cx),
        Delete => |input, window, cx| input.erase(input.next_char(input.caret()), window, cx),
        BackspaceWord => |input, window, cx| {
            input.erase(input.previous_word(input.caret()), window, cx)
        },
        DeleteWord => |input, window, cx| input.erase(input.next_word(input.caret()), window, cx),
        Left => |input, window, cx| {
            let to = if input.selected_range.is_empty() {
                input.previous_char(input.caret())
            } else {
                input.selected_range.start
            };
            input.move_to(to, window, cx)
        },
        Right => |input, window, cx| {
            let to = if input.selected_range.is_empty() {
                input.next_char(input.caret())
            } else {
                input.selected_range.end
            };
            input.move_to(to, window, cx)
        },
        WordLeft => |input, window, cx| input.move_to(input.previous_word(input.caret()), window, cx),
        WordRight => |input, window, cx| input.move_to(input.next_word(input.caret()), window, cx),
        Home => |input, window, cx| input.move_to(input.line_start(), window, cx),
        End => |input, window, cx| input.move_to(input.line_end(), window, cx),
        SelectLeft => |input, window, cx| {
            input.select_to(input.previous_char(input.caret()), window, cx)
        },
        SelectRight => |input, window, cx| input.select_to(input.next_char(input.caret()), window, cx),
        SelectWordLeft => |input, window, cx| {
            input.select_to(input.previous_word(input.caret()), window, cx)
        },
        SelectWordRight => |input, window, cx| {
            input.select_to(input.next_word(input.caret()), window, cx)
        },
        SelectHome => |input, window, cx| input.select_to(input.line_start(), window, cx),
        SelectEnd => |input, window, cx| input.select_to(input.line_end(), window, cx),
        SelectAll => |input, window, cx| input.select_everything(window, cx),
        Arrive => |input, window, cx| {
            if input.area.is_none() {
                input.select_everything(window, cx);
            }
        },
        Copy => |input, _, cx| input.copy_selection(cx),
        Cut => |input, window, cx| {
            if !input.masked && !input.selected_range.is_empty() {
                input.copy_selection(cx);
                input.replace(None, "", window, cx);
            }
        },
        Paste => |input, window, cx| {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                input.replace(None, &text, window, cx);
            }
        },
        ShowCharacterPalette => |_, window, _| window.show_character_palette(),
    )
}

/// Text for one line: line breaks inside it become spaces and other control characters go.
fn single_line(text: &str) -> String {
    text.trim_end_matches(['\r', '\n'])
        .replace("\r\n", " ")
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\t') {
                ' '
            } else {
                c
            }
        })
        .filter(|c| !c.is_control())
        .collect()
}

impl TextInput {
    pub(super) fn caret(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn select_everything(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn caret_moved(&mut self) {
        if let Some(area) = &mut self.area {
            area.caret_moved();
        }
    }

    pub(super) fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.caret_moved();
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.caret_moved();
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    /// Replaces a range, the text an input method is composing, or the selection.
    pub(super) fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = match self.area {
            Some(_) => several_lines(text),
            None => single_line(text),
        };
        let range = range
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        self.content.replace_range(range.clone(), &text);
        let caret = range.start + text.len();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.text_changed(window, cx);
    }

    pub(super) fn text_changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.caret_moved();
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(super::TextInputEvent::Changed);
        cx.notify();
    }

    /// Deletes the selection, or the text between the caret and `to` when nothing is selected.
    fn erase(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(to, window, cx);
        }
        if !self.selected_range.is_empty() {
            self.replace(Some(self.selected_range.clone()), "", window, cx);
        }
    }

    fn copy_selection(&self, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            let text = self.content[self.selected_range.clone()].to_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub(super) fn index_for_position(&self, position: Point<Pixels>) -> usize {
        if let Some(area) = &self.area {
            return self.area_index(area, position);
        }
        let (Some(bounds), Some(line)) = (self.last_bounds, self.last_layout.as_ref()) else {
            return self.content.len();
        };
        if self.content.is_empty() {
            return 0;
        }
        let x = position.x - bounds.left() + self.scroll_x;
        self.offset_from_display(line.closest_index_for_x(x))
    }

    fn previous_char(&self, offset: usize) -> usize {
        self.content[..offset]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next_char(&self, offset: usize) -> usize {
        self.content[offset..]
            .graphemes(true)
            .next()
            .map_or(offset, |grapheme| offset + grapheme.len())
    }

    /// Start of the word before `offset`. A masked field does not reveal where words end.
    fn previous_word(&self, offset: usize) -> usize {
        if self.masked {
            return 0;
        }
        self.content[..offset]
            .unicode_word_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next_word(&self, offset: usize) -> usize {
        if self.masked {
            return self.content.len();
        }
        self.content[offset..]
            .unicode_word_indices()
            .next()
            .map_or(self.content.len(), |(index, word)| {
                offset + index + word.len()
            })
    }

    pub(super) fn word_at(&self, offset: usize) -> Range<usize> {
        if self.masked {
            return 0..self.content.len();
        }
        self.content
            .split_word_bound_indices()
            .map(|(start, word)| start..start + word.len())
            .find(|word| offset < word.end)
            .unwrap_or(offset..offset)
    }
}
