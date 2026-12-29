//! Win32 system version, memory, fixed-drive, CPU time, uptime, and hostname calls.

use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, FILETIME, SYSTEMTIME};
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows_sys::Win32::System::SystemInformation::{
    ComputerNameDnsHostname, ComputerNameNetBIOS, GetComputerNameExW, GetTickCount64,
    GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::GetSystemTimes;
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use crate::{from_wide_null, to_wide};

const DRIVE_FIXED: u32 = 3;

/// Windows product name and build number read from the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsVersionInfo {
    pub product_name: String,
    pub build_number: String,
}

/// Physical memory totals in bytes from `GlobalMemoryStatusEx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryInfo {
    pub total_bytes: u64,
    pub avail_bytes: u64,
}

/// Capacity for one fixed logical drive (`DRIVE_FIXED`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicalDriveInfo {
    pub device_id: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

/// Cumulative system CPU ticks (100 ns units) from `GetSystemTimes`.
/// Note: on Windows, `kernel` includes `idle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTimes {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

impl CpuTimes {
    /// Computes busy CPU percentage over the interval since `prev`.
    pub fn busy_percent_since(self, prev: Self) -> Option<f64> {
        let d_idle = self.idle.checked_sub(prev.idle)?;
        let d_kernel = self.kernel.checked_sub(prev.kernel)?;
        let d_user = self.user.checked_sub(prev.user)?;
        let total = d_kernel.checked_add(d_user)?;
        if total == 0 {
            return None;
        }
        let busy = d_kernel.saturating_sub(d_idle).saturating_add(d_user);
        Some(((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0))
    }
}

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: `self.0` was opened by `RegOpenKeyExW` and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn query_reg_string(key: &RegKey, value_name: &str) -> io::Result<String> {
    let name_w = to_wide(value_name);
    let mut kind = 0u32;
    let mut bytes = 0u32;
    // SAFETY: `key.0` is an open registry handle, `name_w` is NUL-terminated,
    // and passing a null data pointer queries the required byte size only.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            null_mut(),
            &mut kind,
            null_mut(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    if kind != REG_SZ || bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "registry value is not a non-empty string",
        ));
    }
    let units = (bytes as usize).div_ceil(2);
    let mut buf = vec![0u16; units];
    let mut out_bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` has `out_bytes` writable bytes and outlives the call;
    // Windows writes at most `out_bytes` bytes and updates `out_bytes`.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            null_mut(),
            &mut kind,
            buf.as_mut_ptr().cast(),
            &mut out_bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let read_units = (out_bytes as usize / 2).min(buf.len());
    Ok(from_wide_null(&buf[..read_units]).trim().to_owned())
}

/// Reads Windows product name and build number from
/// `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion`.
pub fn read_os_version() -> io::Result<OsVersionInfo> {
    let subkey = to_wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let mut raw: HKEY = null_mut();
    // SAFETY: `subkey` is NUL-terminated and `raw` is a valid out pointer;
    // on success `RegKey` owns and closes `raw` on drop.
    let status =
        unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut raw) };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let key = RegKey(raw);
    let mut product_name = query_reg_string(&key, "ProductName").unwrap_or_default();
    let build_number = query_reg_string(&key, "CurrentBuildNumber")
        .or_else(|_| query_reg_string(&key, "CurrentBuild"))
        .unwrap_or_default();
    if let Ok(build_num) = build_number.parse::<u32>()
        && build_num >= 22000
        && let Some(rest) = product_name.strip_prefix("Windows 10")
    {
        product_name = format!("Windows 11{rest}");
    }
    Ok(OsVersionInfo {
        product_name,
        build_number,
    })
}

/// Reads total and available physical memory in bytes.
pub fn read_memory_info() -> io::Result<MemoryInfo> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };
    // SAFETY: `status` is initialized with `dwLength` set to its exact byte
    // size and remains exclusively borrowed for the duration of the call.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(MemoryInfo {
        total_bytes: status.ullTotalPhys,
        avail_bytes: status.ullAvailPhys,
    })
}

/// Reads capacity metrics for all fixed logical drives (`DRIVE_FIXED`).
pub fn read_fixed_drives() -> io::Result<Vec<LogicalDriveInfo>> {
    // SAFETY: passing length 0 and a null buffer queries the required UTF-16
    // element count for the multi-string drive list.
    let needed = unsafe { GetLogicalDriveStringsW(0, null_mut()) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u16; needed as usize + 1];
    // SAFETY: `buf` has capacity `buf.len()` UTF-16 units and `len` matches.
    let written = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) };
    if written == 0 {
        return Err(io::Error::last_os_error());
    }
    let slice = &buf[..(written as usize).min(buf.len())];
    let mut drives = Vec::new();
    for entry in slice.split(|&unit| unit == 0) {
        if entry.is_empty() {
            continue;
        }
        let mut root = entry.to_vec();
        root.push(0);
        // SAFETY: `root` is NUL-terminated and outlives the call.
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            continue;
        }
        let mut avail = 0u64;
        let mut total = 0u64;
        let mut free = 0u64;
        // SAFETY: `root` is NUL-terminated; all three out pointers point to
        // distinct initialized `u64` locals.
        let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free) };
        if ok == 0 || total == 0 {
            continue;
        }
        let label = String::from_utf16_lossy(entry);
        let device_id = label.trim_end_matches(['\\', '/']).to_owned();
        drives.push(LogicalDriveInfo {
            device_id,
            total_bytes: total,
            free_bytes: avail.min(total),
        });
    }
    Ok(drives)
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

/// Reads cumulative idle, kernel, and user CPU times from `GetSystemTimes`.
pub fn read_system_cpu_times() -> io::Result<CpuTimes> {
    let mut idle = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut kernel = idle;
    let mut user = idle;
    // SAFETY: all three pointers refer to distinct initialized `FILETIME` locals.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(CpuTimes {
        idle: filetime_to_u64(idle),
        kernel: filetime_to_u64(kernel),
        user: filetime_to_u64(user),
    })
}

/// Returns system uptime in whole seconds from `GetTickCount64`.
pub fn uptime_seconds() -> u64 {
    // SAFETY: `GetTickCount64` takes no arguments and has no preconditions.
    unsafe { GetTickCount64() / 1000 }
}

fn computer_name_kind(kind: i32) -> io::Result<String> {
    let mut size = 0u32;
    // SAFETY: null buffer with size 0 queries the required UTF-16 length.
    unsafe { GetComputerNameExW(kind, null_mut(), &mut size) };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u16; size as usize];
    // SAFETY: `buf` holds `size` writable UTF-16 elements and outlives the call.
    if unsafe { GetComputerNameExW(kind, buf.as_mut_ptr(), &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(from_wide_null(&buf[..(size as usize).min(buf.len())])
        .trim()
        .to_owned())
}

/// Local calendar date and wall-clock hour/minute on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDateTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

/// Converts a Unix timestamp (seconds since 1970-01-01 UTC) to local wall-clock time
/// using the active Windows time zone and DST rules for that instant.
pub fn local_date_time(unix_seconds: i64) -> Option<LocalDateTime> {
    const WINDOWS_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;
    const TICKS_PER_SEC: u64 = 10_000_000;
    let secs = u64::try_from(unix_seconds.checked_add(WINDOWS_EPOCH_OFFSET_SECS)?).ok()?;
    let ticks = secs.checked_mul(TICKS_PER_SEC)?;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    // SAFETY: `ft` and `utc` are valid initialized stack structs for the call.
    if unsafe { FileTimeToSystemTime(&ft, &mut utc) } == 0 {
        return None;
    }
    let mut local = utc;
    // SAFETY: null time-zone pointer selects the machine's active local time zone;
    // `utc` and `local` are distinct initialized `SYSTEMTIME` structs.
    if unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) } == 0 {
        return None;
    }
    Some(LocalDateTime {
        year: i32::from(local.wYear),
        month: local.wMonth as u8,
        day: local.wDay as u8,
        hour: local.wHour as u8,
        minute: local.wMinute as u8,
    })
}

/// Reads the DNS host name, falling back to the NetBIOS computer name.
pub fn computer_name() -> io::Result<String> {
    if let Ok(name) = computer_name_kind(ComputerNameDnsHostname)
        && !name.is_empty()
    {
        return Ok(name);
    }
    computer_name_kind(ComputerNameNetBIOS)
}
