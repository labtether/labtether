//! Draws the open screen, and takes the mouse and the keyboard for it.

use std::rc::Rc;

use gpui::{
    App, Bounds, Context, CursorStyle, Div, InteractiveElement, IntoElement, KeyUpEvent,
    KeystrokeEvent, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Render, ScrollEvent, Stateful, StatefulInteractiveElement,
    Styled, Window, black, canvas, div, prelude::FluentBuilder, px,
};
use labtether_rfb::{PointerKind, Rect};
use labtether_ui_kit::{
    TextStyles, Tone, quiet_button, secondary_button, segment, segments, small, solid, status,
    theme,
};

use super::connection::Command;
use super::picture::{Place, pan_to};
use super::{RemoteScreen, ScreenEvent};

const FREE_KEYBOARD: &str = if cfg!(target_os = "macos") {
    "Control+Option+Shift frees the keyboard"
} else {
    "Ctrl+Alt+Shift frees the keyboard"
};
const BUTTONS: [MouseButton; 3] = [MouseButton::Left, MouseButton::Middle, MouseButton::Right];

impl Render for RemoteScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .size_full()
            .gap(px(12.0));
        if !self.is_open() {
            return root;
        }
        // From here on the next picture may come. A page that is not on screen never says so.
        if std::mem::take(&mut self.is_fresh)
            && let Some(live) = &self.live
        {
            live.connection.send(Command::Drawn);
        }
        root.child(self.controls(window, cx))
            .child(self.screen(window, cx))
    }
}

impl RemoteScreen {
    fn controls(&self, window: &Window, cx: &Context<Self>) -> Div {
        let controls = self.is_controlled();
        let has_text = self
            .live
            .as_ref()
            .is_some_and(|live| live.device_text.is_some());
        let hint = if !controls {
            "View only"
        } else if self.focus.is_focused(window) {
            FREE_KEYBOARD
        } else {
            "Click the screen to type"
        };
        let size = |id: &'static str, label: &'static str, is_scaled: bool| {
            segment(id, label, self.is_scaled == is_scaled).on_click(cx.listener(
                move |screen, _, window, cx| {
                    screen.is_scaled = is_scaled;
                    screen.take_keyboard(window, cx);
                },
            ))
        };
        let full_screen = if self.is_full_screen {
            "Leave full screen"
        } else {
            "Full screen"
        };
        // First in the row, so that no other button moves when the device copies text.
        let buttons = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(px(8.0))
            .when(has_text, |bar| {
                bar.child(
                    small(secondary_button("screen-copy-clipboard", "Get clipboard")).on_click(
                        cx.listener(|screen, _, window, cx| {
                            screen.copy_from_device(cx);
                            screen.take_keyboard(window, cx);
                        }),
                    ),
                )
            })
            .children(self.monitors(cx))
            .child(
                segments()
                    .child(size("screen-scaled", "Scaled", true))
                    .child(size("screen-real-size", "Real size", false)),
            )
            .when(controls, |bar| {
                bar.child(
                    small(secondary_button("screen-ctrl-alt-del", "Ctrl+Alt+Del")).on_click(
                        cx.listener(|screen, _, window, cx| {
                            if let Some(live) = screen.controlled() {
                                let presses = live.keyboard.ctrl_alt_del();
                                live.send_keys(presses);
                            }
                            screen.take_keyboard(window, cx);
                        }),
                    ),
                )
                .child(
                    small(secondary_button("screen-send-clipboard", "Send clipboard")).on_click(
                        cx.listener(|screen, _, window, cx| {
                            screen.send_clipboard(cx);
                            screen.take_keyboard(window, cx);
                        }),
                    ),
                )
            })
            .child(
                small(secondary_button("screen-full-screen", full_screen)).on_click(cx.listener(
                    |screen, _, window, cx| {
                        screen.toggle_full_screen(window, cx);
                        screen.take_keyboard(window, cx);
                    },
                )),
            )
            .child(
                small(quiet_button("screen-disconnect", "Disconnect"))
                    .on_click(cx.listener(|screen, _, window, cx| screen.disconnect(window, cx))),
            );
        div()
            .flex()
            .flex_none()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_x(px(16.0))
            .gap_y(px(8.0))
            .when(self.is_full_screen, |bar| bar.px(px(12.0)).pt(px(12.0)))
            .child(
                div()
                    .flex_1()
                    // Room for the whole hint. The buttons take their own line when it does not fit.
                    .min_w(px(230.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_name()
                                    .truncate()
                                    .child(self.device_name().to_owned()),
                            )
                            .when(self.is_recorded(), |name| {
                                name.child(
                                    status(Tone::Bad, "Recorded")
                                        .debug_selector(|| "screen-recorded".to_owned()),
                                )
                            }),
                    )
                    .child(div().text_meta().truncate().child(hint)),
            )
            .child(buttons)
    }

    /// Which monitor to look at, when there are several.
    fn monitors(&self, cx: &Context<Self>) -> Option<Div> {
        let live = self.live.as_ref().filter(|live| live.monitors.len() > 1)?;
        let choice = |label: String, monitor: Option<Rect>| {
            segment(
                format!("screen-monitor-{label}"),
                label,
                live.monitor == monitor,
            )
            .on_click(cx.listener(move |screen, _, window, cx| {
                if let Some(live) = &mut screen.live {
                    live.look_at(monitor);
                }
                screen.take_keyboard(window, cx);
            }))
        };
        let numbered = live.monitors.iter().zip(1..);
        let each = numbered.map(|(monitor, number)| choice(number.to_string(), Some(*monitor)));
        Some(
            segments()
                .child(choice("All screens".to_owned(), None))
                .children(each),
        )
    }

    /// After a button, so that the person can type on.
    fn take_keyboard(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn screen(&self, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let takes_keys = self.focus.is_focused(window) && self.is_controlled();
        let line = if takes_keys {
            solid(theme().accent)
        } else {
            solid(theme().ring)
        };
        div()
            .id("remote-screen")
            .debug_selector(|| "remote-screen".to_owned())
            .track_focus(&self.focus)
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_hidden()
            .border_1()
            .border_color(line)
            .bg(black())
            .when_some(self.cursor(), |screen, cursor| screen.cursor(cursor))
            .on_any_mouse_down(cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_moved))
            .on_scroll(cx.listener(Self::wheel_turned))
            .map(|mut screen| {
                for button in BUTTONS {
                    screen = screen
                        .on_mouse_up(button, cx.listener(Self::mouse_up))
                        .on_mouse_up_out(button, cx.listener(Self::mouse_up));
                }
                screen
            })
            .on_key_up(cx.listener(Self::key_up))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .child(self.drawn(window, cx))
    }

    /// The pointer looks here as it does on the device.
    fn cursor(&self) -> Option<CursorStyle> {
        let live = self.live.as_ref().filter(|_| self.is_controlled())?;
        Some(match live.pointer_kind {
            PointerKind::Arrow => CursorStyle::Arrow,
            PointerKind::Text => CursorStyle::IBeam,
            PointerKind::Hand => CursorStyle::PointingHand,
            PointerKind::Cross => CursorStyle::Crosshair,
            PointerKind::Grab => CursorStyle::OpenHand,
            PointerKind::Grabbing => CursorStyle::ClosedHand,
            PointerKind::ResizeAcross => CursorStyle::ResizeLeftRight,
            PointerKind::ResizeDown => CursorStyle::ResizeUpDown,
            PointerKind::ResizeFalling => CursorStyle::ResizeUpLeftDownRight,
            PointerKind::ResizeRising => CursorStyle::ResizeUpRightDownLeft,
            PointerKind::NotAllowed => CursorStyle::OperationNotAllowed,
        })
    }

    fn drawn(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let area = Rc::clone(&self.area);
        let (pieces, part) = (self.picture.pieces(), self.part());
        let (is_scaled, pan, window_scale) = (self.is_scaled, self.pan, window.scale_factor());
        let screen = cx.weak_entity();
        let paint = move |view: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            let place = if is_scaled {
                Place::scaled(view, part)
            } else {
                Place::real_size(view, part, pan, window_scale)
            };
            for piece in pieces {
                piece.paint(place, window);
            }
            // A person who drags may leave the picture. The device still has to hear of it.
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.bubble() && !view.contains(&event.position) {
                    let _ = screen.update(cx, |screen, cx| screen.dragged_out(event, window, cx));
                }
            });
        };
        canvas(move |view, _, _| area.set(view), paint).size_full()
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        window.focus(&self.focus, cx);
        let pixel = self.pixel_at(event.position, window);
        if let Some(live) = self.controlled() {
            live.hold(event.modifiers);
            live.pointer.press(event.button);
            live.point(live.pointer.buttons, pixel);
        }
        cx.notify();
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, _: &mut Context<Self>) {
        let pixel = self.pixel_at(event.position, window);
        if let Some(live) = self.controlled()
            && live.pointer.holds(event.button)
        {
            live.pointer.release(event.button);
            live.point(live.pointer.buttons, pixel);
        }
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_scaled {
            let pan = pan_to(event.position, self.area.get());
            if pan != self.pan {
                self.pan = pan;
                cx.notify();
            }
        }
        let pixel = self.pixel_at(event.position, window);
        if let Some(live) = self.controlled()
            && live.pixel != pixel
        {
            live.point(live.pointer.buttons, pixel);
        }
    }

    fn dragged_out(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let is_dragging = self
            .controlled()
            .is_some_and(|live| live.pointer.buttons != 0);
        if is_dragging {
            self.mouse_moved(event, window, cx);
        }
    }

    fn wheel_turned(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let pixel = self.pixel_at(event.position, window);
        if let Some(live) = self.controlled() {
            let held = live.pointer.buttons;
            for notch in live.pointer.turn(event.delta) {
                live.point(held | notch, pixel);
                live.point(held, pixel);
            }
        }
    }

    fn pixel_at(&self, pointer: gpui::Point<Pixels>, window: &Window) -> (u32, u32) {
        self.place(window).pixel_at(pointer)
    }

    /// `true` when the key went to the device, and so is not for the app.
    pub(super) fn key_down(&mut self, event: &KeystrokeEvent, window: &Window) -> bool {
        let Some(live) = self.controlled() else {
            return false;
        };
        let stroke = &event.keystroke;
        // Ctrl, Alt and Shift by themselves come to `modifiers_changed`.
        if stroke.is_modifier_key() || (cfg!(target_os = "macos") && stroke.modifiers.platform) {
            return false;
        }
        live.hold(window.modifiers());
        let presses = live.keyboard.press(&stroke.key, stroke.key_char.as_deref());
        live.send_keys(presses);
        true
    }

    fn key_up(&mut self, event: &KeyUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if let Some(live) = self.controlled() {
            let presses = live.keyboard.release(&event.keystroke.key);
            live.send_keys(presses);
        }
    }

    fn modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = event.modifiers;
        if now.control && now.alt && now.shift {
            // Losing the keyboard releases all keys on the device.
            cx.emit(ScreenEvent::KeyboardFree);
        } else if let Some(live) = self.controlled() {
            live.hold(now);
        }
    }
}
