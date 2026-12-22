//! The recorded screen, and the controls below it.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, Bounds, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, Role, Stateful,
    StatefulInteractiveElement, Styled, Window, black, canvas, div, px, relative,
};
use labtether_ui_kit::{
    TextStyles, primary_button, quiet_button, segment, segments, small, solid, theme,
};

use super::worker::Command;
use super::{RecordingPlayer, STEP};
use crate::Clock;
use crate::remote_view::picture::Place;
use crate::views::recording_words::{clock_time, title};

const SPEEDS: [(u32, &str); 4] = [(1, "1x"), (2, "2x"), (4, "4x"), (8, "8x")];
const TRACK_HEIGHT: f32 = 4.0;
const KNOB: f32 = 12.0;

impl Render for RecordingPlayer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // From here on the next picture may come. A page that is not on screen never says so.
        if std::mem::take(&mut self.is_fresh) {
            self.send(Command::Drawn);
        }
        let problem = self.problem.clone().map(|problem| {
            div()
                .debug_selector(|| "player-problem".to_owned())
                .text_meta()
                .text_color(solid(theme().bad_text))
                .child(problem)
        });
        div()
            .id("recording-player")
            .debug_selector(|| "recording-player".to_owned())
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key_down))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .size_full()
            .gap(px(12.0))
            .child(self.heading(cx))
            .child(self.screen(window, cx))
            .children(problem)
            .child(self.controls(cx))
    }
}

impl RecordingPlayer {
    fn heading(&self, cx: &Context<Self>) -> Div {
        let speeds = SPEEDS.map(|(speed, label)| {
            segment(format!("player-speed-{speed}"), label, self.speed == speed).on_click(
                cx.listener(move |player, _, window, cx| {
                    window.focus(&player.focus, cx);
                    player.set_speed(speed, cx);
                }),
            )
        });
        let started = Clock::system().short(self.recording.started_unix);
        div()
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(div().text_name().truncate().child(title(&self.recording)))
                    .child(div().text_meta().truncate().child(started)),
            )
            .child(segments().children(speeds))
    }

    fn screen(&self, window: &Window, cx: &App) -> Div {
        let frame = div()
            .debug_selector(|| "player-screen".to_owned())
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_hidden()
            .border_1()
            .border_color(solid(theme().ring));
        if let Some(terminal) = &self.terminal {
            // As large as it was. A small window shows a part of it.
            let size = terminal.read(cx).recorded_size(window);
            return frame.bg(solid(theme().sunk)).child(
                div()
                    .id("player-terminal-part")
                    .size_full()
                    .overflow_scroll()
                    .p(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .w(size.width)
                            .h(size.height)
                            .child(terminal.clone()),
                    ),
            );
        }
        let (pieces, whole) = (self.picture.pieces(), self.picture.whole());
        let paint = move |view: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            let place = Place::scaled(view, whole);
            for piece in pieces {
                piece.paint(place, window);
            }
        };
        frame
            .bg(black())
            .child(canvas(|_, _, _| (), paint).size_full())
    }

    fn controls(&self, cx: &Context<Self>) -> Div {
        // The word changes and the slider must not move with it.
        let button = |label| {
            primary_button("player-toggle", label)
                .w(px(76.0))
                .justify_center()
        };
        let toggle = if self.worker.is_none() {
            button("Play").opacity(0.6)
        } else {
            let label = if self.progress.is_playing {
                "Pause"
            } else {
                "Play"
            };
            button(label).on_click(cx.listener(|player, _, window, cx| {
                window.focus(&player.focus, cx);
                player.toggle(cx);
            }))
        };
        let time = if self.progress.is_waiting && self.problem.is_none() {
            "Loading".to_owned()
        } else {
            let (now, all) = (self.moment(), self.duration());
            format!("{} / {}", clock_time(now), clock_time(all))
        };
        div()
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(16.0))
            .child(toggle)
            .child(self.slider(cx))
            .child(
                div()
                    .debug_selector(|| "player-time".to_owned())
                    .flex_none()
                    .min_w(px(104.0))
                    .text_meta()
                    .text_right()
                    .child(time),
            )
    }

    fn slider(&self, cx: &Context<Self>) -> Stateful<Div> {
        let (now, all) = (self.moment(), self.duration());
        let part = if all.is_zero() {
            0.0
        } else {
            (now.as_secs_f32() / all.as_secs_f32()).clamp(0.0, 1.0)
        };
        let theme = theme();
        let bar = |color| {
            div()
                .absolute()
                .left(px(0.0))
                .top(px((KNOB - TRACK_HEIGHT) / 2.0))
                .h(px(TRACK_HEIGHT))
                .rounded_full()
                .bg(color)
        };
        let area = Rc::clone(&self.track);
        let player = cx.weak_entity();
        let follow = move |_: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            // A person who drags may leave the slider and let go somewhere else.
            let moving = player.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase.bubble() {
                    let _ = moving.update(cx, |player, cx| player.dragged(event, cx));
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase.bubble() {
                    let _ = player.update(cx, |player, cx| player.let_go(cx));
                }
            });
        };
        div()
            .id("player-slider")
            .debug_selector(|| "player-slider".to_owned())
            .role(Role::Slider)
            .aria_label("Moment of the recording")
            .aria_value(clock_time(now))
            .flex_1()
            .min_w(px(80.0))
            .py(px(8.0))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::taken))
            .child(
                div()
                    .relative()
                    .h(px(KNOB))
                    .w_full()
                    .child(bar(solid(theme.track)).w_full())
                    .child(bar(solid(theme.accent)).w(relative(part)))
                    .child(
                        // As wide as the way that the knob has.
                        div().absolute().inset_0().pr(px(KNOB)).child(
                            div().relative().size_full().child(
                                div()
                                    .absolute()
                                    .left(relative(part))
                                    .size(px(KNOB))
                                    .rounded_full()
                                    .bg(solid(theme.accent)),
                            ),
                        ),
                    )
                    .child(
                        canvas(move |view, _, _| area.set(view), follow)
                            .absolute()
                            .size_full(),
                    ),
            )
    }

    fn moment_at(&self, pointer: Pixels) -> Duration {
        let track = self.track.get();
        let (room, half) = ((track.size.width - px(KNOB)).max(px(1.0)), px(KNOB / 2.0));
        let part = ((pointer - track.origin.x - half) / room).clamp(0.0, 1.0);
        self.duration().mul_f32(part)
    }

    fn taken(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.worker.is_some() {
            window.focus(&self.focus, cx);
            self.held = Some(self.moment_at(event.position.x));
            cx.notify();
        }
    }

    fn dragged(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.held.is_some() {
            self.held = Some(self.moment_at(event.position.x));
            cx.notify();
        }
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        if let Some(to) = self.held.take() {
            self.jump(to, cx);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A button that has the keyboard takes the space bar itself.
        let stroke = &event.keystroke;
        let terminal = self.terminal.as_ref();
        let in_terminal = terminal.is_some_and(|view| view.read(cx).is_focused(window));
        let is_here = in_terminal || self.focus.is_focused(window);
        if !is_here || self.worker.is_none() || stroke.modifiers.modified() {
            return;
        }
        let now = self.progress.position;
        match stroke.key.as_str() {
            "space" => self.toggle(cx),
            "left" => self.jump(now.saturating_sub(STEP), cx),
            "right" => self.jump(now + STEP, cx),
            "home" => self.jump(Duration::ZERO, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

/// The way back to the list.
pub(crate) fn back_button() -> Stateful<Div> {
    small(quiet_button("close-player", "Back to recordings"))
}
