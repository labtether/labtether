//! Live Windows SCM and read-only PowerShell CIM wrappers.
//!
//! Uses `std::process::Command` with explicit argument arrays, `%SystemRoot%`
//! binary resolution and strict service-name validation before invoking `sc.exe`.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::process::Command;

use super::{
    ServiceRuntimeState, WINDOWS_PLATFORM, WindowsDiskMetric, WindowsHostInfo, WindowsMemoryMetric,
    parse_sc_query_state, parse_windows_disk_csv, parse_windows_memory_kv,
    parse_windows_os_version, strip_bom, validate_windows_service_name,
};

const PS_HOST_QUERY: &str = "$os = Get-CimInstance -ClassName Win32_OperatingSystem; Write-Output $os.Caption; Write-Output $os.BuildNumber";
const PS_MEMORY_QUERY: &str = "$os = Get-CimInstance -ClassName Win32_OperatingSystem; \"TotalVisibleMemorySize=$($os.TotalVisibleMemorySize)\"; \"FreePhysicalMemory=$($os.FreePhysicalMemory)\"";
const PS_DISK_QUERY: &str = "Get-CimInstance -ClassName Win32_LogicalDisk -Filter 'DriveType=3' | Select-Object DeviceID,Size,FreeSpace | ConvertTo-Csv -NoTypeInformation";
const PS_CPU_QUERY: &str = "(Get-CimInstance -ClassName Win32_PerfFormattedData_PerfOS_Processor -Filter \"Name='_Total'\").PercentProcessorTime";
const PS_UPTIME_QUERY: &str = "[int64]([DateTime]::UtcNow - (Get-CimInstance -ClassName Win32_OperatingSystem).LastBootUpTime.ToUniversalTime()).TotalSeconds";

fn system32_tool(relative: &str, fallback: &str) -> PathBuf {
    if let Some(root) = std::env::var_os("SystemRoot").filter(|r| !r.is_empty()) {
        let candidate = PathBuf::from(root).join("System32").join(relative);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(fallback)
}

fn run_checked(tool: PathBuf, args: &[&str]) -> io::Result<String> {
    let output = Command::new(tool).args(args).output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail: String = stderr.trim().chars().take(256).collect();
        let message = if detail.is_empty() {
            format!("command exited with status {}", output.status)
        } else {
            format!("command exited with status {}: {detail}", output.status)
        };
        return Err(io::Error::other(message));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_powershell(script: &str) -> io::Result<String> {
    let ps = system32_tool(r"WindowsPowerShell\v1.0\powershell.exe", "powershell.exe");
    run_checked(ps, &["-NoProfile", "-NonInteractive", "-Command", script])
}

fn validated_service_name(name: &str) -> io::Result<&str> {
    validate_windows_service_name(name)
        .map(|()| name)
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))
}

/// Queries a Windows service state via `sc.exe query <name>`.
pub fn query_windows_service_state(name: &str) -> io::Result<ServiceRuntimeState> {
    let name = validated_service_name(name)?;
    let out = run_checked(system32_tool("sc.exe", "sc.exe"), &["query", name])?;
    Ok(parse_sc_query_state(&out))
}

/// Starts a Windows service via `sc.exe start <name>`.
pub fn start_windows_service(name: &str) -> io::Result<()> {
    let name = validated_service_name(name)?;
    run_checked(system32_tool("sc.exe", "sc.exe"), &["start", name]).map(|_| ())
}

/// Stops a Windows service via `sc.exe stop <name>`.
pub fn stop_windows_service(name: &str) -> io::Result<()> {
    let name = validated_service_name(name)?;
    run_checked(system32_tool("sc.exe", "sc.exe"), &["stop", name]).map(|_| ())
}

/// Reads Windows OS caption and build number through CIM.
pub fn read_windows_host_info() -> io::Result<WindowsHostInfo> {
    let out = run_powershell(PS_HOST_QUERY)?;
    let mut lines = strip_bom(&out).lines();
    let caption = lines.next().unwrap_or_default();
    let build = lines.next().unwrap_or_default();
    Ok(parse_windows_os_version(caption, build))
}

/// Reads physical memory totals and free memory in bytes through CIM.
pub fn read_windows_memory_metric() -> io::Result<WindowsMemoryMetric> {
    let out = run_powershell(PS_MEMORY_QUERY)?;
    parse_windows_memory_kv(&out)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid memory output from CIM"))
}

/// Reads fixed logical disk capacity metrics (`DriveType=3`) through CIM.
pub fn read_windows_disk_metrics() -> io::Result<Vec<WindowsDiskMetric>> {
    let out = run_powershell(PS_DISK_QUERY)?;
    Ok(parse_windows_disk_csv(&out))
}

/// Reads total CPU busy percentage (clamped to `0.0..=100.0`) through CIM.
pub fn read_windows_cpu_percent() -> io::Result<f64> {
    let out = run_powershell(PS_CPU_QUERY)?;
    let value = strip_bom(&out)
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid CPU output from CIM"))?;
    Ok(value.clamp(0.0, 100.0))
}

/// Reads host uptime in seconds from `LastBootUpTime` through CIM.
pub fn read_windows_uptime_seconds() -> io::Result<u64> {
    let out = run_powershell(PS_UPTIME_QUERY)?;
    let seconds = strip_bom(&out).trim().parse::<i64>().map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "invalid uptime output from CIM")
    })?;
    Ok(seconds.max(0) as u64)
}

/// Collects static Hub metadata for a Windows host without advertising unimplemented backends.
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
