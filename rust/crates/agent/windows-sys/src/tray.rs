//! An icon beside the clock, with its menu. It lives on a thread of its own, so that a slow
//! Explorer never holds up the app, and an open menu does not, either.

mod menu;
mod taskbar;

use std::cell::{Cell, RefCell};
use std::io;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETFOCUS,
    NIM_SETVERSION, NIN_SELECT, NINF_KEY, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, NOTIFYICONDATAW_0, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    FindWindowW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, KillTimer, MSG,
    PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetTimer, WM_APP,
    WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};

use self::menu::Menu;
use self::taskbar::{Icon, icon_size, taskbar_dpi, taskbar_is_light};
use crate::to_wide;

/// Windows keeps what the person chose for the icon under this number and the path of the app.
const ICON: u32 = 1;

const FROM_ICON: u32 = WM_APP + 1;
const SHOW: u32 = WM_APP + 2;
const OPEN: u32 = WM_APP + 3;
const STOP: u32 = WM_APP + 4;

const AGAIN: usize = 1;
/// Explorer takes a moment to follow a new theme or scaling.
const SETTLED_MS: u32 = 700;
/// How often a taskbar that is not there yet is asked again, and how many times. After that it
/// says so itself when it comes.
const RETRY_MS: u32 = 2_000;
const RETRIES: u32 = 60;

/// Enter on the icon arrives twice.
const SAME_KEY: Duration = Duration::from_millis(250);

/// A place on the screen in pixels, and the scaling there: 96 is 100 %.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconPlace {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub dpi: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconEvent {
    /// A click, Enter, or another start of the app.
    Open(Option<IconPlace>),
    /// The entry of the menu with this index.
    Chosen(usize),
    /// Another program asks the app to close, such as its installer.
    Close,
}

pub struct IconSetup {
    /// The name that [`open_other`] finds the app by.
    pub name: &'static str,
    /// What the icon is called, whatever it shows.
    pub title: &'static str,
    pub menu: &'static [&'static str],
    /// Draws the picture with this number, for a light or a dark taskbar: blue, green, red and
    /// opacity of each pixel, row by row from the top.
    pub paint: fn(picture: u8, size: u32, is_light: bool) -> Vec<[u8; 4]>,
    pub tell: Box<dyn Fn(IconEvent) + Send>,
}

/// The icon is gone when this is dropped.
pub struct TrayIcon {
    window: isize,
    shown: Arc<Mutex<Option<Shown>>>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Clone)]
struct Shown {
    picture: u8,
    words: String,
}

impl TrayIcon {
    /// The icon appears with the first [`show`](Self::show).
    pub fn start(setup: IconSetup) -> io::Result<Self> {
        let shown = Arc::new(Mutex::new(None));
        let (sender, ready) = channel();
        let thread = std::thread::Builder::new().name("tray".to_owned()).spawn({
            let shown = Arc::clone(&shown);
            move || run(setup, shown, &sender)
        })?;
        let window = ready
            .recv()
            .map_err(|_| io::Error::other("the thread of the icon ended"))??;
        Ok(Self {
            window,
            shown,
            thread: Some(thread),
        })
    }

    pub fn show(&self, picture: u8, words: &str) {
        let words = words.to_owned();
        *self.shown.lock().unwrap_or_else(PoisonError::into_inner) = Some(Shown { picture, words });
        post(self.window as HWND, SHOW);
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        post(self.window as HWND, STOP);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Tells the app with this name in the same session to open, and lets it come to the front.
/// False when it has no icon (yet).
pub fn open_other(name: &str) -> bool {
    let name = to_wide(name);
    // SAFETY: the name ends with a zero, and the title may be missing.
    let window = unsafe { FindWindowW(name.as_ptr(), null()) };
    if window.is_null() {
        return false;
    }
    // SAFETY: the call takes a number. Without the right to do it, nothing happens.
    unsafe { AllowSetForegroundWindow(process_of(window)) };
    post(window, OPEN)
}

fn process_of(window: HWND) -> u32 {
    let mut process = 0;
    // SAFETY: Windows checks the handle and writes one number to `process`.
    unsafe { GetWindowThreadProcessId(window, &mut process) };
    process
}

/// The window in front, when it belongs to this program.
pub(crate) fn own_front_window() -> HWND {
    // SAFETY: the call takes nothing and returns a handle or null.
    let front = unsafe { GetForegroundWindow() };
    if process_of(front) == std::process::id() {
        front
    } else {
        null_mut()
    }
}

fn post(window: HWND, message: u32) -> bool {
    // SAFETY: Windows checks the handle; the message carries no address.
    unsafe { PostMessageW(window, message, 0, 0) != 0 }
}

/// What the thread of the icon knows. The menu runs its own loop, which comes back into
/// [`handle`], so nothing here stays borrowed across a call to Windows.
struct State {
    setup: IconSetup,
    shown: Arc<Mutex<Option<Shown>>>,
    taskbar_created: u32,
    icon: RefCell<Option<Icon>>,
    /// The taskbar has the icon and knows which messages it gets.
    is_there: Cell<bool>,
    retries: Cell<u32>,
    last_key: Cell<Option<Instant>>,
    menu_is_open: Cell<bool>,
}

thread_local! {
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
}

fn run(setup: IconSetup, shown: Arc<Mutex<Option<Shown>>>, ready: &Sender<io::Result<isize>>) {
    let name = to_wide(setup.name);
    let created = to_wide("TaskbarCreated");
    // SAFETY: the text ends with a zero and lives across the call.
    let taskbar_created = unsafe { RegisterWindowMessageW(created.as_ptr()) };
    let state = State {
        setup,
        shown,
        taskbar_created,
        icon: RefCell::new(None),
        is_there: Cell::new(false),
        retries: Cell::new(0),
        last_key: Cell::new(None),
        menu_is_open: Cell::new(false),
    };
    STATE.with(|it| *it.borrow_mut() = Some(Rc::new(state)));
    match hidden_window(&name) {
        Ok(window) => {
            let _ = ready.send(Ok(window as isize));
            follow_messages();
        }
        Err(error) => {
            let _ = ready.send(Err(error));
        }
    }
    STATE.with(|it| it.borrow_mut().take());
}

/// A window that nobody sees. It is no message-only window, because those do not hear that the
/// taskbar is new or that the theme changed.
fn hidden_window(name: &[u16]) -> io::Result<HWND> {
    // SAFETY: null asks for this program, which stays loaded.
    let program = unsafe { GetModuleHandleW(null()) };
    let class = WNDCLASSW {
        lpfnWndProc: Some(handle),
        hInstance: program,
        lpszClassName: name.as_ptr(),
        ..WNDCLASSW::default()
    };
    // SAFETY: `class` and the name in it live across the call, and `handle` as long as the program.
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the class was registered above; everything that is null may be.
    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            name.as_ptr(),
            name.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            program,
            null(),
        )
    };
    if window.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(window)
}

fn follow_messages() {
    let mut message = MSG::default();
    loop {
        // SAFETY: Windows writes the message to `message`, which lives across the call.
        let more = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if more <= 0 {
            return;
        }
        // SAFETY: `message` was filled by the call above.
        unsafe { DispatchMessageW(&message) };
    }
}

unsafe extern "system" fn handle(
    window: HWND,
    message: u32,
    wide: WPARAM,
    long: LPARAM,
) -> LRESULT {
    let state = STATE.try_with(|it| it.borrow().clone()).ok().flatten();
    if state.is_some_and(|state| state.take(window, message, wide, long)) {
        return 0;
    }
    // SAFETY: Windows called with these values and expects them here.
    unsafe { DefWindowProcW(window, message, wide, long) }
}

impl State {
    /// True when nothing else has to happen with the message.
    fn take(&self, window: HWND, message: u32, wide: WPARAM, long: LPARAM) -> bool {
        match message {
            FROM_ICON => self.touched(window, wide, long),
            SHOW => self.put(window),
            OPEN => self.open(window),
            STOP => {
                // SAFETY: the window belongs to this thread.
                unsafe { DestroyWindow(window) };
            }
            WM_TIMER if wide == AGAIN => {
                // SAFETY: the timer was set for this window by this thread.
                unsafe { KillTimer(window, AGAIN) };
                self.put(window);
            }
            WM_CLOSE => (self.setup.tell)(IconEvent::Close),
            WM_DESTROY => {
                notify(NIM_DELETE, &data(window));
                // SAFETY: the call takes a number and ends the loop of this thread.
                unsafe { PostQuitMessage(0) };
            }
            WM_SETTINGCHANGE | WM_DPICHANGED | WM_DISPLAYCHANGE => {
                again_in(window, SETTLED_MS);
                return false;
            }
            _ if message == self.taskbar_created => {
                self.is_there.set(false);
                self.retries.set(0);
                self.put(window);
            }
            _ => return false,
        }
        true
    }

    fn touched(&self, window: HWND, wide: WPARAM, long: LPARAM) {
        const BY_KEY: u32 = NIN_SELECT | NINF_KEY;
        match long as u32 & 0xffff {
            NIN_SELECT => self.open(window),
            BY_KEY => {
                let last = self.last_key.replace(Some(Instant::now()));
                if last.is_none_or(|at| at.elapsed() > SAME_KEY) {
                    self.open(window);
                }
            }
            WM_CONTEXTMENU => {
                let (x, y) = (wide as u16 as i16, (wide >> 16) as u16 as i16);
                self.ask(window, (i32::from(x), i32::from(y)));
            }
            _ => {}
        }
    }

    fn open(&self, window: HWND) {
        (self.setup.tell)(IconEvent::Open(place(window)));
    }

    /// Shows the menu and waits for the choice.
    fn ask(&self, window: HWND, at: (i32, i32)) {
        if self.menu_is_open.replace(true) {
            return;
        }
        let chosen = Menu::new(self.setup.menu).map(|menu| menu.ask(window, at, place(window)));
        self.menu_is_open.set(false);
        match chosen {
            Ok(Some(entry)) => (self.setup.tell)(IconEvent::Chosen(entry)),
            // After Escape the keyboard goes back to the icon. After a click elsewhere it stays
            // with what was clicked.
            Ok(None) if own_front_window() == window => {
                notify(NIM_SETFOCUS, &data(window));
            }
            Ok(None) | Err(_) => {}
        }
    }

    /// Brings the icon to the taskbar as it should look now.
    fn put(&self, window: HWND) {
        let shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(shown) = shown.clone() else { return };
        let size = icon_size();
        let pixels = (self.setup.paint)(shown.picture, size as u32, taskbar_is_light());
        let icon = match Icon::new(size, &pixels) {
            Ok(icon) => icon,
            Err(_) => return again_in(window, RETRY_MS),
        };
        let mut data = data(window);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = FROM_ICON;
        data.hIcon = icon.0;
        say(&mut data, &shown.words);
        // An icon can be there although adding it took too long and failed.
        if !notify(NIM_MODIFY, &data) {
            self.is_there.set(false);
            // Windows keeps the first words as the name of the icon, for its settings and for
            // those who listen to the screen. They must not say how things were at the start.
            let mut first = data;
            say(&mut first, self.setup.title);
            notify(NIM_ADD, &first);
        }
        if !self.is_there.get() {
            self.is_there.set(notify(NIM_SETVERSION, &data));
            notify(NIM_MODIFY, &data);
        }
        self.icon.replace(Some(icon));
        if self.is_there.get() {
            self.retries.set(0);
        } else if self.retries.get() < RETRIES {
            self.retries.set(self.retries.get() + 1);
            again_in(window, RETRY_MS);
        }
    }
}

fn again_in(window: HWND, milliseconds: u32) {
    // SAFETY: the window belongs to this thread and gets the message, as no function is given.
    unsafe { SetTimer(window, AGAIN, milliseconds, None) };
}

fn data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ICON,
        Anonymous: NOTIFYICONDATAW_0 {
            uVersion: NOTIFYICON_VERSION_4,
        },
        ..NOTIFYICONDATAW::default()
    }
}

/// Puts the words in the place for them, as far as they fit.
fn say(data: &mut NOTIFYICONDATAW, words: &str) {
    data.szTip = [0; 128];
    for (to, from) in data.szTip[..127].iter_mut().zip(words.encode_utf16()) {
        *to = from;
    }
}

fn notify(message: NOTIFY_ICON_MESSAGE, data: &NOTIFYICONDATAW) -> bool {
    // SAFETY: `data` says how large it is, and its texts end with a zero.
    unsafe { Shell_NotifyIconW(message, data) != 0 }
}

fn place(window: HWND) -> Option<IconPlace> {
    let icon = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: window,
        uID: ICON,
        ..NOTIFYICONIDENTIFIER::default()
    };
    let mut at = RECT::default();
    // SAFETY: `icon` says how large it is, and Windows writes the place to `at`.
    let result = unsafe { Shell_NotifyIconGetRect(&icon, &mut at) };
    (result == 0 && at.right > at.left).then(|| IconPlace {
        left: at.left,
        top: at.top,
        right: at.right,
        bottom: at.bottom,
        dpi: taskbar_dpi(),
    })
}
