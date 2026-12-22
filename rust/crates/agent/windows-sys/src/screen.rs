//! Where the monitors are and that they stay on, what the pointer looks like, and whether the
//! clipboard changed.

use std::ffi::c_void;
use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows_sys::Win32::System::Power::{ES_DISPLAY_REQUIRED, SetThreadExecutionState};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, GetCursorInfo, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_NO, IDC_SIZEALL,
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, LoadCursorW,
};
use windows_sys::core::{BOOL, PCWSTR};

/// A monitor and its place among the others, in pixels. The first one starts at 0, 0 and others
/// may lie to the left of it or above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    pub handle: *mut c_void,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub fn monitors() -> io::Result<Vec<Monitor>> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    let list: *mut Vec<HMONITOR> = &mut handles;
    // SAFETY: `add` gets the address of `handles`, which lives across the call and which nothing
    // else uses in the meantime.
    let done =
        unsafe { EnumDisplayMonitors(null_mut(), std::ptr::null(), Some(add), list as LPARAM) };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    // One that is gone by now has no place.
    Ok(handles.into_iter().filter_map(place).collect())
}

unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
    // SAFETY: `monitors` passes the address of its list, which nothing else uses during the call.
    let list = unsafe { &mut *(list as *mut Vec<HMONITOR>) };
    list.push(monitor);
    1
}

fn place(handle: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    // SAFETY: `info` says how large it is, and Windows checks the handle.
    let done = unsafe { GetMonitorInfoW(handle, &mut info) };
    (done != 0).then_some(Monitor {
        handle,
        left: info.rcMonitor.left,
        top: info.rcMonitor.top,
        right: info.rcMonitor.right,
        bottom: info.rcMonitor.bottom,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerShape {
    /// Also for one that a program drew itself.
    Other,
    Text,
    Hand,
    Cross,
    Move,
    ResizeAcross,
    ResizeDown,
    ResizeFalling,
    ResizeRising,
    NotAllowed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pointer {
    pub x: i32,
    pub y: i32,
    pub shape: PointerShape,
}

/// `None` when the pointer is hidden or on a screen that this program may not see.
pub fn pointer() -> Option<Pointer> {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        flags: 0,
        hCursor: null_mut(),
        ptScreenPos: POINT { x: 0, y: 0 },
    };
    // SAFETY: `info` says how large it is and lives across the call.
    let done = unsafe { GetCursorInfo(&mut info) };
    if done == 0 || info.flags & CURSOR_SHOWING == 0 {
        return None;
    }
    let shapes: [(PCWSTR, PointerShape); 9] = [
        (IDC_IBEAM, PointerShape::Text),
        (IDC_HAND, PointerShape::Hand),
        (IDC_CROSS, PointerShape::Cross),
        (IDC_SIZEALL, PointerShape::Move),
        (IDC_SIZEWE, PointerShape::ResizeAcross),
        (IDC_SIZENS, PointerShape::ResizeDown),
        (IDC_SIZENWSE, PointerShape::ResizeFalling),
        (IDC_SIZENESW, PointerShape::ResizeRising),
        (IDC_NO, PointerShape::NotAllowed),
    ];
    let known = shapes.into_iter().find(|(name, _)| {
        // SAFETY: the name is one of Windows' own pointers, which Windows shares and keeps.
        let shared = unsafe { LoadCursorW(null_mut(), *name) };
        shared == info.hCursor
    });
    Some(Pointer {
        x: info.ptScreenPos.x,
        y: info.ptScreenPos.y,
        shape: known.map_or(PointerShape::Other, |(_, shape)| shape),
    })
}

/// Starts the time again after which Windows turns the monitors off. It does not turn them on.
pub fn stay_on() {
    // SAFETY: the call takes a number and returns one.
    unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED) };
}

/// Another number after each change of the clipboard.
pub fn clipboard_number() -> u32 {
    // SAFETY: the call takes nothing and only returns a number.
    unsafe { GetClipboardSequenceNumber() }
}
