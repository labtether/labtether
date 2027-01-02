//! The one place that knows the agent, and the windows that show it.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, Context, Entity, Global, WindowHandle};
use jiff::Timestamp;
use labtether_agent_platform::own_status::{self, FILE_SETTING};
use labtether_agent_platform::{Sample, Sampler, SysPaths};

use crate::model::Agent;
use crate::panel::{self, Panel};
use crate::system::{Anchor, Look, Tray};
use crate::window::{self, MainWindow, Page};

/// The use of the processor needs a while to compare; at once it would be 0% or 100%.
const SAMPLE_TIME: Duration = Duration::from_millis(300);
/// How often the file of the agent is read. The app is there for days, so it does little.
const LOOK_TIME: Duration = Duration::from_secs(2);
/// A click on the icon takes the keyboard away from the panel and closes it, and must not open
/// it again. The click counts when the button comes up, which a slow hand does late.
const CLOSED_JUST_NOW: Duration = Duration::from_millis(500);

pub struct Core {
    file: PathBuf,
    pub agent: Agent,
    /// Only while the panel is open, and from the second reading on.
    pub sample: Option<Sample>,
    meter: Option<Meter>,
    tray: Option<Tray>,
    shown: Option<(Look, String)>,
    panel: Option<WindowHandle<Panel>>,
    panel_closed: Option<Instant>,
    window: Option<WindowHandle<MainWindow>>,
}

/// Measures this computer while the panel is open.
struct Meter {
    sampler: Sampler,
    last: Instant,
}

impl Meter {
    /// Shares of time compare two readings, so the first one only begins.
    fn start(now: Instant) -> Self {
        let mut sampler = Sampler::new(SysPaths::default());
        sampler.collect(now);
        Self { sampler, last: now }
    }

    /// Nothing when the last reading is too near. While a slow computer draws the panel, both
    /// timers that look become due, and then they come at once.
    fn read(&mut self, now: Instant) -> Option<Sample> {
        if now.duration_since(self.last) < SAMPLE_TIME {
            return None;
        }
        self.last = now;
        Some(self.sampler.collect(now).0)
    }
}

struct TheCore(Entity<Core>);
impl Global for TheCore {}

pub fn core(cx: &App) -> Entity<Core> {
    cx.global::<TheCore>().0.clone()
}

pub fn now() -> i64 {
    Timestamp::now().as_second()
}

impl Core {
    pub fn start(tray: Option<Tray>, cx: &mut App) -> Entity<Self> {
        let file = std::env::var_os(FILE_SETTING);
        let core = cx.new(|cx| {
            cx.spawn(async move |core, cx| {
                loop {
                    cx.background_executor().timer(LOOK_TIME).await;
                    if core.update(cx, Self::look).is_err() {
                        break;
                    }
                }
            })
            .detach();
            let mut core = Self {
                file: file.map_or_else(own_status::default_path, PathBuf::from),
                agent: Agent::Missing,
                sample: None,
                meter: None,
                tray,
                shown: None,
                panel: None,
                panel_closed: None,
                window: None,
            };
            core.look(cx);
            core
        });
        cx.set_global(TheCore(core.clone()));
        core
    }

    /// Reads the file of the agent, and measures while somebody looks.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        let agent = match own_status::read(&self.file) {
            Ok(Some((status, liveness))) => Agent::Known(Box::new(status), liveness),
            Ok(None) => Agent::Missing,
            Err(error) => {
                if self.agent != Agent::Unreadable {
                    eprintln!("cannot read {}: {error}", self.file.display());
                }
                Agent::Unreadable
            }
        };
        let mut is_new = agent != self.agent;
        self.agent = agent;
        if let Some(sample) = self.meter.as_mut().and_then(|it| it.read(Instant::now())) {
            self.sample = Some(sample);
            is_new = true;
        }
        self.show_in_tray();
        if is_new {
            cx.notify();
        }
    }

    fn show_in_tray(&mut self) {
        let Some(tray) = &self.tray else { return };
        let (look, said) = (self.agent.look(now()), self.headline().word);
        let words = format!("LabTether: {said}");
        let next = (look, words);
        if self.shown.as_ref() != Some(&next) {
            tray.show(next.0, &next.1);
            self.shown = Some(next);
        }
    }

    pub fn headline(&self) -> crate::model::Headline {
        self.agent.headline(now(), &jiff::tz::TimeZone::system())
    }

    pub fn is_in_use(&self) -> bool {
        self.window.is_some() || self.panel.is_some()
    }

    pub fn has_tray(&self) -> bool {
        self.tray.is_some()
    }

    /// The address that a browser opens, when the agent knows its Hub.
    pub fn hub(&self) -> Option<&str> {
        match &self.agent {
            Agent::Known(status, _) if !status.hub.is_empty() => Some(&status.hub),
            _ => None,
        }
    }

    fn start_measuring(&mut self, cx: &mut Context<Self>) {
        self.meter = Some(Meter::start(Instant::now()));
        cx.notify();
    }

    pub fn panel_closed(&mut self) {
        self.panel = None;
        self.panel_closed = Some(Instant::now());
        self.meter = None;
        self.sample = None;
    }

    pub fn window_closed(&mut self) {
        self.window = None;
    }
}

/// Opens the panel, or closes the one that is open. A device without an agent gets the form.
pub fn toggle_panel(anchor: Option<Anchor>, cx: &mut App) {
    let core = core(cx);
    if core.read(cx).agent == Agent::Missing {
        return open_window(Page::Setup, cx);
    }
    if let Some(open) = core.read(cx).panel {
        let _ = open.update(cx, |_, window, _| window.remove_window());
        return;
    }
    let closed = core.read(cx).panel_closed;
    if closed.is_some_and(|at| at.elapsed() < CLOSED_JUST_NOW) {
        return;
    }
    let opening = cx.open_window(panel::options(anchor, cx), |window, cx| {
        cx.new(|cx| Panel::new(window, cx))
    });
    cx.spawn(async move |cx| match opening.await {
        Ok(handle) => {
            core.update(cx, |core, cx| {
                core.panel = Some(handle);
                core.start_measuring(cx);
            });
            cx.background_executor().timer(SAMPLE_TIME).await;
            core.update(cx, Core::look);
            // Once, with two displays, the panel seemed to open without the keyboard.
            if cfg!(target_os = "macos") {
                let _ = handle.update(cx, |_, window, _| {
                    if !window.is_window_active() {
                        window.activate_window();
                    }
                });
            }
        }
        Err(error) => eprintln!("cannot open the panel: {error}"),
    })
    .detach();
}

/// Brings the window to the front with this page, or opens it. Without an agent there is only
/// the form.
pub fn open_window(page: Page, cx: &mut App) {
    cx.activate(true);
    let core = core(cx);
    let page = if core.read(cx).agent == Agent::Missing {
        Page::Setup
    } else {
        page
    };
    if let Some(open) = core.read(cx).window {
        let shown = open.update(cx, |view, window, cx| {
            view.turn_to(page, cx);
            window.activate_window();
        });
        if shown.is_ok() {
            return;
        }
    }
    let opening = cx.open_window(window::options(cx), move |window, cx| {
        // Windows leaves it behind the others when it was asked for in the menu of the icon.
        window.activate_window();
        cx.new(|cx| MainWindow::new(page, window, cx))
    });
    cx.spawn(async move |cx| match opening.await {
        Ok(handle) => core.update(cx, |core, _| core.window = Some(handle)),
        Err(error) => eprintln!("cannot open the window: {error}"),
    })
    .detach();
}

pub fn open_hub(cx: &mut App) {
    let hub = core(cx).read(cx).hub().map(str::to_owned);
    if let Some(hub) = hub {
        cx.open_url(&hub);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Risk: two looks at once compare two readings of the same moment, and the panel says that a
    // busy computer uses 0% of its processor.
    #[test]
    fn a_second_look_at_once_does_not_measure() {
        let start = Instant::now();
        let mut meter = Meter::start(start);
        assert!(meter.read(start + SAMPLE_TIME / 2).is_none());
        assert!(meter.read(start + SAMPLE_TIME * 7).is_some());
        assert!(meter.read(start + SAMPLE_TIME * 7).is_none());
        assert!(meter.read(start + SAMPLE_TIME * 8).is_some());
    }
}
