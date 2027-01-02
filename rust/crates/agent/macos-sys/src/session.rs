//! What this program may do in the session of a person, and whether that session is locked.

use objc2_app_kit::NSPasteboard;
use objc2_core_foundation::{CFBoolean, CFDictionary, CFString};
use objc2_core_graphics::{
    CGPreflightPostEventAccess, CGPreflightScreenCaptureAccess, CGRequestPostEventAccess,
    CGRequestScreenCaptureAccess, CGSessionCopyCurrentDictionary,
};

pub fn may_record_screen() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// macOS asks the person once and lists this program in System Settings.
pub fn ask_to_record_screen() {
    CGRequestScreenCaptureAccess();
}

/// Whether the mouse and the keyboard may be used.
pub fn may_control() -> bool {
    CGPreflightPostEventAccess()
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    /// A `Boolean` of C. It takes nothing and only reads.
    safe fn AXIsProcessTrusted() -> u8;
}

/// Whether this program is switched on under Accessibility in System Settings.
pub fn is_in_accessibility() -> bool {
    AXIsProcessTrusted() != 0
}

/// macOS asks the person once and lists this program in System Settings.
pub fn ask_to_control() {
    CGRequestPostEventAccess();
}

/// Also when another person has the screen, or when this session has none.
pub fn is_locked() -> bool {
    let Some(session) = CGSessionCopyCurrentDictionary() else {
        return true;
    };
    let is = |name| flag(&session, name);
    is("CGSSessionScreenIsLocked") == Some(true) || is("kCGSSessionOnConsoleKey") == Some(false)
}

fn flag(session: &CFDictionary, name: &'static str) -> Option<bool> {
    let name = CFString::from_static_str(name);
    let name: *const CFString = &*name;
    // SAFETY: the keys of this dictionary are strings, and `name` lives across the call.
    let value = unsafe { session.value(name.cast()) };
    // SAFETY: under both names macOS keeps a boolean, or nothing. It belongs to the dictionary,
    // which lives until this function returns.
    let value = unsafe { value.cast::<CFBoolean>().as_ref() };
    value.map(CFBoolean::as_bool)
}

/// Another number after each change of the clipboard.
pub fn clipboard_number() -> isize {
    NSPasteboard::generalPasteboard().changeCount()
}
