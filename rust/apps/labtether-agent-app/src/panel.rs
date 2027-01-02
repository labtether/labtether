//! The panel under the icon: this computer and nothing else.

use gpui::{
    App, ClickEvent, Context, Div, ElementId, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, Text, Window, WindowBackgroundAppearance,
    WindowKind, WindowOptions, div, prelude::FluentBuilder, px, size,
};
use labtether_ui_kit::{
    ButtonKind, TextStyles, Tone, button, meter, small, solid, status_dot, theme, ui_font,
    use_light_theme,
};

use crate::core::{self, Core};
use crate::model::{Agent, Mood, Row};
use crate::system::{self, Anchor};
use crate::window::{Page, is_light};

const WIDTH: f32 = 300.0;
/// The name, the connection in one word, the three meters and the buttons.
const HEIGHT: f32 = 211.0;
/// Each line under the connection, and how many letters surely fit in one.
const DETAIL: f32 = 18.0;
const DETAIL_LETTERS: usize = 36;
const DETAIL_LINES: usize = 3;
/// The line above the rows of this system, and each of them.
const DIVIDER: f32 = 21.0;
const ROW: f32 = 24.0;
/// The corners that the panels of each system have.
const CORNER: f32 = if cfg!(target_os = "windows") {
    8.0
} else {
    12.0
};

/// How full something is before it is worth a colour.
const WARN_PERCENT: f64 = 90.0;

/// Text that a screen reader finds under the same name after it changed.
pub fn named_text(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Text {
    Text::new(id.into(), text.into())
}

pub struct Panel {
    focus: FocusHandle,
    was_active: bool,
    _watching: [Subscription; 3],
}

/// A window has a fixed size, so what the panel will say is counted before it opens.
fn height(rows: usize, detail: Option<&str>) -> f32 {
    let lines = detail.map_or(0, |it| {
        it.chars()
            .count()
            .div_ceil(DETAIL_LETTERS)
            .clamp(1, DETAIL_LINES)
    });
    let divider = if rows > 0 { DIVIDER } else { 0.0 };
    HEIGHT + DETAIL * lines as f32 + divider + ROW * rows as f32
}

pub fn options(anchor: Option<Anchor>, cx: &App) -> WindowOptions {
    let core = core::core(cx);
    let core = core.read(cx);
    let rows = core.agent.rows(core::now()).len();
    let height = height(rows, core.headline().detail.as_deref());
    let bounds = system::place(anchor, size(px(WIDTH), px(height)), cx);
    let options = WindowOptions {
        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("com.labtether.agent.app".to_owned()),
        ..WindowOptions::default()
    };
    #[cfg(target_os = "linux")]
    let options = system::as_panel(options, anchor, cx);
    options
}

impl Panel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        use_light_theme(is_light(window));
        window.activate_window();
        #[cfg(target_os = "linux")]
        system::hold(window, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let core = core::core(cx);
        let watching = [
            cx.observe(&core, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |panel: &mut Self, window, _| {
                if window.is_window_active() {
                    panel.was_active = true;
                } else if panel.was_active {
                    window.remove_window();
                }
            }),
            cx.on_release(move |_, cx| core.update(cx, |core: &mut Core, _| core.panel_closed())),
        ];
        Self {
            focus,
            was_active: false,
            _watching: watching,
        }
    }

    fn act(
        act: impl Fn(&mut App) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        move |_, window, cx| {
            window.remove_window();
            act(cx);
        }
    }

    fn entry(
        id: &'static str,
        label: &'static str,
        act: impl Fn(&mut App) + 'static,
    ) -> Stateful<Div> {
        small(button(id, label, ButtonKind::Quiet)).on_click(Self::act(act))
    }
}

impl Focusable for Panel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub fn tone(mood: Mood) -> Tone {
    match mood {
        Mood::Good => Tone::Ok,
        Mood::Plain => Tone::Neutral,
        Mood::Warning => Tone::Warn,
        Mood::Problem => Tone::Bad,
    }
}

fn usage(label: &'static str, percent: Option<f64>) -> Div {
    let value = percent.map_or_else(|| "\u{2013}".to_owned(), |it| format!("{it:.0}%"));
    let percent = percent.unwrap_or_default();
    let full = if percent >= WARN_PERCENT {
        Tone::Warn
    } else {
        Tone::Ok
    };
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .h(px(22.0))
        .child(
            div()
                .w(px(64.0))
                .text_meta()
                .child(named_text(label, label)),
        )
        .child(meter(percent, full).flex_1())
        .child(
            div()
                .w(px(40.0))
                .text_meta()
                .whitespace_nowrap()
                .text_color(solid(theme().text))
                .text_right()
                .child(named_text((label, 1_usize), value)),
        )
}

pub fn row(row: &Row) -> Div {
    let text = match row.mood {
        Mood::Good | Mood::Plain => theme().text,
        mood => tone(mood).word(),
    };
    div()
        .flex()
        .justify_between()
        .gap(px(12.0))
        .py(px(3.0))
        .child(div().flex_none().text_meta().child(named_text(
            format!("{}-label", row.label),
            row.label.clone(),
        )))
        .child(
            div()
                .text_meta()
                .text_color(solid(text))
                .truncate()
                .child(named_text(
                    format!("{}-value", row.label),
                    row.value.clone(),
                )),
        )
}

/// The page of System Settings where the person allows what macOS refuses.
fn settings_page(row: &Row) -> Option<&'static str> {
    if !cfg!(target_os = "macos") || row.mood != Mood::Warning {
        return None;
    }
    match row.label.as_str() {
        "Screen Recording" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        }
        "Accessibility" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        }
        _ => None,
    }
}

fn line() -> Div {
    div().h(px(1.0)).my(px(10.0)).bg(solid(theme().divider))
}

impl Render for Panel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let core = core::core(cx);
        let core = core.read(cx);
        let said = core.headline();
        let device = match &core.agent {
            Agent::Known(status, _) => status.device.clone(),
            _ => "This computer".to_owned(),
        };
        let sample = core.sample;
        let share = |of: fn(&labtether_agent_platform::Sample) -> f64| sample.as_ref().map(of);
        let rows = core.agent.rows(core::now());
        let has_hub = core.hub().is_some();
        let theme = theme();
        div()
            .id("panel")
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .size_full()
            .flex()
            .flex_col()
            .font_family(ui_font(cx))
            .bg(solid(theme.popover))
            .border_1()
            .border_color(solid(theme.field_line))
            .rounded(px(CORNER))
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .p(px(14.0))
                    .child(
                        div()
                            .text_head()
                            .truncate()
                            .child(named_text("device", device)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .mt(px(4.0))
                            .child(status_dot(tone(said.mood)))
                            .child(div().text_body().child(named_text("connection", said.word))),
                    )
                    .when_some(said.detail, |it, detail| {
                        it.child(
                            div()
                                .ml(px(16.0))
                                .text_meta()
                                .line_clamp(DETAIL_LINES)
                                .text_ellipsis()
                                .child(named_text("detail", detail)),
                        )
                    })
                    .child(line())
                    .child(usage("CPU", share(|it| it.cpu_percent)))
                    .child(usage("Memory", share(|it| it.memory_percent)))
                    .child(usage("Disk", share(|it| it.disk_percent)))
                    .when(!rows.is_empty(), |it| it.child(line()))
                    .children(rows.iter().map(|it| {
                        match settings_page(it) {
                            Some(page) => row(it)
                                .id(it.label.clone())
                                .role(Role::Button)
                                .aria_label(format!("{}: {}", it.label, it.value))
                                .cursor_pointer()
                                .on_click(Self::act(move |cx| cx.open_url(page)))
                                .into_any_element(),
                            None => row(it).into_any_element(),
                        }
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .p(px(8.0))
                    .border_t_1()
                    .border_color(solid(theme.divider))
                    .when(has_hub, |it| {
                        it.child(
                            small(button("open-hub", "Open Hub", ButtonKind::Secondary))
                                .on_click(Self::act(core::open_hub)),
                        )
                    })
                    .child(div().flex_1())
                    .child(Self::entry("log", "Log", |cx| {
                        core::open_window(Page::Log, cx);
                    }))
                    .child(Self::entry("settings", "Settings", |cx| {
                        core::open_window(Page::Settings, cx);
                    }))
                    .child(Self::entry("quit", "Quit", |cx| cx.quit())),
            )
    }
}
