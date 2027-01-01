//! Live Windows readers and SCM operations backed by `labtether-agent-windows-sys`.
//!
//! No `powershell.exe` or `sc.exe` subprocesses are spawned, and this module keeps
//! `#![forbid(unsafe_code)]`.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use labtether_agent_windows_sys::{
    CpuTimes, ServiceState, list_services, query_service_state, read_fixed_drives,
    read_memory_info, read_os_version, read_system_cpu_times, restart_service, start_service,
    stop_service, uptime_seconds, wait_for_service_start, wait_for_service_stop,
};

use super::{
    ServiceRuntimeState, WINDOWS_PLATFORM, WindowsDiskMetric, WindowsHostInfo, WindowsMemoryMetric,
    parse_windows_os_version, validate_existing_service_name,
};

fn map_service_state(state: ServiceState) -> ServiceRuntimeState {
    match state {
        ServiceState::Running => ServiceRuntimeState::Running,
        ServiceState::Stopped => ServiceRuntimeState::Stopped,
        ServiceState::StartPending => ServiceRuntimeState::StartPending,
        ServiceState::StopPending => ServiceRuntimeState::StopPending,
        ServiceState::Unknown => ServiceRuntimeState::Unknown,
    }
}

fn validated_service_name(name: &str) -> io::Result<&str> {
    validate_existing_service_name(name)
        .map(|()| name)
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))
}

/// Queries a Windows service state via Win32 SCM.
pub fn query_windows_service_state(name: &str) -> io::Result<ServiceRuntimeState> {
    let name = validated_service_name(name)?;
    query_service_state(name).map(map_service_state)
}

/// Lists all Windows services via Win32 SCM.
pub fn list_windows_service_states() -> io::Result<Vec<(String, String, ServiceRuntimeState)>> {
    Ok(list_services()?
        .into_iter()
        .map(|svc| (svc.name, svc.display_name, map_service_state(svc.state)))
        .collect())
}

/// Starts a Windows service via Win32 SCM and waits until it runs.
pub fn start_windows_service(name: &str) -> io::Result<()> {
    let name = validated_service_name(name)?;
    start_service(name)?;
    wait_for_service_start(name)
}

/// Stops a Windows service via Win32 SCM and waits until it has stopped.
pub fn stop_windows_service(name: &str) -> io::Result<()> {
    let name = validated_service_name(name)?;
    stop_service(name)?;
    wait_for_service_stop(name)
}

/// Restarts a Windows service via Win32 SCM and waits until it runs.
pub fn restart_windows_service(name: &str) -> io::Result<()> {
    let name = validated_service_name(name)?;
    restart_service(name)?;
    wait_for_service_start(name)
}

/// Reads Windows OS edition and build number from the registry.
pub fn read_windows_host_info() -> io::Result<WindowsHostInfo> {
    let info = read_os_version()?;
    Ok(parse_windows_os_version(
        &info.product_name,
        &info.build_number,
    ))
}

/// Reads physical memory totals and free memory in bytes via `GlobalMemoryStatusEx`.
pub fn read_windows_memory_metric() -> io::Result<WindowsMemoryMetric> {
    let mem = read_memory_info()?;
    if mem.total_bytes == 0 || mem.avail_bytes > mem.total_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid memory metrics from GlobalMemoryStatusEx",
        ));
    }
    let used_bytes = mem.total_bytes - mem.avail_bytes;
    let used_percent = ((used_bytes as f64 / mem.total_bytes as f64) * 100.0).clamp(0.0, 100.0);
    Ok(WindowsMemoryMetric {
        total_bytes: mem.total_bytes,
        free_bytes: mem.avail_bytes,
        used_bytes,
        used_percent,
    })
}

/// Reads fixed logical disk capacity metrics (`DRIVE_FIXED`) via Win32.
pub fn read_windows_disk_metrics() -> io::Result<Vec<WindowsDiskMetric>> {
    let drives = read_fixed_drives()?;
    Ok(drives
        .into_iter()
        .filter(|d| d.total_bytes > 0 && d.free_bytes <= d.total_bytes)
        .map(|d| {
            let used_bytes = d.total_bytes - d.free_bytes;
            let used_percent =
                ((used_bytes as f64 / d.total_bytes as f64) * 100.0).clamp(0.0, 100.0);
            WindowsDiskMetric {
                device_id: d.device_id,
                total_bytes: d.total_bytes,
                free_bytes: d.free_bytes,
                used_bytes,
                used_percent,
            }
        })
        .collect())
}

/// Reads cumulative system CPU ticks via `GetSystemTimes`.
pub fn read_windows_cpu_times() -> io::Result<CpuTimes> {
    read_system_cpu_times()
}

/// Samples total CPU busy percentage over a 100 ms interval via `GetSystemTimes`.
pub fn read_windows_cpu_percent() -> io::Result<f64> {
    let first = read_system_cpu_times()?;
    std::thread::sleep(Duration::from_millis(100));
    let second = read_system_cpu_times()?;
    second.busy_percent_since(first).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid CPU tick delta from GetSystemTimes",
        )
    })
}

/// Reads host uptime in seconds via `GetTickCount64`.
pub fn read_windows_uptime_seconds() -> io::Result<u64> {
    Ok(uptime_seconds())
}

/// Collects static Hub metadata for a Windows host.
pub fn windows_host_metadata(hostname: &str, source: &str) -> BTreeMap<String, String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    let mut metadata = BTreeMap::new();
    for (key, value) in [
        ("hostname", hostname),
        ("agent", source),
        ("cpu_architecture", arch),
        ("os", WINDOWS_PLATFORM),
        ("platform", WINDOWS_PLATFORM),
    ] {
        metadata.insert(key.to_owned(), value.to_owned());
    }
    if let Ok(info) = read_windows_host_info() {
        metadata.extend(info.to_metadata());
    }
    if let Ok(mem) = read_windows_memory_metric() {
        metadata.insert("memory_total_bytes".to_owned(), mem.total_bytes.to_string());
    }
    if let Ok(disks) = read_windows_disk_metrics() {
        let sys_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
        if let Some(root) = disks
            .iter()
            .find(|d| d.device_id.eq_ignore_ascii_case(sys_drive.trim()))
        {
            metadata.insert(
                "disk_root_total_bytes".to_owned(),
                root.total_bytes.to_string(),
            );
        }
    }
    metadata
}
