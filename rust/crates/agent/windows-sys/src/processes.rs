//! Win32 process snapshot, memory/CPU queries, and parent-PID liveness probe.

use std::io;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};

use crate::from_wide_null;

/// Summary of one running Windows process.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub name: String,
    pub working_set_bytes: u64,
    pub cpu_seconds: f64,
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is an owned Win32 handle closed once on drop.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

fn process_usage(pid: u32) -> (u64, f64) {
    if pid == 0 {
        return (0, 0.0);
    }
    // SAFETY: requests limited query access on a numeric PID; non-null handle
    // is owned and closed by `OwnedHandle`.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return (0, 0.0);
    }
    let handle = OwnedHandle(raw);

    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        PageFaultCount: 0,
        PeakWorkingSetSize: 0,
        WorkingSetSize: 0,
        QuotaPeakPagedPoolUsage: 0,
        QuotaPagedPoolUsage: 0,
        QuotaPeakNonPagedPoolUsage: 0,
        QuotaNonPagedPoolUsage: 0,
        PagefileUsage: 0,
        PeakPagefileUsage: 0,
    };
    // SAFETY: `handle.0` is valid with limited query access; `counters.cb`
    // matches `size_of::<PROCESS_MEMORY_COUNTERS>()`.
    let ws = if unsafe {
        GetProcessMemoryInfo(
            handle.0,
            &mut counters,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    } != 0
    {
        counters.WorkingSetSize as u64
    } else {
        0
    };

    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: `handle.0` is valid and all four `FILETIME` out pointers are distinct.
    let cpu =
        if unsafe { GetProcessTimes(handle.0, &mut created, &mut exited, &mut kernel, &mut user) }
            != 0
        {
            let ticks = filetime_to_u64(kernel).saturating_add(filetime_to_u64(user));
            ticks as f64 / 10_000_000.0
        } else {
            0.0
        };
    (ws, cpu)
}

/// Lists top running Windows processes sorted by working set descending, then
/// PID ascending, truncated to `max_rows`.
pub fn list_processes(max_rows: usize) -> io::Result<Vec<ProcessEntry>> {
    if max_rows == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: takes a process snapshot with no inherited handles.
    let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw_snap == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snap = OwnedHandle(raw_snap);

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        cntUsage: 0,
        th32ProcessID: 0,
        th32DefaultHeapID: 0,
        th32ModuleID: 0,
        cntThreads: 0,
        th32ParentProcessID: 0,
        pcPriClassBase: 0,
        dwFlags: 0,
        szExeFile: [0u16; 260],
    };

    // SAFETY: `snap.0` is a valid snapshot handle and `entry.dwSize` is set.
    if unsafe { Process32FirstW(snap.0, &mut entry) } == 0 {
        return Ok(Vec::new());
    }

    let mut rows = Vec::new();
    loop {
        let name = from_wide_null(&entry.szExeFile).trim().to_owned();
        if !name.is_empty() {
            let (working_set_bytes, cpu_seconds) = process_usage(entry.th32ProcessID);
            rows.push(ProcessEntry {
                pid: entry.th32ProcessID,
                name,
                working_set_bytes,
                cpu_seconds,
            });
        }
        // SAFETY: `snap.0` is the same live snapshot and `entry.dwSize` remains set.
        if unsafe { Process32NextW(snap.0, &mut entry) } == 0 {
            break;
        }
    }

    rows.sort_by(|a, b| {
        b.working_set_bytes
            .cmp(&a.working_set_bytes)
            .then_with(|| a.pid.cmp(&b.pid))
    });
    rows.truncate(max_rows);
    Ok(rows)
}

/// Checks whether `pid` is still alive without spawning `tasklist.exe`.
/// Treats `ERROR_ACCESS_DENIED` as alive (matches Unix `EPERM`).
pub fn probe_parent_pid(pid: u32) -> Result<(), String> {
    if pid == 0 {
        return Err("invalid process ID".to_owned());
    }
    // SAFETY: requests wait/query access on a numeric PID; non-null handle is
    // owned and closed by `OwnedHandle`.
    let raw = unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
            return Ok(());
        }
        return Err(err.to_string());
    }
    let handle = OwnedHandle(raw);
    // SAFETY: `handle.0` was opened with `SYNCHRONIZE`; timeout 0 polls liveness.
    let wait = unsafe { WaitForSingleObject(handle.0, 0) };
    if wait == WAIT_TIMEOUT {
        Ok(())
    } else {
        Err("process exited".to_owned())
    }
}
