//! The window for what takes longer than a look: connecting this device, its settings, its log.

use std::path::PathBuf;

use gpui::{
    App, AppContext, Bounds, Context, Div, Entity, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, ScrollHandle, StatefulInteractiveElement, Styled, Subscription,
    TitlebarOptions, Window, WindowAppearance, WindowBounds, WindowOptions, div,
    prelude::FluentBuilder, px, size,
};
use labtether_agent_platform::own_status::ScreenSetting;
use labtether_ui_kit::{
    TextInput, TextStyles, field_label, primary_button, quiet_button, secondary_button, segment,
    segments, solid, tab, tabs, theme, ui_font, use_light_theme,
};

use crate::core::{self, Core};
use crate::form::{self, TokenFile};
use crate::model::Agent;
use crate::panel::named_text;
use crate::system::{self, AdminError, Setup};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Setup,
    Settings,
    Log,
}

/// What the person is waiting for, or how it ended.
enum Work {
    None,
    Busy(&'static str),
    Failed(String),
    Done(&'static str),
}

pub struct MainWindow {
    page: Page,
    hub: Entity<TextInput>,
    token: Entity<TextInput>,
    fingerprint: Entity<TextInput>,
    work: Work,
    log: Option<String>,
    log_scroll: ScrollHandle,
    _watching: [Subscription; 3],
}

pub fn options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(480.0), px(460.0)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("LabTether Agent".into()),
            ..TitlebarOptions::default()
        }),
        window_min_size: Some(size(px(420.0), px(400.0))),
        app_id: Some("com.labtether.agent.app".to_owned()),
        ..WindowOptions::default()
    }
}

pub fn is_light(window: &Window) -> bool {
    matches!(
        window.appearance(),
        WindowAppearance::Light | WindowAppearance::VibrantLight
    )
}

impl MainWindow {
    pub fn new(page: Page, window: &mut Window, cx: &mut Context<Self>) -> Self {
        use_light_theme(is_light(window));
        let core = core::core(cx);
        let watching = [
            cx.observe(&core, |_, _, cx| cx.notify()),
            cx.observe_window_appearance(window, |_, window, cx| {
                use_light_theme(is_light(window));
                cx.notify();
            }),
            cx.on_release({
                let core = core.clone();
                move |_, cx| {
                    core.update(cx, |core: &mut Core, _| core.window_closed());
                    // Without an icon nobody could open the app that is still there.
                    if !core.read(cx).has_tray() {
                        cx.quit();
                    }
                }
            }),
        ];
        let known_hub = core.read(cx).hub().unwrap_or_default().to_owned();
        let hub = cx.new(|cx| {
            let mut field = TextInput::new("setup-hub", "Hub address", cx)
                .placeholder("https://192.0.2.10:8443");
            field.set_text(known_hub, cx);
            field
        });
        let token = cx.new(|cx| TextInput::new("setup-token", "Token", cx).masked());
        let fingerprint =
            cx.new(|cx| TextInput::new("setup-fingerprint", "Fingerprint of the Hub", cx).mono());
        if page == Page::Setup {
            hub.update(cx, |field, cx| field.focus(window, cx));
        }
        let mut view = Self {
            page,
            hub,
            token,
            fingerprint,
            work: Work::None,
            log: None,
            log_scroll: ScrollHandle::new(),
            _watching: watching,
        };
        view.turn_to(page, cx);
        view
    }

    pub fn turn_to(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        if !matches!(self.work, Work::Busy(_)) {
            self.work = Work::None;
        }
        if page == Page::Log && self.log.is_none() {
            self.load_log(cx);
        }
        cx.notify();
    }

    fn is_busy(&self) -> bool {
        matches!(self.work, Work::Busy(_))
    }

    /// Does slow work away from the window and then shows how it ended.
    fn start<T: Send + 'static>(
        &mut self,
        busy: &'static str,
        work: impl FnOnce() -> Result<T, AdminError> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        self.work = Work::Busy(busy);
        let work = cx.background_spawn(async move { work() });
        cx.spawn(async move |view, cx| {
            let ended = work.await;
            let _ = view.update(cx, |view, cx| {
                view.work = Work::None;
                match ended {
                    Ok(value) => done(view, value, cx),
                    Err(AdminError::Cancelled) => {}
                    Err(AdminError::Failed(why)) => view.work = Work::Failed(why),
                }
                core::core(cx).update(cx, Core::look);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        let typed = |field: &Entity<TextInput>| field.read(cx).text().to_owned();
        let (hub, token) = (typed(&self.hub), typed(&self.token));
        let checked = match form::check(&hub, &token, &typed(&self.fingerprint)) {
            Ok(checked) => checked,
            Err(wrong) => {
                self.work = Work::Failed(wrong.to_owned());
                return cx.notify();
            }
        };
        let install = move || {
            let failed = |error: std::io::Error| AdminError::Failed(error.to_string());
            let file = TokenFile::write(&std::env::temp_dir(), &checked.token).map_err(failed)?;
            let (program, args) = system::setup_command(&Setup {
                hub_url: checked.hub_url,
                token_file: file.path().to_owned(),
                fingerprint: checked.fingerprint,
            })
            .map_err(AdminError::Failed)?;
            system::admin::run(&program, &args)
        };
        let done = |view: &mut Self, _, cx: &mut Context<Self>| {
            view.token.update(cx, |field, cx| field.set_text("", cx));
            view.page = Page::Settings;
            view.work = Work::Done("Connected");
        };
        self.start("Connecting", install, done, cx);
    }

    /// Runs the installed agent with the rights of an administrator.
    fn tell_agent(
        &mut self,
        busy: &'static str,
        ended: &'static str,
        args: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let run = move || {
            let program: PathBuf = system::agent_program()
                .ok_or_else(|| AdminError::Failed("The agent is not installed.".to_owned()))?;
            system::admin::run(&program, &args)
        };
        self.start(
            busy,
            run,
            move |view, _, _| view.work = Work::Done(ended),
            cx,
        );
    }

    fn set(&mut self, setting: &str, value: &str, cx: &mut Context<Self>) {
        let args = vec!["configure".to_owned(), format!("{setting}={value}")];
        self.tell_agent("Saving", "Saved", args, cx);
    }

    fn load_log(&mut self, cx: &mut Context<Self>) {
        let done = |view: &mut Self, log: Option<String>, _: &mut Context<Self>| {
            view.log = log;
            // The newest lines are the last ones.
            view.log_scroll.scroll_to_bottom();
        };
        self.start("Opening the log", system::admin::log, done, cx);
    }

    fn setup_page(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(
                div()
                    .text_head()
                    .child(named_text("title", "Connect this computer")),
            )
            .child(field_label("Hub address", self.hub.clone()))
            .child(field_label("Token from Add device", self.token.clone()))
            .child(field_label(
                "Fingerprint of the Hub, from its log",
                self.fingerprint.clone(),
            ))
            .child(
                div().flex().justify_end().child(
                    primary_button("connect", "Connect")
                        .when(self.is_busy(), |it| it.opacity(0.5))
                        .on_click(cx.listener(|view, _, _, cx| view.connect(cx))),
                ),
            )
    }

    fn settings_page(&self, cx: &mut Context<Self>) -> Div {
        let core = core::core(cx);
        let Agent::Known(status, _) = core.read(cx).agent.clone() else {
            return div()
                .text_body()
                .child(named_text("no-agent", "No agent is installed here."));
        };
        let choice =
            |id: &'static str, label, chosen, setting: &'static str, value: &'static str| {
                segment(id, label, chosen)
                    .on_click(cx.listener(move |view, _, _, cx| view.set(setting, value, cx)))
            };
        let screen = status.screen.setting;
        let remote_view = segments()
            .child(choice(
                "view-off",
                "Off",
                screen == ScreenSetting::Off,
                "LABTETHER_REMOTE_VIEW",
                "off",
            ))
            .child(choice(
                "view-ask",
                "Ask first",
                screen == ScreenSetting::Ask,
                "LABTETHER_REMOTE_VIEW",
                "ask",
            ))
            .child(choice(
                "view-on",
                "Without asking",
                screen == ScreenSetting::On,
                "LABTETHER_REMOTE_VIEW",
                "on",
            ));
        let updates = segments()
            .child(choice(
                "updates-on",
                "Automatic",
                status.updates_itself,
                "LABTETHER_UPDATES",
                "on",
            ))
            .child(choice(
                "updates-manual",
                "By hand",
                !status.updates_itself,
                "LABTETHER_UPDATES",
                "manual",
            ));
        let setting = |label: &'static str, control: gpui::AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(div().text_body().child(named_text(label, label)))
                .child(control)
        };
        let hub = div()
            .text_meta()
            .truncate()
            .child(named_text("hub", status.hub.clone()));
        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(setting("Hub", hub.into_any_element()))
            .child(setting("Remote View", remote_view.into_any_element()))
            .child(setting("Updates", updates.into_any_element()))
            .child(setting(
                "Version",
                div()
                    .text_meta()
                    .child(named_text("version", status.version.clone()))
                    .into_any_element(),
            ))
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .pt(px(6.0))
                    .child(
                        secondary_button("restart", "Restart agent").on_click(cx.listener(
                            |view, _, _, cx| {
                                view.tell_agent(
                                    "Restarting",
                                    "Restarted",
                                    vec!["restart".to_owned()],
                                    cx,
                                )
                            },
                        )),
                    )
                    .child(
                        quiet_button("other-hub", "Connect to another Hub")
                            .on_click(cx.listener(|view, _, _, cx| view.turn_to(Page::Setup, cx))),
                    ),
            )
    }

    fn log_page(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .gap(px(10.0))
            .child(
                secondary_button("reload-log", "Read again")
                    .self_start()
                    .on_click(cx.listener(|view, _, _, cx| view.load_log(cx))),
            )
            .when_some(self.log.clone(), |it, log| {
                it.child(
                    div()
                        .id("log-text")
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_y_scroll()
                        .track_scroll(&self.log_scroll)
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .bg(solid(theme().sunk))
                        .text_mono()
                        .children(
                            log.lines()
                                .enumerate()
                                .map(|(at, line)| div().child(named_text(at, line.to_owned()))),
                        ),
                )
            })
    }

    fn work_line(&self) -> Option<Div> {
        let (text, color) = match &self.work {
            Work::None => return None,
            Work::Busy(what) => ((*what).to_owned(), theme().text2),
            Work::Done(what) => ((*what).to_owned(), theme().text2),
            Work::Failed(why) => (why.clone(), theme().bad_text),
        };
        Some(
            div()
                .text_meta()
                .text_color(solid(color))
                .child(named_text("work", text)),
        )
    }
}

impl Render for MainWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_known = core::core(cx).read(cx).agent != Agent::Missing;
        let page = self.page;
        let to = |id, label, to: Page| {
            tab(id, label, page == to)
                .on_click(cx.listener(move |view, _, _, cx| view.turn_to(to, cx)))
        };
        let bar = is_known.then(|| {
            tabs()
                .child(to("page-settings", "Settings", Page::Settings))
                .child(to("page-log", "Log", Page::Log))
                .when(page == Page::Setup, |it| {
                    it.child(to("page-setup", "Another Hub", Page::Setup))
                })
        });
        let body = match page {
            Page::Setup => self.setup_page(cx),
            Page::Settings => self.settings_page(cx),
            Page::Log => self.log_page(cx),
        };
        let view = div();
        #[cfg(target_os = "linux")]
        let view = view.children(system::title_bar(_window));
        view.size_full()
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                if event.keystroke.key != "tab" {
                    return;
                }
                if event.keystroke.modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
            })
            .flex()
            .flex_col()
            .gap(px(16.0))
            .p(px(20.0))
            .font_family(ui_font(cx))
            .bg(solid(theme().canvas))
            .children(bar)
            .child(body)
            .children(self.work_line())
    }
}
