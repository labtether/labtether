//! Win32 network adapter enumeration and 64-bit interface statistics.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_PREFIX, GetAdaptersAddresses, GetIfEntry2, IF_TYPE_SOFTWARE_LOOPBACK,
    IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6,
};

/// One non-loopback network adapter and its 64-bit counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceInfo {
    pub name: String,
    pub up: bool,
    pub mac: String,
    pub mtu: i64,
    pub ips: Vec<String>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_packets: u64,
    pub tx_packets: u64,
}

fn wide_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    loop {
        // SAFETY: `ptr` comes from Windows' `GetAdaptersAddresses` buffer and references a
        // NUL-terminated UTF-16 string, and every unit before `len` was not the NUL.
        let next = unsafe { ptr.add(len) };
        // SAFETY: `next` is inside that string, at the latest on its NUL.
        let unit = unsafe { *next };
        if unit == 0 {
            break;
        }
        len += 1;
    }
    // SAFETY: `ptr..ptr + len` is the initialized UTF-16 slice scanned above.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16_lossy(slice)
}

fn format_mac(bytes: &[u8], len: u32) -> String {
    if len != 6 || bytes.len() < 6 {
        return String::new();
    }
    let mac = [bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]];
    if mac == [0; 6] || mac == [2, 0, 0, 0, 0, 0] {
        return String::new();
    }
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// Converts a Win32 `IN_ADDR` (`S_un.S_addr`, stored in network byte order) into an `Ipv4Addr`.
fn ipv4_from_s_addr(raw: u32) -> Ipv4Addr {
    Ipv4Addr::from(raw.to_ne_bytes())
}

fn read_unicast_ips(adapter: &IP_ADAPTER_ADDRESSES_LH) -> Vec<String> {
    let mut ips = Vec::new();
    let mut cursor = adapter.FirstUnicastAddress;
    while !cursor.is_null() {
        // SAFETY: `cursor` is a valid link inside the `GetAdaptersAddresses` buffer.
        let unicast = unsafe { &*cursor };
        let sock = unicast.Address.lpSockaddr;
        let prefix = unicast.OnLinkPrefixLength;
        if !sock.is_null() {
            // SAFETY: `sock` points to a valid `SOCKADDR` header whose family
            // field identifies whether it is `SOCKADDR_IN` or `SOCKADDR_IN6`.
            let family = unsafe { (*sock).sa_family };
            if family == AF_INET && prefix <= 32 {
                // SAFETY: `family == AF_INET` confirms `sock` holds a `SOCKADDR_IN`.
                let addr_in = unsafe { &*(sock as *const SOCKADDR_IN) };
                // SAFETY: reading `S_un.S_addr` from a valid `IN_ADDR` union.
                let raw = unsafe { addr_in.sin_addr.S_un.S_addr };
                let ip = IpAddr::V4(ipv4_from_s_addr(raw));
                ips.push(format!("{ip}/{prefix}"));
            } else if family == AF_INET6 && prefix <= 128 {
                // SAFETY: `family == AF_INET6` confirms `sock` holds a `SOCKADDR_IN6`.
                let addr_in6 = unsafe { &*(sock as *const SOCKADDR_IN6) };
                // SAFETY: reading `u.Byte` from a valid `IN6_ADDR` union.
                let octets = unsafe { addr_in6.sin6_addr.u.Byte };
                let ip = IpAddr::V6(Ipv6Addr::from(octets));
                ips.push(format!("{ip}/{prefix}"));
            }
        }
        cursor = unicast.Next;
    }
    ips
}

fn read_if_counters(adapter: &IP_ADAPTER_ADDRESSES_LH) -> (u64, u64, u64, u64) {
    // SAFETY: `MIB_IF_ROW2` is a plain-old-data C struct where zero is valid.
    let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
    row.InterfaceLuid = adapter.Luid;
    // SAFETY: `row` is valid and `InterfaceLuid` selects the adapter to query.
    if unsafe { GetIfEntry2(&mut row) } != ERROR_SUCCESS {
        return (0, 0, 0, 0);
    }
    (
        row.InOctets,
        row.OutOctets,
        row.InUcastPkts.saturating_add(row.InNUcastPkts),
        row.OutUcastPkts.saturating_add(row.OutNUcastPkts),
    )
}

/// Lists non-loopback network interfaces and their 64-bit traffic counters.
pub fn list_interfaces() -> io::Result<Vec<InterfaceInfo>> {
    let mut size = 16_384u32;
    let mut buf: Vec<u64>;
    loop {
        buf = vec![0u64; (size as usize).div_ceil(8).max(1)];
        let mut out_len = (buf.len() * 8) as u32;
        // SAFETY: `buf` is 8-byte aligned with `out_len` writable bytes; on
        // `ERROR_BUFFER_OVERFLOW`, `out_len` holds the required size for retry.
        let status = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC as u32,
                GAA_FLAG_INCLUDE_PREFIX,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut out_len,
            )
        };
        if status == ERROR_SUCCESS {
            break;
        }
        if status == ERROR_BUFFER_OVERFLOW && out_len > size {
            size = out_len;
            continue;
        }
        return Err(io::Error::from_raw_os_error(status as i32));
    }

    let mut rows = Vec::new();
    let mut cursor = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !cursor.is_null() {
        // SAFETY: `cursor` traverses the linked list inside `buf`, which stays
        // borrowed immutably throughout this loop.
        let adapter = unsafe { &*cursor };
        let name = wide_ptr_to_string(adapter.FriendlyName);
        let lower = name.to_ascii_lowercase();
        if adapter.IfType != IF_TYPE_SOFTWARE_LOOPBACK
            && !name.is_empty()
            && lower != "lo"
            && !lower.starts_with("loopback")
        {
            let (rx_bytes, tx_bytes, rx_packets, tx_packets) = read_if_counters(adapter);
            rows.push(InterfaceInfo {
                name,
                up: adapter.OperStatus == IfOperStatusUp,
                mac: format_mac(&adapter.PhysicalAddress, adapter.PhysicalAddressLength),
                mtu: i64::from(adapter.Mtu),
                ips: read_unicast_ips(adapter),
                rx_bytes,
                tx_bytes,
                rx_packets,
                tx_packets,
            });
        }
        cursor = adapter.Next;
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: `IN_ADDR.S_un.S_addr` is stored in network byte order; converting it through
    /// `Ipv4Addr::from(u32)` reverses every Windows IPv4 address on little-endian hosts.
    #[test]
    fn ipv4_from_s_addr_preserves_network_byte_order() {
        let raw = u32::from_ne_bytes([192, 0, 2, 10]);
        assert_eq!(ipv4_from_s_addr(raw), Ipv4Addr::new(192, 0, 2, 10));
    }
}
