//! Windows network interface list matching `linux::interfaces` and `macos::interfaces`.

use std::{io, net::IpAddr};

use super::{split_csv, strip_bom};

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
    return Ok(labtether_agent_windows_sys::list_interfaces()?
        .into_iter()
        .map(|r| InterfaceRow {
            name: r.name,
            state: if r.up { "up" } else { "down" },
            mac: r.mac,
            mtu: r.mtu.max(0),
            ips: r.ips,
            rx_bytes: r.rx_bytes,
            tx_bytes: r.tx_bytes,
            rx_packets: r.rx_packets,
            tx_packets: r.tx_packets,
        })
        .collect());
    #[cfg(not(target_os = "windows"))]
    Err(io::Error::new(io::ErrorKind::Unsupported, "windows only"))
}
