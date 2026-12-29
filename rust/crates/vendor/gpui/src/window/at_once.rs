//! LabTether: draw the frame that answers a press, key, or typed character right away on Windows.
//!
//! Upstream GPUI waits for the display's next refresh (up to 16.7 ms at 60 Hz) before starting
//! to draw. After a press, key, or typed text, this schedules an immediate draw once the message
//! finishes — capped at one early draw per refresh (plus one for a subsequent press), while
//! pointer moves, scrolling, resizing, and animations continue to pace by the display.
//!
//! On Windows the draw is requested via `RedrawWindow` so it stays inside the platform's own
//! re-entrancy guard instead of drawing past it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gpui_scheduler::Instant;

use super::{AnyWindowHandle, draw_in_progress};
use crate::{AsyncApp, BackgroundExecutor, FrameRequestSource, RequestFrameOptions};

/// Enabled on Windows; Wayland uses compositor frame callbacks and macOS handles immediate
/// input drawing in `gpui_platform_macos`.
const HERE: bool = cfg!(target_os = "windows");

/// State changes triggered by a press draw immediately for this long afterwards.
const ANSWERS_FOR: Duration = Duration::from_secs(1);

/// On <60 Hz displays (e.g. remote desktop), allow a press its own frame after 16 ms.
const SLOW_SCREEN: Duration = Duration::from_millis(16);

type Frame = RefCell<dyn FnMut(RequestFrameOptions)>;

#[derive(Default)]
pub(crate) struct AtOnce {
    pressed: Cell<Option<Instant>>,
    /// Early frames drawn since the last display refresh.
    drawn: Cell<u8>,
    ready: Cell<Option<Instant>>,
    clock: RefCell<Option<BackgroundExecutor>>,
    /// A press or key arrived and has not been drawn yet.
    owed: Cell<bool>,
    /// True while our `RedrawWindow` call is invoking `request_frame`.
    drawing: Cell<bool>,
    asked: Cell<bool>,
    /// A keydown whose character follows in a separate message; wait for both.
    letter_to_come: Cell<bool>,
    moving: Cell<bool>,
    draw: RefCell<Option<Rc<dyn Fn()>>>,
}

impl AtOnce {
    pub(crate) fn begin(
        self: &Rc<Self>,
        window: AnyWindowHandle,
        frame: Weak<Frame>,
        cx: AsyncApp,
    ) {
        if !HERE {
            return;
        }
        let this = Rc::downgrade(self);
        let executor = cx.foreground_executor().clone();
        *self.clock.borrow_mut() = Some(cx.background_executor().clone());
        *self.draw.borrow_mut() = Some(Rc::new(move || {
            let (this, frame, mut cx) = (this.clone(), frame.clone(), cx.clone());
            let task = async move {
                let (Some(this), Some(frame)) = (this.upgrade(), frame.upgrade()) else {
                    return;
                };
                this.asked.set(false);
                if !this.may_draw(window, &mut cx) {
                    return;
                }
                this.drawn.set(this.drawn.get().saturating_add(1));
                this.owed.set(false);
                if let Some(native) = native_window(window, &mut cx) {
                    this.drawing.set(true);
                    paint_now(native);
                    this.drawing.set(false);
                } else if let Ok(mut frame) = frame.try_borrow_mut() {
                    frame(RequestFrameOptions {
                        signal_source: FrameRequestSource::LocalSchedule,
                        ..Default::default()
                    });
                }
                this.ready.set(this.now());
            };
            executor.spawn(task).detach();
        }));
    }

    fn may_draw(&self, window: AnyWindowHandle, cx: &mut AsyncApp) -> bool {
        if self.enough() || self.letter_to_come.get() || draw_in_progress() {
            return false;
        }
        let free = cx
            .app
            .upgrade()
            .is_some_and(|app| app.try_borrow_mut().is_ok());
        let wanted = free.then(|| {
            window.update(cx, |_, window, _| {
                window.invalidator.is_dirty() && window.platform_window.visibility().is_visible()
            })
        });
        matches!(wanted, Some(Ok(true)))
    }

    fn enough(&self) -> bool {
        let slow_screen = || {
            let since = self.now().zip(self.ready.get());
            since.is_some_and(|(now, ready)| now.duration_since(ready) >= SLOW_SCREEN)
        };
        self.drawn.get() > u8::from(self.owed.get()) && !(self.owed.get() && slow_screen())
    }

    fn now(&self) -> Option<Instant> {
        self.clock.borrow().as_ref().map(BackgroundExecutor::now)
    }

    pub(crate) fn refreshed(&self) {
        if !self.drawing.get() {
            self.drawn.set(0);
            self.owed.set(false);
        }
        self.letter_to_come.set(false);
    }

    pub(crate) fn pressed(&self) {
        if HERE {
            self.pressed.set(Some(Instant::now()));
            self.owed.set(true);
            self.letter_to_come.set(false);
        }
    }

    pub(crate) fn answered(&self) {
        if HERE {
            self.ask();
        }
    }

    pub(crate) fn letter_to_come(&self) {
        self.letter_to_come.set(HERE);
    }

    pub(crate) fn moving(&self, moving: bool) {
        self.moving.set(moving);
    }

    pub(crate) fn changed(&self) {
        let recent = |at: Instant| at.elapsed() < ANSWERS_FOR;
        if !self.moving.get() && self.pressed.get().is_some_and(recent) {
            self.ask();
        }
    }

    fn ask(&self) {
        if self.enough() || self.asked.replace(true) {
            return;
        }
        let draw = self.draw.borrow().clone();
        match draw {
            Some(draw) => draw(),
            None => self.asked.set(false),
        }
    }
}

#[cfg(target_os = "windows")]
fn native_window(window: AnyWindowHandle, cx: &mut AsyncApp) -> Option<isize> {
    use raw_window_handle::RawWindowHandle;
    if cx.background_executor().is_test() {
        return None;
    }
    let native = window.update(cx, |_, window, _| {
        match window.platform_window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
            _ => None,
        }
    });
    native.ok().flatten()
}

#[cfg(not(target_os = "windows"))]
fn native_window(_: AnyWindowHandle, _: &mut AsyncApp) -> Option<isize> {
    None
}

#[cfg(target_os = "windows")]
fn paint_now(window: isize) {
    const INVALIDATE: u32 = 0x1;
    const UPDATE_NOW: u32 = 0x100;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn RedrawWindow(window: isize, part: *const u8, region: isize, flags: u32) -> i32;
    }
    // SAFETY: An invalid or destroyed HWND is safely ignored by Win32; null rect/region invalidates
    // the full client area and paints synchronously through the window's own `WM_PAINT` guard.
    unsafe { RedrawWindow(window, std::ptr::null(), 0, INVALIDATE | UPDATE_NOW) };
}

#[cfg(not(target_os = "windows"))]
fn paint_now(_: isize) {}
