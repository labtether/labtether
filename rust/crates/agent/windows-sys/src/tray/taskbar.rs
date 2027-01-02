//! What the taskbar wants an icon to look like.

use std::ffi::c_void;
use std::io;
use std::ptr::{null, null_mut};

use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIcon, DestroyIcon, FindWindowW, HICON, SM_CXSMICON,
};

use crate::to_wide;

/// The scaling of the taskbar: 96 is 100 %.
pub fn taskbar_dpi() -> u32 {
    let name = to_wide("Shell_TrayWnd");
    // SAFETY: the name ends with a zero, and the title may be missing.
    let taskbar = unsafe { FindWindowW(name.as_ptr(), null()) };
    // SAFETY: Windows checks the handle and answers 0 for one that is null or gone.
    let dpi = unsafe { GetDpiForWindow(taskbar) };
    if dpi != 0 {
        return dpi;
    }
    // SAFETY: the call takes nothing and returns a number.
    unsafe { GetDpiForSystem() }
}

/// The taskbar has its own colour, apart from the one of the apps.
pub fn taskbar_is_light() -> bool {
    let key = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = to_wide("SystemUsesLightTheme");
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: both names end with a zero, and `size` is the size of `value`.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut value).cast::<c_void>(),
            &mut size,
        )
    };
    result == 0 && value != 0
}

/// How many pixels an icon has there in each direction.
pub fn icon_size() -> i32 {
    // SAFETY: the call takes two numbers and returns one.
    unsafe { GetSystemMetricsForDpi(SM_CXSMICON, taskbar_dpi()) }.max(16)
}

/// A picture that the taskbar can show.
pub struct Icon(pub HICON);

impl Icon {
    pub fn new(size: i32, pixels: &[[u8; 4]]) -> io::Result<Self> {
        let side = size as usize;
        if pixels.len() != side * side {
            return Err(io::Error::other("the icon has another size"));
        }
        // One bit for each pixel in rows of 16 bits. The opacity of the pixels decides.
        let mask = vec![0u8; side.div_ceil(16) * 2 * side];
        // SAFETY: the mask and the pixels have the size that the numbers say.
        let icon = unsafe {
            CreateIcon(
                null_mut(),
                size,
                size,
                1,
                32,
                mask.as_ptr(),
                pixels.as_ptr().cast(),
            )
        };
        if icon.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(icon))
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: this is the only owner, and the taskbar has a copy of its own.
        unsafe { DestroyIcon(self.0) };
    }
}
