//! Pure-Rust Win32 Service Control Manager (SCM) service dispatcher.
//!
//! Runs a `SERVICE_WIN32_OWN_PROCESS` service via `StartServiceCtrlDispatcherW`
//! and `RegisterServiceCtrlHandlerExW` with zero external crates.

use std::ffi::c_void;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT,
    ERROR_SERVICE_SPECIFIC_ERROR, NO_ERROR,
};
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW,
};
use windows_sys::core::PWSTR;

use crate::to_wide;

/// Raw Win32 error returned when `run_service` is invoked outside Windows SCM.
pub const ERROR_NOT_SERVICE_CONTROLLER: i32 = ERROR_FAILED_SERVICE_CONTROLLER_CONNECT as i32;

/// Exit code reported to SCM in the final `SERVICE_STOPPED` status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceExitCode {
    /// Clean stop (e.g. `Stop-Service` or system shutdown). SCM does not trigger recovery.
    Ok,
    /// Non-zero service-specific exit code. With `failureflag 1`, SCM runs recovery actions.
    ServiceSpecific(u32),
}

struct StopInner {
    stopped: bool,
    callbacks: Vec<Box<dyn FnOnce() + Send>>,
}

/// Thread-safe stop flag signalled by SCM on `STOP` or `SHUTDOWN`.
#[derive(Clone)]
pub struct StopSignal {
    inner: Arc<(Mutex<StopInner>, Condvar)>,
}

impl StopSignal {
    fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(StopInner {
                    stopped: false,
                    callbacks: Vec::new(),
                }),
                Condvar::new(),
            )),
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.inner
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stopped
    }

    /// Registers a one-shot callback invoked immediately if already stopped,
    /// or as soon as SCM requests stop/shutdown.
    pub fn on_stop(&self, callback: impl FnOnce() + Send + 'static) {
        let mut inner = self.inner.0.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.stopped {
            drop(inner);
            callback();
            return;
        }
        inner.callbacks.push(Box::new(callback));
    }

    /// Waits up to `duration` for stop/shutdown, handling spurious wakeups.
    /// Returns `true` if signalled.
    pub fn wait_timeout(&self, duration: Duration) -> bool {
        let inner = self.inner.0.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.stopped {
            return true;
        }
        let (guard, _) = self
            .inner
            .1
            .wait_timeout_while(inner, duration, |state| !state.stopped)
            .unwrap_or_else(PoisonError::into_inner);
        guard.stopped
    }

    fn trigger(&self) {
        let callbacks = {
            let mut inner = self.inner.0.lock().unwrap_or_else(PoisonError::into_inner);
            inner.stopped = true;
            self.inner.1.notify_all();
            std::mem::take(&mut inner.callbacks)
        };
        for cb in callbacks {
            cb();
        }
    }
}

struct RawServiceHandle(SERVICE_STATUS_HANDLE);

// SAFETY: A Win32 `SERVICE_STATUS_HANDLE` is an opaque SCM token that may be
// passed to `SetServiceStatus` from any thread in the service process while active.
unsafe impl Send for RawServiceHandle {}

struct StatusInner {
    handle: Option<RawServiceHandle>,
    checkpoint: u32,
    stopped: bool,
}

/// Synchronized handle for reporting service lifecycle states to Windows SCM.
///
/// Serializes all `SetServiceStatus` calls and ignores any status report after
/// `SERVICE_STOPPED` has been delivered.
#[derive(Clone)]
pub struct ServiceStatusHandle {
    inner: Arc<Mutex<StatusInner>>,
}

impl ServiceStatusHandle {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(StatusInner {
                handle: None,
                checkpoint: 0,
                stopped: false,
            })),
        }
    }

    fn attach(&self, raw: SERVICE_STATUS_HANDLE) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.handle = Some(RawServiceHandle(raw));
    }

    pub fn set_start_pending(&self, wait_hint_ms: u32) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.stopped {
            return;
        }
        guard.checkpoint = guard.checkpoint.wrapping_add(1);
        let cp = guard.checkpoint;
        report_locked(
            &guard,
            SERVICE_START_PENDING,
            0,
            NO_ERROR,
            0,
            cp,
            wait_hint_ms,
        );
    }

    pub fn set_running(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.stopped {
            return;
        }
        guard.checkpoint = 0;
        report_locked(
            &guard,
            SERVICE_RUNNING,
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
            NO_ERROR,
            0,
            0,
            0,
        );
    }

    pub fn set_stop_pending(&self, wait_hint_ms: u32) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.stopped {
            return;
        }
        guard.checkpoint = guard.checkpoint.wrapping_add(1);
        let cp = guard.checkpoint;
        report_locked(
            &guard,
            SERVICE_STOP_PENDING,
            0,
            NO_ERROR,
            0,
            cp,
            wait_hint_ms,
        );
    }

    pub fn set_stopped(&self, exit_code: ServiceExitCode) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.stopped {
            return;
        }
        guard.stopped = true;
        let (win32, specific) = match exit_code {
            ServiceExitCode::Ok => (NO_ERROR, 0),
            ServiceExitCode::ServiceSpecific(code) => (ERROR_SERVICE_SPECIFIC_ERROR, code.max(1)),
        };
        report_locked(&guard, SERVICE_STOPPED, 0, win32, specific, 0, 0);
        guard.handle = None;
    }
}

fn report_locked(
    guard: &StatusInner,
    state: u32,
    controls_accepted: u32,
    win32_exit_code: u32,
    service_specific_exit_code: u32,
    checkpoint: u32,
    wait_hint: u32,
) {
    let Some(raw_handle) = guard.handle.as_ref().map(|h| h.0) else {
        return;
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls_accepted,
        dwWin32ExitCode: win32_exit_code,
        dwServiceSpecificExitCode: service_specific_exit_code,
        dwCheckPoint: checkpoint,
        dwWaitHint: wait_hint,
    };
    // SAFETY: `raw_handle` was returned by `RegisterServiceCtrlHandlerExW` for this
    // active service instance and `status` is a valid initialized `SERVICE_STATUS`.
    let _ = unsafe { SetServiceStatus(raw_handle, &status) };
}

type ServiceRunner = Box<dyn FnOnce(ServiceStatusHandle, StopSignal) -> ServiceExitCode + Send>;

struct PendingService {
    name_w: Vec<u16>,
    runner: ServiceRunner,
}

struct HandlerContext {
    stop: StopSignal,
    status: ServiceStatusHandle,
}

struct OwnedContext(*mut HandlerContext);

// SAFETY: `OwnedContext` uniquely owns the heap allocation produced by
// `Box::into_raw` and is only reclaimed after `StartServiceCtrlDispatcherW` returns.
unsafe impl Send for OwnedContext {}

static PENDING: Mutex<Option<PendingService>> = Mutex::new(None);
static DISPATCH_CONTEXT: Mutex<Option<OwnedContext>> = Mutex::new(None);

/// Connects to Windows SCM and blocks until the service finishes stopping.
///
/// Must be called once on the service process's main thread when started by SCM.
pub fn run_service<F>(service_name: &str, runner: F) -> io::Result<()>
where
    F: FnOnce(ServiceStatusHandle, StopSignal) -> ServiceExitCode + Send + 'static,
{
    let mut table_name = to_wide(service_name);
    {
        let mut slot = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "service dispatcher is already active",
            ));
        }
        *slot = Some(PendingService {
            name_w: table_name.clone(),
            runner: Box::new(runner),
        });
    }

    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: table_name.as_mut_ptr(),
            lpServiceProc: Some(service_main_entry),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: null_mut(),
            lpServiceProc: None,
        },
    ];

    // SAFETY: `table` is NULL-terminated and `table_name` stays live until
    // `StartServiceCtrlDispatcherW` returns after the service stops.
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };

    // Reclaim the handler context ONLY now that `StartServiceCtrlDispatcherW` has
    // returned, guaranteeing SCM has stopped dispatching `control_handler`.
    let owned_ctx = DISPATCH_CONTEXT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(OwnedContext(ptr)) = owned_ctx {
        // SAFETY: `ptr` was allocated by `Box::into_raw` in `service_main_entry` and
        // no `control_handler` callback can run after `StartServiceCtrlDispatcherW` returns.
        drop(unsafe { Box::from_raw(ptr) });
    }

    if ok == 0 {
        let err = io::Error::last_os_error();
        let mut slot = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
        *slot = None;
        return Err(err);
    }
    Ok(())
}

unsafe extern "system" fn service_main_entry(_argc: u32, _argv: *mut PWSTR) {
    let pending = {
        let mut slot = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
        slot.take()
    };
    let Some(pending) = pending else {
        return;
    };

    let status = ServiceStatusHandle::new();
    let stop = StopSignal::new();

    let ctx_raw = Box::into_raw(Box::new(HandlerContext {
        stop: stop.clone(),
        status: status.clone(),
    }));

    // SAFETY: `pending.name_w` is NUL-terminated, `control_handler` has the required
    // `LPHANDLER_FUNCTION_EX` ABI, and `ctx_raw` remains allocated until after
    // `StartServiceCtrlDispatcherW` returns in `run_service`.
    let registered = unsafe {
        RegisterServiceCtrlHandlerExW(
            pending.name_w.as_ptr(),
            Some(control_handler),
            ctx_raw.cast(),
        )
    };
    if registered.is_null() {
        // SAFETY: registration failed so SCM never received `ctx_raw`; drop it now.
        drop(unsafe { Box::from_raw(ctx_raw) });
        return;
    }

    *DISPATCH_CONTEXT
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(OwnedContext(ctx_raw));

    status.attach(registered);
    status.set_start_pending(15_000);

    let exit_code = match catch_unwind(AssertUnwindSafe(|| (pending.runner)(status.clone(), stop)))
    {
        Ok(code) => code,
        Err(_) => ServiceExitCode::ServiceSpecific(2),
    };

    status.set_stopped(exit_code);
}

unsafe extern "system" fn control_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    context: *mut c_void,
) -> u32 {
    if context.is_null() {
        return NO_ERROR;
    }
    // SAFETY: `context` was created by `Box::into_raw` in `service_main_entry` and stays
    // valid until `StartServiceCtrlDispatcherW` returns after all control callbacks finish.
    let ctx = unsafe { &*context.cast::<HandlerContext>() };
    match control {
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            ctx.status.set_stop_pending(15_000);
            ctx.stop.trigger();
            NO_ERROR
        }
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}
