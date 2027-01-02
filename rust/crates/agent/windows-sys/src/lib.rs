//! Native Win32 system calls for the LabTether Rust agent, each behind a
//! safe function. Everything that consumes these values
//! (`labtether-agent-platform`, `labtether-agent-capabilities`, and
//! `labtether-agent-rs`) keeps `#![forbid(unsafe_code)]`.
//!
//! No subprocesses (`powershell.exe`, `sc.exe`, `tasklist.exe`) are spawned.
//! Every `unsafe` block holds one unsafe operation and carries a `SAFETY`
//! comment. On non-Windows targets this crate compiles empty.

#![cfg(target_os = "windows")]

#[cfg(feature = "capture")]
pub mod duplication;
pub mod elevated;
pub mod input;
mod jobs;
mod network;
mod processes;
pub mod screen;
pub mod service_host;
mod services;
pub mod session;
mod system;
pub mod tray;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

pub use jobs::ProcessJob;
pub use network::{InterfaceInfo, list_interfaces};
pub use processes::{
    ProcessEntry, WindowsProcessHandle, list_processes, probe_parent_pid, process_name_for_pid,
};
pub use services::{
    ServiceEntry, ServiceState, list_services, query_service_bin_path, query_service_state,
    restart_service, set_service_bin_path, start_service, stop_service, wait_for_service_start,
    wait_for_service_stop,
};
pub use system::{
    CpuTimes, LocalDateTime, LogicalDriveInfo, MemoryInfo, OsVersionInfo, computer_name,
    local_date_time, read_fixed_drives, read_memory_info, read_os_version, read_system_cpu_times,
    uptime_seconds,
};

pub(crate) fn to_wide(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub(crate) fn from_wide_null(buf: &[u16]) -> String {
    let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: live Win32 wrappers could return empty/bogus values or mishandle
    /// buffer sizing, registry types, SCM handles, or process waits on Windows.
    #[test]
    fn native_win32_readers_succeed_live() {
        let os = read_os_version().expect("read_os_version");
        assert!(!os.product_name.is_empty(), "product_name should be set");
        assert!(!os.build_number.is_empty(), "build_number should be set");

        let mem = read_memory_info().expect("read_memory_info");
        assert!(mem.total_bytes > 0);
        assert!(mem.avail_bytes <= mem.total_bytes);

        let drives = read_fixed_drives().expect("read_fixed_drives");
        assert!(!drives.is_empty(), "expected at least one fixed drive");
        assert!(
            drives
                .iter()
                .any(|d| d.total_bytes > 0 && d.free_bytes <= d.total_bytes)
        );

        let c1 = read_system_cpu_times().expect("read_system_cpu_times first");
        std::thread::sleep(std::time::Duration::from_millis(50));
        let c2 = read_system_cpu_times().expect("read_system_cpu_times second");
        let pct = c2.busy_percent_since(c1).expect("cpu percent delta");
        assert!((0.0..=100.0).contains(&pct));

        assert!(uptime_seconds() > 0);
        assert!(!computer_name().expect("computer_name").is_empty());

        let services = list_services().expect("list_services");
        assert!(!services.is_empty(), "expected Windows services");
        let dnscache = query_service_state("Dnscache").expect("query Dnscache");
        assert_ne!(dnscache, ServiceState::Unknown);
        let dnscache_bin = query_service_bin_path("Dnscache").expect("query Dnscache binPath");
        assert!(!dnscache_bin.is_empty());

        let ifaces = list_interfaces().expect("list_interfaces");
        assert!(!ifaces.is_empty(), "expected non-loopback interface");

        let procs = list_processes(10).expect("list_processes");
        assert!(!procs.is_empty() && procs.len() <= 10);

        assert_eq!(probe_parent_pid(std::process::id()), Ok(()));
        assert!(probe_parent_pid(0).is_err());
    }
}
