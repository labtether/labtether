//! Windows runtime adapters matching the Linux and macOS platform API.
//!
//! Pure types and parsers always compile for cross-platform unit tests. Live
//! calls stay behind `#[cfg(target_os = "windows")]`, reuse `super::live`, and
//! call native Win32 APIs via `labtether-agent-windows-sys` with no `unsafe`.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{error::Error, fmt};

use super::{WindowsDiskMetric, WindowsMemoryMetric, strip_bom};

const DISK_EVERY: Duration = Duration::from_secs(60);

/// Where the sampler reads: the drive whose usage is reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysPaths {
    pub root: PathBuf,
}
impl SysPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}
impl Default for SysPaths {
    fn default() -> Self {
        Self::new(default_root(std::env::var("SystemDrive").ok().as_deref()))
    }
}

/// What one collection measured, matching Linux and macOS `Sample`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Sample {
    pub cpu_percent: f64,
    pub memory_percent: f64,
    pub disk_percent: f64,
    pub net_rx_bytes: f64,
    pub net_tx_bytes: f64,
    pub net_rx_bytes_per_sec: f64,
    pub net_tx_bytes_per_sec: f64,
    pub temp_celsius: Option<f64>,
}

/// A temperature failure to log. Windows CIM collects no temperature reading.
#[derive(Debug)]
pub enum TemperatureError {}
impl fmt::Display for TemperatureError {
    fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {}
    }
}
impl Error for TemperatureError {}

/// Clamps a percentage to `0.0..=100.0`, mapping non-finite values to `0.0`.
pub fn clamp_percent(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// Bytes per second for one counter, returning `0.0` on resets or zero elapsed time.
pub fn rate_per_sec(prev: f64, curr: f64, secs: f64) -> f64 {
    if prev.is_finite() && curr.is_finite() && secs.is_finite() && secs > 0.0 && curr >= prev {
        (curr - prev) / secs
    } else {
        0.0
    }
}

/// Sums received and sent bytes across the provided interface rows.
pub fn net_totals(rows: &[interfaces::InterfaceRow]) -> (u64, u64) {
    rows.iter().fold((0, 0), |(rx, tx), r| {
        (rx.wrapping_add(r.rx_bytes), tx.wrapping_add(r.tx_bytes))
    })
}

fn drive_id(raw: &str) -> Option<String> {
    let b = raw.trim().as_bytes();
    let ok = !b.iter().any(|c| *c < 0x20 || *c == 0x7f)
        && b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b.len() == 2 || matches!(b[2], b'\\' | b'/'));
    ok.then(|| format!("{}:", (b[0] as char).to_ascii_uppercase()))
}

fn default_root(drive: Option<&str>) -> PathBuf {
    PathBuf::from(format!(
        r"{}\",
        drive.and_then(drive_id).as_deref().unwrap_or("C:")
    ))
}

fn disk_for_root<'a>(disks: &'a [WindowsDiskMetric], root: &Path) -> Option<&'a WindowsDiskMetric> {
    let id = drive_id(&root.to_string_lossy())?;
    disks
        .iter()
        .find(|d| d.device_id.trim().eq_ignore_ascii_case(&id))
}

/// Telemetry state kept between samples.
#[derive(Debug)]
pub struct Sampler {
    paths: SysPaths,
    prev_net: Option<(f64, f64, Instant)>,
    disk: Option<(f64, Instant)>,
    #[cfg(target_os = "windows")]
    prev_cpu: Option<labtether_agent_windows_sys::CpuTimes>,
}

impl Sampler {
    pub fn new(paths: SysPaths) -> Self {
        Self {
            paths,
            prev_net: None,
            disk: None,
            #[cfg(target_os = "windows")]
            prev_cpu: None,
        }
    }

    fn cached_disk_percent(&mut self, now: Instant, read: impl FnOnce() -> f64) -> f64 {
        match self.disk {
            Some((percent, at)) if now.duration_since(at) < DISK_EVERY => percent,
            _ => {
                let percent = clamp_percent(read());
                self.disk = Some((percent, now));
                percent
            }
        }
    }

    fn apply_with_disk(
        &mut self,
        cpu: Option<f64>,
        mem: Option<&WindowsMemoryMetric>,
        disk_percent: f64,
        net: Option<(u64, u64)>,
        now: Instant,
    ) -> Sample {
        let (rx, tx) = net.map_or((0.0, 0.0), |(r, t)| (r as f64, t as f64));
        let (rx_r, tx_r) = match (net, self.prev_net) {
            (Some(_), Some((pr, pt, at))) => {
                let dt = now.duration_since(at).as_secs_f64();
                (rate_per_sec(pr, rx, dt), rate_per_sec(pt, tx, dt))
            }
            _ => (0.0, 0.0),
        };
        if net.is_some() {
            self.prev_net = Some((rx, tx, now));
        }
        Sample {
            cpu_percent: clamp_percent(cpu.unwrap_or(0.0)),
            memory_percent: clamp_percent(mem.map_or(0.0, |m| m.used_percent)),
            disk_percent: clamp_percent(disk_percent),
            net_rx_bytes: rx,
            net_tx_bytes: tx,
            net_rx_bytes_per_sec: rx_r,
            net_tx_bytes_per_sec: tx_r,
            temp_celsius: None,
        }
    }

    #[cfg(test)]
    fn apply(
        &mut self,
        cpu: Option<f64>,
        mem: Option<&WindowsMemoryMetric>,
        disks: Option<&[WindowsDiskMetric]>,
        net: Option<(u64, u64)>,
        now: Instant,
    ) -> Sample {
        let disk_pct = disks
            .and_then(|d| disk_for_root(d, &self.paths.root))
            .map_or(0.0, |d| d.used_percent);
        self.apply_with_disk(cpu, mem, disk_pct, net, now)
    }

    /// Takes one sample at `now`. Windows returns no temperature warning.
    pub fn collect(&mut self, now: Instant) -> (Sample, Option<TemperatureError>) {
        #[cfg(target_os = "windows")]
        {
            use super::live;
            let cpu = live::read_windows_cpu_times().ok().and_then(|curr| {
                let prev = self.prev_cpu.replace(curr)?;
                curr.busy_percent_since(prev)
            });
            let net = interfaces::interface_rows().ok().map(|r| net_totals(&r));
            let root = self.paths.root.clone();
            let disk_pct = self.cached_disk_percent(now, || {
                live::read_windows_disk_metrics()
                    .ok()
                    .and_then(|d| disk_for_root(&d, &root).map(|m| m.used_percent))
                    .unwrap_or(0.0)
            });
            let s = self.apply_with_disk(
                cpu,
                live::read_windows_memory_metric().ok().as_ref(),
                disk_pct,
                net,
                now,
            );
            (s, None)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (&self.paths, &self.prev_net, &self.disk, now);
            (Sample::default(), None)
        }
    }
}

fn split_csv(line: &str) -> Option<Vec<String>> {
    let (mut out, mut cur, mut q) = (Vec::new(), String::new(), false);
    let mut it = line.chars().peekable();
    while let Some(ch) = it.next() {
        match ch {
            '"' if q && it.peek() == Some(&'"') => {
                cur.push('"');
                it.next();
            }
            '"' => q = !q,
            ',' if !q => out.push(std::mem::take(&mut cur).trim().into()),
            _ => cur.push(ch),
        }
    }
    (!q).then(|| {
        out.push(cur.trim().into());
        out
    })
}

/// Returns the host name via Win32 (`GetComputerNameExW`) or `COMPUTERNAME`.
pub fn host_name() -> String {
    #[cfg(target_os = "windows")]
    {
        if let Ok(name) = labtether_agent_windows_sys::computer_name()
            && !name.is_empty()
        {
            return name;
        }
        std::env::var("COMPUTERNAME")
            .map(|s| s.trim().into())
            .unwrap_or_default()
    }
    #[cfg(not(target_os = "windows"))]
    String::new()
}

fn cmd_exists(name: &str, path: &str) -> bool {
    if name.is_empty() || name.contains(['/', '\\']) {
        return false;
    }
    path.split(';').any(|raw| {
        let d = raw.trim().trim_matches('"').trim();
        let ok = !d.is_empty() && !d.bytes().any(|b| b < 0x20 || b == 0x7f);
        let p = Path::new(d);
        ok && (p.join(format!("{name}.exe")).is_file() || p.join(name).is_file())
    })
}

fn usable_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => !v.is_loopback() && !v.is_link_local(),
        IpAddr::V6(v) => !v.is_loopback() && !v.is_unicast_link_local(),
    }
}

fn finish_meta(
    mut meta: BTreeMap<String, String>,
    rows: &[interfaces::InterfaceRow],
    tailscale: bool,
) -> BTreeMap<String, String> {
    if !rows.is_empty() {
        meta.insert("network_interface_count".into(), rows.len().to_string());
    }
    let (mut best_ip, mut best_mac, mut ip, mut mac) = (0u8, 0u8, String::new(), String::new());
    for r in rows {
        let up = u8::from(r.state == "up");
        if !r.mac.is_empty() && 1 + up > best_mac {
            (best_mac, mac) = (1 + up, r.mac.clone());
        }
        let ips = r
            .ips
            .iter()
            .filter_map(|e| e.split('/').next()?.parse().ok());
        for a in ips.filter(usable_ip) {
            let rank = 1 + u8::from(a.is_ipv4()) + 2 * up;
            if rank > best_ip {
                (best_ip, ip) = (rank, a.to_string());
                if !r.mac.is_empty() && 2 + rank > best_mac {
                    (best_mac, mac) = (2 + rank, r.mac.clone());
                }
            }
        }
    }
    for (k, v) in [("mac_address", mac), ("ip_address", ip)] {
        if !v.is_empty() {
            meta.insert(k.into(), v);
        }
    }
    meta.insert("tailscale_installed".into(), tailscale.to_string());
    meta
}

/// Static host metadata read once at start, matching Linux and macOS.
pub fn host_metadata(hostname: &str, source: &str, search_path: &str) -> BTreeMap<String, String> {
    #[cfg(target_os = "windows")]
    return finish_meta(
        super::live::windows_host_metadata(hostname, source),
        &interfaces::interface_rows().unwrap_or_default(),
        cmd_exists("tailscale", search_path),
    );
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hostname, source, search_path);
        BTreeMap::new()
    }
}

/// The MAC address of the interface this device uses, or an empty value.
pub fn primary_mac() -> String {
    #[cfg(target_os = "windows")]
    let rows = interfaces::interface_rows().unwrap_or_default();
    #[cfg(not(target_os = "windows"))]
    let rows = Vec::new();
    finish_meta(BTreeMap::new(), &rows, false)
        .remove("mac_address")
        .unwrap_or_default()
}

fn root_avail(disks: &[WindowsDiskMetric], root: &Path) -> String {
    disk_for_root(disks, root)
        .filter(|d| d.total_bytes > 0)
        .map_or_else(String::new, |d| d.free_bytes.to_string())
}

/// Free bytes on the system drive for each heartbeat, or empty when unavailable.
pub fn heartbeat_disk_available() -> String {
    #[cfg(target_os = "windows")]
    return super::live::read_windows_disk_metrics()
        .ok()
        .map(|d| root_avail(&d, &SysPaths::default().root))
        .unwrap_or_default();
    #[cfg(not(target_os = "windows"))]
    String::new()
}

/// Windows fixed-drive mount list matching `linux::mounts` and `macos::mounts`.
pub mod mounts {
    use super::WindowsDiskMetric;
    use std::{error::Error, fmt, io};

    /// One mount with its space in bytes, matching `protocol.MountInfo`.
    #[derive(Debug, Clone, PartialEq)]
    pub struct MountUsage {
        pub device: String,
        pub mount_point: String,
        pub fs_type: String,
        pub total: u64,
        pub used: u64,
        pub available: u64,
        pub use_pct: f64,
    }
    /// The mounts returned by the host; `skipped` is empty for CIM queries.
    #[derive(Debug, Default)]
    pub struct MountList {
        pub mounts: Vec<MountUsage>,
        pub skipped: Vec<(String, io::Error)>,
    }
    /// Why there is no mount list.
    #[derive(Debug)]
    pub enum MountListError {
        MountTable(io::Error),
    }
    impl fmt::Display for MountListError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            let Self::MountTable(e) = self;
            write!(f, "cannot read the mount table: {e}")
        }
    }
    impl Error for MountListError {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            let Self::MountTable(e) = self;
            Some(e)
        }
    }

    /// Converts parsed Windows logical disks (`DriveType=3`) into a `MountList`.
    pub fn mount_list_from(disks: &[WindowsDiskMetric]) -> MountList {
        let mut mounts = Vec::new();
        for d in disks {
            let dev = d.device_id.trim();
            if dev.is_empty() || d.total_bytes == 0 {
                continue;
            }
            let mp = if dev.ends_with('\\') {
                dev.into()
            } else {
                format!(r"{dev}\")
            };
            mounts.push(MountUsage {
                device: dev.into(),
                mount_point: mp,
                fs_type: String::new(),
                total: d.total_bytes,
                used: d.used_bytes,
                available: d.free_bytes,
                use_pct: super::clamp_percent(d.used_percent),
            });
        }
        MountList {
            mounts,
            skipped: Vec::new(),
        }
    }

    /// The mount list of this host.
    pub fn mount_list() -> Result<MountList, MountListError> {
        #[cfg(target_os = "windows")]
        return super::super::live::read_windows_disk_metrics()
            .map(|d| mount_list_from(&d))
            .map_err(MountListError::MountTable);
        #[cfg(not(target_os = "windows"))]
        Err(MountListError::MountTable(io::Error::new(
            io::ErrorKind::Unsupported,
            "windows only",
        )))
    }
}

/// Windows network interface list matching `linux::interfaces` and `macos::interfaces`.
#[path = "runtime_interfaces.rs"]
pub mod interfaces;

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
