//! A text field: typing, input methods, selection, clipboard, a masked mode for secrets, and
//! a focus ring. It has one line, or several with [`TextInput::lines`].
//!
//! Create one entity per field with `cx.new(|cx| TextInput::new("hub-address", cx))`, keep it
//! in the view that owns it, and listen with `cx.subscribe`. Enter and Escape are left to the
//! view around the field.

mod area;
mod area_element;
mod edit;
mod element;
mod ime;

use std::ops::Range;

use gpui::{
    App, Bounds, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, Role,
    ShapedLine, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};

pub use edit::{bind_text_input_keys, select_focused_text};

use crate::buttons::named;
use crate::color::solid;
use crate::icons::{Icon, icon};
use crate::text::TextStyles;
use crate::tokens::theme;
use area::Area;
use area_element::AreaElement;
use element::TextElement;

const MASK: char = '\u{2022}';

/// What a field tells its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextInputEvent {
    /// The person changed the text. Not sent for [`TextInput::set_text`].
    Changed,
}

pub struct TextInput {
    id: SharedString,
    label: SharedString,
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    masked: bool,
    mono: bool,
    leading: Option<Icon>,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    /// How far long text is moved left so that the caret stays in view.
    scroll_x: Pixels,
    is_selecting: bool,
    /// `None` for a field with one line.
    area: Option<Area>,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl TextInput {
    /// `label` names the field for screen readers.
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
            content: String::new(),
            placeholder: SharedString::default(),
            masked: false,
            mono: false,
            leading: None,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_x: px(0.0),
            is_selecting: false,
            area: None,
        }
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Gives the field another name and example, for a form in which a choice changes them.
    pub fn rename(
        &mut self,
        label: &'static str,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.label.as_ref() != label || self.placeholder.as_ref() != placeholder {
            self.label = label.into();
            self.placeholder = placeholder.into();
            cx.notify();
        }
    }

    /// Shows dots instead of the text and keeps the text out of the clipboard.
    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    /// Takes several lines of code, `rows` of them in view. Enter starts a new line.
    pub fn lines(mut self, rows: usize) -> Self {
        self.area = Some(Area::new(rows));
        self.mono()
    }

    /// Shows the number of each line of a field with several, because errors name them.
    pub fn numbered(mut self) -> Self {
        if let Some(area) = &mut self.area {
            area.numbered = true;
        }
        self
    }

    pub fn leading(mut self, icon: Icon) -> Self {
        self.leading = Some(icon);
        self
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Replaces the text and puts the caret at its end, or at the start of several lines.
    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.content = text.into();
        let caret = match &mut self.area {
            Some(area) => {
                area.caret_moved();
                0
            }
            None => self.content.len(),
        };
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_layout = None;
        self.scroll_x = px(0.0);
        self.is_selecting = false;
        cx.notify();
    }

    /// Puts the keyboard in the field, with all of its text selected when it is one line.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.area.is_none() {
            self.selected_range = 0..self.content.len();
            self.selection_reversed = false;
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The row or panel around the field must not take the keyboard back.
        cx.stop_propagation();
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();
        let index = self.index_for_position(event.position);
        match event.click_count {
            1 => {
                self.is_selecting = true;
                if event.modifiers.shift {
                    self.select_to(index, window, cx);
                } else {
                    self.move_to(index, window, cx);
                }
            }
            2 => {
                let word = self.word_at(index);
                self.move_to(word.start, window, cx);
                self.select_to(word.end, window, cx);
            }
            _ => {
                self.move_to(self.line_start(), window, cx);
                self.select_to(self.line_end(), window, cx);
            }
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_position(event.position), window, cx);
        }
    }

    /// The text as drawn.
    fn display_text(&self) -> SharedString {
        if self.masked {
            self.content
                .chars()
                .map(|_| MASK)
                .collect::<String>()
                .into()
        } else {
            self.content.clone().into()
        }
    }

    /// Position in [`Self::display_text`] for a position in the text.
    fn display_offset(&self, offset: usize) -> usize {
        if self.masked {
            self.content[..offset].chars().count() * MASK.len_utf8()
        } else {
            offset
        }
    }

    fn offset_from_display(&self, display: usize) -> usize {
        if self.masked {
            self.content
                .char_indices()
                .nth(display / MASK.len_utf8())
                .map_or(self.content.len(), |(index, _)| index)
        } else {
            display.min(self.content.len())
        }
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let focused = self.focus_handle.is_focused(window);
        let line = if focused {
            theme.accent
        } else {
            theme.field_line
        };
        let role = match (self.masked, &self.area) {
            (true, _) => Role::PasswordInput,
            (false, Some(_)) => Role::MultilineTextInput,
            (false, None) => Role::TextInput,
        };
        let context = if self.area.is_some() {
            area::CONTEXT
        } else {
            edit::CONTEXT
        };
        let field = named(self.id.clone())
            .role(role)
            .aria_label(self.label.clone())
            .aria_placeholder(self.placeholder.clone())
            .key_context(context)
            .track_focus(&self.focus_handle)
            .cursor_text()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .min_h(px(32.0))
            .px(px(11.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(solid(line))
            .bg(solid(theme.sunk))
            .text_body()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .when_some(self.leading, |field, shape| {
                field.child(icon(shape, 16.0, solid(theme.text3)))
            });
        let field = edit::on_edit_actions(field, cx);
        if self.area.is_some() {
            let text = div().flex_1().min_w(px(0.0)).text_mono();
            return area::on_area_actions(field, cx)
                .py(px(8.0))
                .child(text.child(AreaElement::new(cx.entity())));
        }
        let text = div().flex_1().min_w(px(0.0));
        let text = if self.mono {
            text.text_mono().line_height(px(20.0))
        } else {
            text
        };
        field.child(text.child(TextElement::new(cx.entity())))
    }
}
