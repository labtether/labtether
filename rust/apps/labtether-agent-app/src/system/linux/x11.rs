//! What GPUI leaves to us on X11: where the bar ends, and the keyboard for the panel. No window
//! manager looks after a window like the panel, so without this it would not hear Escape and
//! would stay open when somebody clicks beside it.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xinput::{ConnectionExt as _, EventMask as InputMask, XIEventMask};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, EventMask,
    InputFocus, MapState, Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::{CURRENT_TIME, NONE};

use super::super::Anchor;

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

/// The device number that means every mouse and keyboard that the person sees as one.
const ALL_MASTERS: u16 = 1;
const INPUT_VERSION: (u16, u16) = (2, 2);
/// Says to the window manager that a person wants this, not a program.
const BY_THE_PERSON: u32 = 2;
const DRAWN_WITHIN: Duration = Duration::from_secs(3);
const SETTLED: Duration = Duration::from_millis(40);
const LOOK_AGAIN: Duration = Duration::from_millis(8);

/// A part of the screen in its own pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Area {
    const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        }
    }

    fn has(self, x: f32, y: f32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }

    /// The part that both have, or this one when they have none.
    fn within(self, other: Self) -> Self {
        let both = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        if both.left < both.right && both.top < both.bottom {
            both
        } else {
            self
        }
    }
}

fn connect() -> Outcome<(RustConnection, Window, Area)> {
    let (connection, screen) = x11rb::connect(None)?;
    let screen = &connection.setup().roots[screen];
    let (root, width, height) = (screen.root, screen.width_in_pixels, screen.height_in_pixels);
    let all = Area::new(0.0, 0.0, width.into(), height.into());
    Ok((connection, root, all))
}

/// The monitor with this point, without the bars, and the width of the whole screen.
pub fn free_area(x: f32, y: f32) -> Outcome<(Area, f32)> {
    let (connection, root, all) = connect()?;
    let monitors = connection.randr_get_monitors(root, true)?.reply()?;
    let monitor = monitors
        .monitors
        .iter()
        .map(|it| Area::new(it.x.into(), it.y.into(), it.width.into(), it.height.into()))
        .find(|monitor| monitor.has(x, y))
        .unwrap_or(all);
    let free = work_area(&connection, root)?.unwrap_or(monitor);
    Ok((monitor.within(free), all.right))
}

/// What the window manager says is left beside the bars.
fn work_area(connection: &RustConnection, root: Window) -> Outcome<Option<Area>> {
    let numbers = root_numbers(connection, root, b"_NET_WORKAREA", AtomEnum::CARDINAL)?;
    let Some(&[x, y, width, height]) = numbers.first_chunk() else {
        return Ok(None);
    };
    Ok(Some(Area::new(
        x as f32,
        y as f32,
        width as f32,
        height as f32,
    )))
}

/// What the window manager has written on the root window.
fn root_numbers(
    connection: &RustConnection,
    root: Window,
    name: &[u8],
    kind: AtomEnum,
) -> Outcome<Vec<u32>> {
    let name = connection.intern_atom(true, name)?.reply()?.atom;
    if name == NONE {
        return Ok(Vec::new());
    }
    let found = connection
        .get_property(false, root, name, kind, 0, 4)?
        .reply()?;
    Ok(found.value32().into_iter().flatten().collect())
}

/// Where the pointer is, in an X11 session.
pub fn pointer() -> Option<Anchor> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty()) {
        return None;
    }
    let (connection, root, _) = connect().ok()?;
    let at = connection.query_pointer(root).ok()?.reply().ok()?;
    Some(Anchor {
        x: at.root_x.into(),
        y: at.root_y.into(),
        width: 0.0,
        height: 0.0,
    })
}

/// Who has the keyboard, and which window is the active one.
#[derive(Debug, Clone, Copy)]
struct Keyboard {
    focus: Window,
    active: Window,
}

static BEFORE: Mutex<Option<Keyboard>> = Mutex::new(None);

/// Call this before the panel opens: the window manager takes the keyboard from the others as
/// soon as the panel asks for it.
pub fn remember_keyboard() {
    let found = || -> Outcome<Keyboard> {
        let (connection, root, _) = connect()?;
        let focus = connection.get_input_focus()?.reply()?.focus;
        let active = active_window(&connection, root)?;
        Ok(Keyboard { focus, active })
    };
    *BEFORE.lock().unwrap_or_else(PoisonError::into_inner) = found().ok();
}

/// Gives the panel the keyboard until somebody presses a button beside it, and then gives the
/// keyboard back. The panel closes itself when it loses the keyboard.
pub fn hold(panel: Window) -> Outcome<()> {
    let (connection, root, _) = connect()?;
    let watch = ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY);
    connection
        .change_window_attributes(panel, &watch)?
        .check()?;
    let started = Instant::now();
    while connection.get_window_attributes(panel)?.reply()?.map_state != MapState::VIEWABLE {
        if started.elapsed() > DRAWN_WITHIN {
            return Err("the panel did not appear".into());
        }
        std::thread::sleep(LOOK_AGAIN);
    }
    connection
        .xinput_xi_query_version(INPUT_VERSION.0, INPUT_VERSION.1)?
        .reply()?;
    let presses = InputMask {
        deviceid: ALL_MASTERS,
        mask: vec![XIEventMask::RAW_BUTTON_PRESS],
    };
    connection
        .xinput_xi_select_events(root, &[presses])?
        .check()?;
    connection
        .set_input_focus(InputFocus::PARENT, panel, CURRENT_TIME)?
        .check()?;
    let is_click = loop {
        match connection.wait_for_event()? {
            Event::UnmapNotify(event) if event.window == panel => break false,
            Event::DestroyNotify(event) if event.window == panel => break false,
            Event::XinputRawButtonPress(_) if is_beside(&connection, root, panel)? => break true,
            _ => {}
        }
    };
    // The window manager first moves the keyboard to a place of its own.
    std::thread::sleep(SETTLED);
    let Some(before) = *BEFORE.lock().unwrap_or_else(PoisonError::into_inner) else {
        return Ok(());
    };
    let now = active_window(&connection, root)?;
    // Without a click Xfce gives the keyboard to one of its bars. Others who took it keep it.
    let is_left_over = now == NONE || !is_click && is_furniture(&connection, now)?;
    if !is_left_over && now != before.active {
        return Ok(());
    }
    if before.active == NONE {
        connection
            .set_input_focus(InputFocus::PARENT, before.focus, CURRENT_TIME)?
            .ignore_error();
    } else {
        // Window managers take the keyboard back from a window that they did not choose.
        let data = [BY_THE_PERSON, CURRENT_TIME, NONE, 0, 0];
        let name = connection
            .intern_atom(false, b"_NET_ACTIVE_WINDOW")?
            .reply()?
            .atom;
        let wish = ClientMessageEvent::new(32, before.active, name, data);
        let to = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        connection.send_event(false, root, to, wish)?.check()?;
    }
    connection.flush()?;
    Ok(())
}

/// Whether this window is a bar of the desktop or its background.
fn is_furniture(connection: &RustConnection, window: Window) -> Outcome<bool> {
    let atom = |name| -> Outcome<u32> { Ok(connection.intern_atom(false, name)?.reply()?.atom) };
    let kinds = [
        atom(b"_NET_WM_WINDOW_TYPE_DOCK")?,
        atom(b"_NET_WM_WINDOW_TYPE_DESKTOP")?,
    ];
    let name = atom(b"_NET_WM_WINDOW_TYPE")?;
    let found = connection
        .get_property(false, window, name, AtomEnum::ATOM, 0, 8)?
        .reply()?;
    Ok(found
        .value32()
        .into_iter()
        .flatten()
        .any(|it| kinds.contains(&it)))
}

/// The window that the window manager calls the active one.
fn active_window(connection: &RustConnection, root: Window) -> Outcome<Window> {
    let numbers = root_numbers(connection, root, b"_NET_ACTIVE_WINDOW", AtomEnum::WINDOW)?;
    Ok(numbers.first().copied().unwrap_or(NONE))
}

fn is_beside(connection: &RustConnection, root: Window, panel: Window) -> Outcome<bool> {
    let at = connection.query_pointer(root)?.reply()?;
    let Ok(size) = connection.get_geometry(panel)?.reply() else {
        return Ok(true);
    };
    let area = Area::new(
        size.x.into(),
        size.y.into(),
        size.width.into(),
        size.height.into(),
    );
    Ok(!area.has(at.root_x.into(), at.root_y.into()))
}
