//! A terminal on screen: keys, mouse, clipboard, and drawing when the shell wrote something.

use std::ops::Range;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use alacritty_terminal::term::TermMode;
use gpui::{
    Bounds, ClipboardItem, Context, EntityInputHandler, EventEmitter, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Render, Role, ScrollEvent, SharedString, Size,
    StatefulInteractiveElement, Styled, Task, UTF16Selection, Window, div, px,
};

use super::element::{GlyphCache, TerminalElement, room_for};
use super::keys::{self, Mouse};
use super::link::{INPUT_PIECE, Line, PHASE_CONNECTING, PHASE_ENDED, PHASE_OPEN, Shared};
use super::screen::{GridSize, Phase, Picture, SelectionType, Spot};
use super::{CopySelection, KEY_CONTEXT, PasteText, ScrollDown, ScrollUp};
use crate::keybindings::IN_BROWSER;

/// Output that keeps coming is drawn at most this often.
const DRAW_PAUSE: Duration = Duration::from_millis(8);
const MAX_PASTE: usize = 256 * 1024;

/// What a terminal tells the window around it.
pub(crate) enum TerminalNews {
    /// Something a person did could not be done.
    Refused(String),
}

/// Where the cells were drawn last.
#[derive(Debug, Clone, Copy)]
pub(super) struct Layout {
    pub bounds: Bounds<Pixels>,
    pub cell: Size<Pixels>,
}

impl Layout {
    /// The cell under a position. Outside of the terminal it is the nearest one.
    fn spot(&self, position: Point<Pixels>) -> Spot {
        let from = position - self.bounds.origin;
        let column = (from.x / self.cell.width).max(0.0);
        let row = (from.y / self.cell.height).max(0.0);
        // A float that is too large for the target becomes its largest value.
        Spot {
            column: column as u16,
            row: row as u16,
            right_half: column.fract() >= 0.5,
        }
    }

    fn holds(&self, position: Point<Pixels>) -> bool {
        self.bounds.contains(&position)
    }
}

pub(crate) struct TerminalView {
    id: SharedString,
    label: SharedString,
    pub(super) focus: FocusHandle,
    pub(super) shared: Arc<Shared>,
    line: Weak<Line>,
    pub(super) layout: Option<Layout>,
    pub(super) picture: Picture,
    pub(super) glyphs: GlyphCache,
    /// What an input method is still composing.
    pub(super) composing: String,
    selecting: bool,
    /// The button a program was told about, and the cell the mouse was in then.
    held: Option<u8>,
    last_spot: Option<Spot>,
    /// A part of a line that the wheel moved.
    wheel: f32,
    _drawing: Task<()>,
}

impl EventEmitter<TerminalNews> for TerminalView {}

impl TerminalView {
    pub fn new(
        id: String,
        label: String,
        line: Weak<Line>,
        shared: Arc<Shared>,
        cx: &mut Context<Self>,
    ) -> Self {
        let news = Arc::clone(&shared);
        let drawing = cx.spawn(async move |view, cx| {
            loop {
                news.changed.notified().await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
                cx.background_executor().timer(DRAW_PAUSE).await;
            }
        });
        Self {
            id: id.into(),
            label: label.into(),
            focus: cx.focus_handle(),
            shared,
            line,
            layout: None,
            picture: Picture::default(),
            glyphs: GlyphCache::default(),
            composing: String::new(),
            selecting: false,
            held: None,
            last_spot: None,
            wheel: 0.0,
            _drawing: drawing,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// Whether the Hub keeps what is on this screen.
    pub fn is_recorded(&self) -> bool {
        self.shared.is_recorded.load(Ordering::Acquire)
    }

    /// Nobody can type in a recording that is played.
    fn is_playback(&self) -> bool {
        self.line.strong_count() == 0
    }

    /// The room for a recording. It keeps the size that it had.
    pub fn recorded_size(&self, window: &Window) -> Size<Pixels> {
        room_for(self.shared.screen().size(), window)
    }

    pub fn is_ended(&self) -> bool {
        self.shared.phase_code() == PHASE_ENDED
    }

    pub fn phase(&self) -> Phase {
        match self.shared.phase_code() {
            PHASE_CONNECTING => Phase::Connecting,
            PHASE_OPEN => Phase::Open,
            _ => self.shared.screen().phase.clone(),
        }
    }

    /// The window has room for this many cells now.
    pub(super) fn fit(&mut self, layout: Layout, grid: GridSize) {
        self.layout = Some(layout);
        let Some(line) = self.line.upgrade() else {
            return;
        };
        let changed = line.size.send_if_modified(|size| {
            let changed = *size != grid;
            *size = grid;
            changed
        });
        if changed {
            self.shared.screen().resize(grid);
        }
    }

    fn mode(&self) -> TermMode {
        self.shared.screen().mode()
    }

    /// Sends what a person typed. A terminal that ended takes nothing.
    fn send(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let Some(line) = self.line.upgrade() else {
            return;
        };
        {
            let mut screen = self.shared.screen();
            if matches!(screen.phase, Phase::Ended { .. }) {
                return;
            }
            screen.clear_selection();
            screen.scroll_to_end();
        }
        let pieces = bytes.len().div_ceil(INPUT_PIECE);
        if pieces > line.input.capacity() {
            cx.emit(TerminalNews::Refused(
                "The device has not read what was typed before.".to_owned(),
            ));
            return;
        }
        for piece in bytes.chunks(INPUT_PIECE) {
            let _ = line.input.try_send(piece.to_vec());
        }
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // The input method takes the keys while it composes.
        if !self.composing.is_empty() {
            return;
        }
        // The browser pastes when nothing took the key.
        if IN_BROWSER && keys::is_paste(&event.keystroke) {
            return;
        }
        let on_mac = cx.platform_info().is_mac();
        let bytes = keys::encode(&event.keystroke, self.mode(), on_mac);
        if let Some(bytes) = bytes {
            cx.stop_propagation();
            self.send(bytes, cx);
        }
    }

    fn copy(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.shared.screen().selected_text();
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste_clipboard(&mut self, _: &PasteText, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, cx);
        }
    }

    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.len() > MAX_PASTE {
            cx.emit(TerminalNews::Refused(
                "Could not paste. The text is larger than 256 KB.".to_owned(),
            ));
        } else if !text.is_empty() {
            let bytes = keys::pasted(text, self.mode());
            self.send(bytes, cx);
        }
    }

    fn scroll_page(&mut self, up: bool, cx: &mut Context<Self>) {
        self.shared.screen().scroll_page(up);
        cx.notify();
    }

    fn spot(&self, position: Point<Pixels>) -> Option<Spot> {
        self.layout.map(|layout| layout.spot(position))
    }

    /// Tells the program about the mouse. Shift keeps the mouse for selecting text.
    fn report(
        &mut self,
        what: Mouse,
        position: Point<Pixels>,
        held: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let mode = self.mode();
        if self.is_playback() || held.shift || !mode.intersects(TermMode::MOUSE_MODE) {
            return false;
        }
        let Some(spot) = self.spot(position) else {
            return false;
        };
        if let Some(bytes) = keys::mouse(what, spot, held, mode) {
            self.send(bytes, cx);
        }
        true
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The page around the terminal must not take the keyboard back.
        cx.stop_propagation();
        window.focus(&self.focus, cx);
        let button = match event.button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            MouseButton::Navigate(_) => return,
        };
        if self.report(Mouse::Down(button), event.position, event.modifiers, cx) {
            self.held = Some(button);
            return;
        }
        let Some(spot) = self.spot(event.position) else {
            return;
        };
        if button != 0 {
            return;
        }
        let kind = match event.click_count {
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        self.selecting = true;
        let mut screen = self.shared.screen();
        if event.modifiers.shift && event.click_count <= 1 {
            screen.select_to(spot);
        } else {
            screen.select_from(kind, spot);
        }
        drop(screen);
        cx.notify();
    }

    /// Hears of every move in the window, so that a selection goes on outside of the terminal.
    pub(super) fn on_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(layout) = self.layout else {
            return;
        };
        if self.selecting {
            let below = event.position.y > layout.bounds.bottom();
            let mut screen = self.shared.screen();
            if event.position.y < layout.bounds.top() {
                screen.scroll(1);
            } else if below {
                screen.scroll(-1);
            }
            screen.select_to(layout.spot(event.position));
            drop(screen);
            cx.notify();
        } else if self.held.is_some() || layout.holds(event.position) {
            let spot = layout.spot(event.position);
            let is_new = self
                .last_spot
                .is_none_or(|last| (last.column, last.row) != (spot.column, spot.row));
            if is_new {
                self.last_spot = Some(spot);
                // Most programs do not ask for this, and then nothing is drawn.
                self.report(Mouse::Moved(self.held), event.position, event.modifiers, cx);
            }
        }
    }

    pub(super) fn on_mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        self.selecting = false;
        if let Some(button) = self.held.take() {
            self.report(Mouse::Up(button), event.position, event.modifiers, cx);
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        // The page around a recording scrolls, so that all of it can be seen.
        let Some(layout) = self.layout.filter(|_| !self.is_playback()) else {
            return;
        };
        cx.stop_propagation();
        let moved = event.delta.pixel_delta(layout.cell.height).y;
        self.wheel += moved / layout.cell.height;
        let lines = self.wheel.trunc() as i32;
        self.wheel -= lines as f32;
        if lines == 0 {
            return;
        }
        let (up, count) = (lines > 0, lines.unsigned_abs().min(100));
        let mode = self.mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            let button = if up { 64 } else { 65 };
            for _ in 0..count {
                self.report(Mouse::Down(button), event.position, event.modifiers, cx);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            // Programs such as `less` have no lines above the screen, but they know the arrows.
            let key = match (mode.contains(TermMode::APP_CURSOR), up) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1bOB",
                (false, true) => "\x1b[A",
                (false, false) => "\x1b[B",
            };
            self.send(key.repeat(count as usize).into_bytes(), cx);
        } else {
            self.shared.screen().scroll(lines);
            cx.notify();
        }
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = self.id.clone();
        div()
            .id(self.id.clone())
            .debug_selector(move || selector.to_string())
            .role(Role::Terminal)
            .aria_label(self.label.clone())
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .cursor_text()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste_clipboard))
            .on_action(cx.listener(|view, _: &ScrollUp, _, cx| view.scroll_page(true, cx)))
            .on_action(cx.listener(|view, _: &ScrollDown, _, cx| view.scroll_page(false, cx)))
            .on_any_mouse_down(cx.listener(Self::on_mouse_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(TerminalElement::new(cx.entity()))
    }
}

/// Typed characters and text from input methods. The system may ask what is around the cursor;
/// a terminal says nothing about it.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let length = self.composing.encode_utf16().count();
        (length > 0).then_some(0..length)
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.composing.clear();
        cx.notify();
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.paste_text(&text, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing.clear();
        if !text.is_empty() {
            self.send(text.as_bytes().to_vec(), cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        text.clone_into(&mut self.composing);
        cx.notify();
    }

    /// The list of an input method opens at the cursor.
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout?;
        let (at, _) = self.picture.cursor?;
        Some(layout.cells(at))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
