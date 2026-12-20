//! Windows runtime adapters matching the Linux and macOS platform API.
//!
//! Pure types and parsers always compile for cross-platform unit tests. Live
//! calls stay behind `#[cfg(target_os = "windows")]`, reuse `super::live`, and
//! run read-only PowerShell cmdlets with explicit args and no `unsafe`.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::{error::Error, fmt};

use super::{WindowsDiskMetric, WindowsMemoryMetric, strip_bom};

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
}

impl Sampler {
    pub fn new(paths: SysPaths) -> Self {
        Self {
            paths,
            prev_net: None,
        }
    }

    fn apply(
        &mut self,
        cpu: Option<f64>,
        mem: Option<&WindowsMemoryMetric>,
        disks: Option<&[WindowsDiskMetric]>,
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
        let disk = disks.and_then(|d| disk_for_root(d, &self.paths.root));
        Sample {
            cpu_percent: clamp_percent(cpu.unwrap_or(0.0)),
            memory_percent: clamp_percent(mem.map_or(0.0, |m| m.used_percent)),
            disk_percent: clamp_percent(disk.map_or(0.0, |d| d.used_percent)),
            net_rx_bytes: rx,
            net_tx_bytes: tx,
            net_rx_bytes_per_sec: rx_r,
            net_tx_bytes_per_sec: tx_r,
            temp_celsius: None,
        }
    }

    /// Takes one sample at `now`. Windows returns no temperature warning.
    pub fn collect(&mut self, now: Instant) -> (Sample, Option<TemperatureError>) {
        #[cfg(target_os = "windows")]
        {
            use super::live;
            let net = interfaces::interface_rows().ok().map(|r| net_totals(&r));
            let s = self.apply(
                live::read_windows_cpu_percent().ok(),
                live::read_windows_memory_metric().ok().as_ref(),
                live::read_windows_disk_metrics().ok().as_deref(),
                net,
                now,
            );
            return (s, None);
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (&self.paths, &self.prev_net, now);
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

#[cfg(target_os = "windows")]
fn run_ps(script: &str) -> std::io::Result<String> {
    let ps = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| "powershell.exe".into());
    let out = std::process::Command::new(ps)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg: String = err.trim().chars().take(256).collect();
        return Err(std::io::Error::other(format!("exit {}: {msg}", out.status)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Returns the host name from `COMPUTERNAME` on Windows, or empty.
pub fn host_name() -> String {
    #[cfg(target_os = "windows")]
    return std::env::var("COMPUTERNAME")
        .map(|s| s.trim().into())
        .unwrap_or_default();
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
pub mod interfaces {
    use super::{split_csv, strip_bom};
    use std::{io, net::IpAddr};

    #[cfg(target_os = "windows")]
    const PS_NET: &str = "$s=@{};Get-NetAdapterStatistics -EA 0|%{$s[$_.Name]=$_};$a=@{};Get-NetIPAddress -EA 0|%{$k=$_.InterfaceAlias;$v=\"$($_.IPAddress)/$($_.PrefixLength)\";if($a.ContainsKey($k)){$a[$k]+=$v}else{$a[$k]=@($v)}};Get-NetAdapter|%{$t=$s[$_.Name];$rp=if($t){[uint64]$t.ReceivedUnicastPackets+[uint64]$t.ReceivedMulticastPackets+[uint64]$t.ReceivedBroadcastPackets}else{0};$tp=if($t){[uint64]$t.SentUnicastPackets+[uint64]$t.SentMulticastPackets+[uint64]$t.SentBroadcastPackets}else{0};[PSCustomObject]@{Name=$_.Name;Status=$_.Status;MacAddress=$_.MacAddress;Mtu=$_.MtuSize;Ips=($a[$_.Name]-join';');RxBytes=if($t){$t.ReceivedBytes}else{0};TxBytes=if($t){$t.SentBytes}else{0};RxPackets=$rp;TxPackets=$tp}}|ConvertTo-Csv -NoType";

    /// One row, matching `protocol.NetInterface`.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct InterfaceRow {
        pub name: String,
        pub state: &'static str,
        pub mac: String,
        pub mtu: i64,
        pub ips: Vec<String>,
        pub rx_bytes: u64,
        pub tx_bytes: u64,
        pub rx_packets: u64,
        pub tx_packets: u64,
    }

    fn norm_mac(raw: &str) -> String {
        let oct = |p: &str| (p.len() == 2).then(|| u8::from_str_radix(p, 16).ok())?;
        let bs: Option<Vec<u8>> = raw.trim().split([':', '-']).map(oct).collect();
        match bs.as_deref() {
            Some([a, b, c, d, e, f])
                if ![[0; 6], [2, 0, 0, 0, 0, 0]].contains(&[*a, *b, *c, *d, *e, *f]) =>
            {
                format!("{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}")
            }
            _ => String::new(),
        }
    }

    fn clean_ips(raw: &str) -> Vec<String> {
        let parse = |e: &str| {
            let (addr, pfx) = e.trim().split_once('/')?;
            let ip = addr.split('%').next()?.parse::<IpAddr>().ok()?;
            let n = pfx.trim().parse::<u8>().ok()?;
            (n <= if ip.is_ipv4() { 32 } else { 128 }).then(|| format!("{ip}/{n}"))
        };
        raw.split(';').filter_map(parse).collect()
    }

    /// Parses PowerShell `ConvertTo-Csv` output for network adapters and counters.
    pub fn parse_interface_csv(csv: &str) -> Vec<InterfaceRow> {
        const COLS: &str = "Name,Status,MacAddress,Mtu,Ips,RxBytes,TxBytes,RxPackets,TxPackets";
        let (mut idx, mut rows) = (None::<Vec<usize>>, Vec::new());
        let lines = strip_bom(csv).lines().map(str::trim);
        for line in lines.filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let Some(f) = split_csv(line) else { continue };
            let Some(c) = &idx else {
                let find = |k: &str| f.iter().position(|h| h.eq_ignore_ascii_case(k));
                idx = COLS.split(',').map(find).collect();
                continue;
            };
            let g = |i: usize| f.get(c[i]).map_or("", String::as_str).trim();
            let (name, lo) = (g(0), g(0).to_ascii_lowercase());
            if name.is_empty() || lo == "lo" || lo.starts_with("loopback") {
                continue;
            }
            let u = |i: usize| g(i).parse().unwrap_or(0);
            let state = if g(1).eq_ignore_ascii_case("up") {
                "up"
            } else {
                "down"
            };
            rows.push(InterfaceRow {
                name: name.into(),
                state,
                mac: norm_mac(g(2)),
                mtu: g(3).parse().unwrap_or(0).max(0),
                ips: clean_ips(g(4)),
                rx_bytes: u(5),
                tx_bytes: u(6),
                rx_packets: u(7),
                tx_packets: u(8),
            });
        }
        rows
    }

    /// The interface list of this host.
    pub fn interface_rows() -> io::Result<Vec<InterfaceRow>> {
        #[cfg(target_os = "windows")]
        return Ok(parse_interface_csv(&super::run_ps(PS_NET)?));
        #[cfg(not(target_os = "windows"))]
        Err(io::Error::new(io::ErrorKind::Unsupported, "windows only"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(id: &str, total: u64, free: u64, used_percent: f64) -> WindowsDiskMetric {
        let (device_id, used_bytes) = (id.into(), total.saturating_sub(free));
        WindowsDiskMetric {
            device_id,
            total_bytes: total,
            free_bytes: free,
            used_bytes,
            used_percent,
        }
    }

    /// Risk: bad `SystemDrive` overrides could point checks at an invalid path.
    #[test]
    fn sys_paths_normalizes_drive() {
        assert_eq!(default_root(Some("d:/")), PathBuf::from(r"D:\"));
        assert_eq!(default_root(Some("bad\0:")), PathBuf::from(r"C:\"));
        assert_eq!(default_root(None), PathBuf::from(r"C:\"));
        assert_eq!(SysPaths::new(r"E:\").root, PathBuf::from(r"E:\"));
    }

    /// Risk: mount conversion could drop roots, leak zero-size disks or drop error sources.
    #[test]
    fn mounts_convert_and_report_root_free() {
        let disks = [
            d("C:", 1000, 250, 75.0),
            d(r"D:\", 2000, 1500, 25.0),
            d("E:", 0, 0, 0.0),
        ];
        let list = mounts::mount_list_from(&disks);
        assert_eq!(list.mounts.len(), 2);
        assert_eq!(list.mounts[0].mount_point, r"C:\");
        assert_eq!(list.mounts[0].used, 750);
        assert_eq!(root_avail(&disks, Path::new(r"c:\")), "250");
        assert_eq!(root_avail(&disks, Path::new(r"Z:\")), "");
        let err = mounts::MountListError::MountTable(std::io::Error::other("cim"));
        assert!(err.to_string().contains("mount table") && Error::source(&err).is_some());
    }

    /// Risk: malformed CSV, redacted MACs, loopbacks or IPv6 zones could corrupt network/metadata output.
    #[test]
    fn interfaces_parse_and_pick_identity() {
        let csv = "\u{feff}\"RxPackets\",\"TxPackets\",\"RxBytes\",\"TxBytes\",\"Ips\",\"Mtu\",\"MacAddress\",\"Status\",\"Name\"\r\n\"10\",\"20\",\"1000\",\"2000\",\"127.0.0.1/8\",\"1500\",\"00-00-00-00-00-00\",\"Up\",\"Loopback Pseudo-Interface 1\"\r\n\"30\",\"40\",\"3000\",\"4000\",\"fe80::1%12/64;192.0.2.10/24;bad/99\",\"1500\",\"AA-BB-CC-DD-EE-FF\",\"Up\",\"Ethernet, Primary\"\r\n\"5\",\"6\",\"500\",\"600\",\"198.51.100.7/24\",\"1400\",\"02-00-00-00-00-00\",\"Disconnected\",\"Wi-Fi\"\r\n";
        let rows = interfaces::parse_interface_csv(csv);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].mac, "aa:bb:cc:dd:ee:ff");
        assert_eq!(rows[1].mac, "");
        assert_eq!(rows[0].ips, vec!["fe80::1/64", "192.0.2.10/24"]);
        assert_eq!(net_totals(&rows), (3500, 4600));
        let meta = finish_meta(BTreeMap::new(), &rows, true);
        assert_eq!(meta["ip_address"], "192.0.2.10");
        assert_eq!(meta["tailscale_installed"], "true");
    }

    /// Risk: counter resets, zero dt, NaN metrics or bad PATH entries could emit bogus telemetry or paths.
    #[test]
    fn sample_clamps_and_rates_safely() {
        let t0 = Instant::now();
        let t1 = t0 + std::time::Duration::from_secs(10);
        let mem = WindowsMemoryMetric {
            total_bytes: 1000,
            free_bytes: 400,
            used_bytes: 600,
            used_percent: 60.0,
        };
        let disks = [d("C:", 1000, 200, 80.0)];
        let (m, ds) = (Some(&mem), Some(&disks[..]));
        let mut s = Sampler::new(SysPaths::new(r"C:\"));
        let s1 = s.apply(Some(f64::NAN), m, ds, Some((1000, 2000)), t0);
        let s2 = s.apply(Some(125.0), m, ds, Some((1500, 1000)), t1);
        assert_eq!(s1.cpu_percent, 0.0);
        assert_eq!(s1.disk_percent, 80.0);
        assert_eq!(s2.cpu_percent, 100.0);
        assert_eq!(s2.net_tx_bytes_per_sec, 0.0);
        assert!((s2.net_rx_bytes_per_sec - 50.0).abs() < f64::EPSILON);
        let z = s.apply(None, None, None, Some((1600, 1200)), t1);
        assert_eq!(z.net_rx_bytes_per_sec, 0.0);
        assert_eq!(s.apply(None, None, None, None, t1).net_rx_bytes, 0.0);
        assert!(!cmd_exists("dir/cmd", r"C:\Tools"));
    }
}
