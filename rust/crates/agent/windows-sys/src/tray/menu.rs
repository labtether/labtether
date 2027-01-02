//! The menu of the icon.

use std::io;
use std::ptr::null;

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetSystemMetrics, HMENU, MF_STRING,
    SM_MENUDROPALIGNMENT, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTALIGN, TPM_RIGHTBUTTON, TPM_VERTICAL, TPMPARAMS, TrackPopupMenuEx, WM_NULL,
};

use super::{IconPlace, post};
use crate::to_wide;

/// Entries to choose one from. Windows draws it.
pub struct Menu(HMENU);

impl Menu {
    pub fn new(entries: &[&str]) -> io::Result<Self> {
        // SAFETY: the call takes nothing and returns a handle or null.
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return Err(io::Error::last_os_error());
        }
        let menu = Self(menu);
        for (index, entry) in entries.iter().enumerate() {
            let text = to_wide(entry);
            // SAFETY: the menu is open, and the text ends with a zero; Windows copies it.
            if unsafe { AppendMenuW(menu.0, MF_STRING, index + 1, text.as_ptr()) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(menu)
    }

    /// Waits for the choice: the index of the entry, or `None` when nothing was chosen.
    pub fn ask(&self, window: HWND, at: (i32, i32), beside: Option<IconPlace>) -> Option<usize> {
        // Otherwise the menu stays open after a click elsewhere.
        // SAFETY: the window belongs to this thread.
        unsafe { SetForegroundWindow(window) };
        // SAFETY: the call takes a number and returns one.
        let is_right = unsafe { GetSystemMetrics(SM_MENUDROPALIGNMENT) } != 0;
        let side = if is_right { TPM_RIGHTALIGN } else { 0 };
        let flags =
            side | TPM_BOTTOMALIGN | TPM_VERTICAL | TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY;
        // The menu does not cover the icon.
        let around = beside.map(|icon| TPMPARAMS {
            cbSize: size_of::<TPMPARAMS>() as u32,
            rcExclude: RECT {
                left: icon.left,
                top: icon.top,
                right: icon.right,
                bottom: icon.bottom,
            },
        });
        let around = around.as_ref().map_or(null(), std::ptr::from_ref);
        // SAFETY: menu and window belong to this thread; `around` is null or lives across the call.
        let chosen = unsafe { TrackPopupMenuEx(self.0, flags, at.0, at.1, window, around) };
        // Windows asks for one more message, or the next menu closes at once.
        post(window, WM_NULL);
        usize::try_from(chosen).ok()?.checked_sub(1)
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        // SAFETY: this is the only owner, and no window has the menu.
        unsafe { DestroyMenu(self.0) };
    }
}
