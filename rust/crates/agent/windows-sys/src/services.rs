//! Win32 Service Control Manager (SCM) query, list, start, and stop calls.

use std::io;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, ERROR_SERVICE_CANNOT_ACCEPT_CTRL,
    ERROR_SERVICE_NOT_ACTIVE, ERROR_SERVICE_SPECIFIC_ERROR, ERROR_SUCCESS, GetLastError,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegFlushKey, RegOpenKeyExW,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfigW, CloseServiceHandle, ControlService, ENUM_SERVICE_STATUS_PROCESSW,
    EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
    QueryServiceConfigW, QueryServiceStatusEx, SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT,
    SC_MANAGER_ENUMERATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_CHANGE_CONFIG,
    SERVICE_CONTROL_STOP, SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATE_ALL, SERVICE_STATUS,
    SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_WIN32,
    StartServiceW,
};

use crate::to_wide;

/// How long a service may take to start or stop before that counts as failed.
const SETTLE_TIME: Duration = Duration::from_secs(20);

/// Normalized Windows service runtime state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    Running,
    Stopped,
    StartPending,
    StopPending,
    Unknown,
}

/// One enumerated Windows Win32 service entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceEntry {
    pub name: String,
    pub display_name: String,
    pub state: ServiceState,
}

struct ScHandle(SC_HANDLE);

impl Drop for ScHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is a valid non-null SCM or service handle owned
            // uniquely by this guard and closed exactly once.
            unsafe { CloseServiceHandle(self.0) };
        }
    }
}

fn map_state(raw: u32) -> ServiceState {
    match raw {
        SERVICE_STOPPED => ServiceState::Stopped,
        SERVICE_START_PENDING => ServiceState::StartPending,
        SERVICE_STOP_PENDING => ServiceState::StopPending,
        SERVICE_RUNNING => ServiceState::Running,
        _ => ServiceState::Unknown,
    }
}

fn open_scm(access: u32) -> io::Result<ScHandle> {
    // SAFETY: null machine and database names open the local active SCM.
    let handle = unsafe { OpenSCManagerW(null(), null(), access) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(ScHandle(handle))
}

fn open_service(scm: &ScHandle, name: &str, access: u32) -> io::Result<ScHandle> {
    let name_w = to_wide(name);
    // SAFETY: `scm.0` is an open SCM handle and `name_w` is NUL-terminated.
    let handle = unsafe { OpenServiceW(scm.0, name_w.as_ptr(), access) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(ScHandle(handle))
}

fn wide_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    loop {
        let cell = ptr.wrapping_add(len);
        // SAFETY: `cell` points inside Windows SCM's NUL-terminated UTF-16
        // string buffer owned by our live `ENUM_SERVICE_STATUS_PROCESSW` slice.
        let unit = unsafe { *cell };
        if unit == 0 {
            break;
        }
        len += 1;
    }
    // SAFETY: `ptr..ptr + len` is the initialized UTF-16 slice just scanned above.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16_lossy(slice)
}

/// Queries the current runtime state of one Windows service by name.
pub fn query_service_state(name: &str) -> io::Result<ServiceState> {
    Ok(map_state(query_service_status(name)?.dwCurrentState))
}

/// Waits until a service runs, so that a start is only called done when it worked.
pub fn wait_for_service_start(name: &str) -> io::Result<()> {
    let deadline = Instant::now() + SETTLE_TIME;
    loop {
        let now = query_service_status(name)?;
        match map_state(now.dwCurrentState) {
            ServiceState::Running => return Ok(()),
            // A service without an error may end when its work is done.
            ServiceState::Stopped if now.dwWin32ExitCode == 0 => return Ok(()),
            ServiceState::Stopped => return Err(stopped_again(&now)),
            _ => wait_a_moment(deadline, "start")?,
        }
    }
}

/// Waits until a service has stopped.
pub fn wait_for_service_stop(name: &str) -> io::Result<()> {
    let deadline = Instant::now() + SETTLE_TIME;
    while query_service_state(name)? != ServiceState::Stopped {
        wait_a_moment(deadline, "stop")?;
    }
    Ok(())
}

fn wait_a_moment(deadline: Instant, doing: &str) -> io::Result<()> {
    if Instant::now() >= deadline {
        let seconds = SETTLE_TIME.as_secs();
        let message = format!("The service did not {doing} within {seconds} seconds.");
        return Err(io::Error::new(io::ErrorKind::TimedOut, message));
    }
    std::thread::sleep(Duration::from_millis(100));
    Ok(())
}

fn stopped_again(status: &SERVICE_STATUS_PROCESS) -> io::Error {
    if status.dwWin32ExitCode == ERROR_SERVICE_SPECIFIC_ERROR {
        let code = status.dwServiceSpecificExitCode;
        return io::Error::other(format!(
            "The service stopped again with its own error {code}."
        ));
    }
    let reason = io::Error::from_raw_os_error(status.dwWin32ExitCode as i32);
    io::Error::other(format!("The service stopped again. {reason}"))
}

fn query_service_status(name: &str) -> io::Result<SERVICE_STATUS_PROCESS> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let svc = open_service(&scm, name, SERVICE_QUERY_STATUS)?;
    let mut info = SERVICE_STATUS_PROCESS {
        dwServiceType: 0,
        dwCurrentState: 0,
        dwControlsAccepted: 0,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
        dwProcessId: 0,
        dwServiceFlags: 0,
    };
    let mut needed = 0u32;
    // SAFETY: `svc.0` is open for `SERVICE_QUERY_STATUS`, `info` has size
    // `size_of::<SERVICE_STATUS_PROCESS>()`, and `needed` is a valid out pointer.
    let ok = unsafe {
        QueryServiceStatusEx(
            svc.0,
            SC_STATUS_PROCESS_INFO,
            (&mut info as *mut SERVICE_STATUS_PROCESS).cast(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// Queries the configured `lpBinaryPathName` of one Windows service via `QueryServiceConfigW`.
pub fn query_service_bin_path(name: &str) -> io::Result<String> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let svc = open_service(&scm, name, SERVICE_QUERY_CONFIG)?;
    let mut needed = 0u32;
    // SAFETY: passing null/0 queries the required byte size for the config struct and strings.
    let first_ok = unsafe { QueryServiceConfigW(svc.0, null_mut(), 0, &mut needed) };
    if first_ok == 0 {
        // SAFETY: reads the last Win32 error for the sizing `QueryServiceConfigW` call.
        let err = unsafe { GetLastError() };
        if err != ERROR_INSUFFICIENT_BUFFER && needed == 0 {
            return Err(io::Error::from_raw_os_error(err as i32));
        }
    }
    let align = align_of::<QUERY_SERVICE_CONFIGW>();
    let mut buf = vec![0u64; (needed as usize).saturating_add(align).div_ceil(8).max(1)];
    let byte_len = (buf.len() * 8) as u32;
    let mut returned_bytes = 0u32;
    // SAFETY: `buf` is 8-byte aligned with `byte_len` writable bytes; `QueryServiceConfigW`
    // fills `QUERY_SERVICE_CONFIGW` and its trailing UTF-16 strings into `buf`.
    let ok = unsafe {
        QueryServiceConfigW(
            svc.0,
            buf.as_mut_ptr().cast(),
            byte_len,
            &mut returned_bytes,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `QueryServiceConfigW` initialized a `QUERY_SERVICE_CONFIGW` at the start of `buf`.
    let cfg = unsafe { &*buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
    Ok(wide_ptr_to_string(cfg.lpBinaryPathName.cast_const()))
}

/// Changes the command that starts a Windows service, and returns when the change is on the disk.
/// A service that runs now is not touched.
pub fn set_service_bin_path(name: &str, command: &str) -> io::Result<()> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let svc = open_service(&scm, name, SERVICE_CHANGE_CONFIG)?;
    let command = to_wide(command);
    // SAFETY: `svc.0` is open for `SERVICE_CHANGE_CONFIG`, `command` is NUL-terminated, and null
    // and `SERVICE_NO_CHANGE` leave every other setting as it is.
    let ok = unsafe {
        ChangeServiceConfigW(
            svc.0,
            SERVICE_NO_CHANGE,
            SERVICE_NO_CHANGE,
            SERVICE_NO_CHANGE,
            command.as_ptr(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
            null(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    flush_service_settings(name)
}

/// Windows keeps changed settings in memory for some seconds. A power loss would undo them.
fn flush_service_settings(name: &str) -> io::Result<()> {
    let path = to_wide(&format!(r"SYSTEM\CurrentControlSet\Services\{name}"));
    let mut key: HKEY = null_mut();
    // SAFETY: `path` is NUL-terminated and `key` is a valid out pointer.
    let opened = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut key) };
    if opened != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(opened as i32));
    }
    // SAFETY: `key` was opened above and is closed only below.
    let flushed = unsafe { RegFlushKey(key) };
    // SAFETY: `key` is open and not used after this.
    unsafe { RegCloseKey(key) };
    if flushed != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(flushed as i32));
    }
    Ok(())
}

/// Lists all Win32 services from the local SCM, sorted by `(name, display_name)`.
pub fn list_services() -> io::Result<Vec<ServiceEntry>> {
    let scm = open_scm(SC_MANAGER_ENUMERATE_SERVICE)?;
    let mut resume = 0u32;
    let mut needed = 0u32;
    let mut count = 0u32;
    // SAFETY: passing null/0 queries the required byte size for all services.
    unsafe {
        EnumServicesStatusExW(
            scm.0,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            null_mut(),
            0,
            &mut needed,
            &mut count,
            &mut resume,
            null(),
        )
    };
    // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
    let err = unsafe { GetLastError() };
    if err != ERROR_MORE_DATA && needed == 0 {
        return Err(io::Error::from_raw_os_error(err as i32));
    }

    let align = align_of::<ENUM_SERVICE_STATUS_PROCESSW>();
    let mut buf = vec![0u64; (needed as usize).saturating_add(align).div_ceil(8).max(1)];
    let mut services = Vec::new();
    let mut resume_handle = 0u32;
    loop {
        let mut bytes_needed = 0u32;
        let mut returned = 0u32;
        let byte_len = (buf.len() * 8) as u32;
        // SAFETY: `buf` is 8-byte aligned with `byte_len` writable bytes;
        // `EnumServicesStatusExW` writes `returned` entries and string data into it.
        let ok = unsafe {
            EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                buf.as_mut_ptr().cast(),
                byte_len,
                &mut bytes_needed,
                &mut returned,
                &mut resume_handle,
                null(),
            )
        };
        let last_err = if ok == 0 {
            // SAFETY: reads the last Win32 error for the `EnumServicesStatusExW` call above.
            unsafe { GetLastError() }
        } else {
            0
        };
        if ok == 0 && last_err != ERROR_MORE_DATA {
            return Err(io::Error::from_raw_os_error(last_err as i32));
        }

        let ptr = buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW;
        // SAFETY: on success or `ERROR_MORE_DATA`, `returned` initialized entries
        // reside at the start of `buf`, which stays live for this loop iteration.
        let entries = unsafe { std::slice::from_raw_parts(ptr, returned as usize) };
        for entry in entries {
            let name = wide_ptr_to_string(entry.lpServiceName);
            if name.is_empty() {
                continue;
            }
            services.push(ServiceEntry {
                name,
                display_name: wide_ptr_to_string(entry.lpDisplayName),
                state: map_state(entry.ServiceStatusProcess.dwCurrentState),
            });
        }
        if ok != 0 {
            break;
        }
        if bytes_needed as usize > buf.len() * 8 {
            buf.resize((bytes_needed as usize).saturating_add(align).div_ceil(8), 0);
        }
    }

    services.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    Ok(services)
}

/// Starts a Windows service via `StartServiceW`.
pub fn start_service(name: &str) -> io::Result<()> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let svc = open_service(&scm, name, SERVICE_START)?;
    // SAFETY: `svc.0` is open for `SERVICE_START`; passing 0/null starts with no args.
    if unsafe { StartServiceW(svc.0, 0, null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Requests a Windows service to stop via `ControlService(..., SERVICE_CONTROL_STOP)`.
pub fn stop_service(name: &str) -> io::Result<()> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let svc = open_service(&scm, name, SERVICE_STOP)?;
    let mut status = SERVICE_STATUS {
        dwServiceType: 0,
        dwCurrentState: 0,
        dwControlsAccepted: 0,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };
    // SAFETY: `svc.0` is open for `SERVICE_STOP` and `status` is a valid out pointer.
    if unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Restarts a Windows service: stops it if running, waits up to 20 seconds for
/// `SERVICE_STOPPED`, and starts it again via `StartServiceW`.
pub fn restart_service(name: &str) -> io::Result<()> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let svc = open_service(
        &scm,
        name,
        SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS,
    )?;
    let mut status = SERVICE_STATUS {
        dwServiceType: 0,
        dwCurrentState: 0,
        dwControlsAccepted: 0,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };
    // SAFETY: `svc.0` is open for `SERVICE_STOP` and `status` is a valid out pointer.
    if unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
        let err = io::Error::last_os_error();
        if !matches!(
            err.raw_os_error(),
            Some(code)
                if code == ERROR_SERVICE_NOT_ACTIVE as i32
                    || code == ERROR_SERVICE_CANNOT_ACCEPT_CTRL as i32
        ) {
            return Err(err);
        }
    }
    wait_for_service_stop(name)?;
    // SAFETY: `svc.0` is open for `SERVICE_START`; passing 0/null starts with no args.
    if unsafe { StartServiceW(svc.0, 0, null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
