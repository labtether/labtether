//! Wake-on-LAN: `wol.send`, ported from Go's `internal/wol/wol.go` and
//! `internal/agentcore/system/wol.go`.
//!
//! Pure UDP with no subprocesses. A LabTether 2 Hub is told `cap_wol=send` on
//! Linux; a v3 Hub may ask every platform with `sysop.power.wake`.

use std::net::{ToSocketAddrs, UdpSocket};

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_protocol::{MSG_WOL_RESULT, MSG_WOL_SEND, WoLResultData, WoLSendData};

const MAGIC_PACKET_LEN: usize = 102;
const DEFAULT_BROADCAST: &str = "255.255.255.255:9";

pub fn register(features: &mut Features, _settings: &Settings) {
    features.on_request(MSG_WOL_SEND, MSG_WOL_RESULT, request_id, |req| {
        answer(req, send_udp)
    });
}

fn request_id(req: &WoLSendData) -> &str {
    &req.request_id
}

/// Builds a 102-byte Wake-on-LAN magic packet: 6 bytes of `0xFF` followed by
/// the 6-byte target MAC repeated 16 times.
pub(crate) fn build_magic_packet(mac: [u8; 6]) -> [u8; MAGIC_PACKET_LEN] {
    let mut packet = [0u8; MAGIC_PACKET_LEN];
    packet[..6].fill(0xFF);
    for rep in 0..16 {
        let start = 6 + rep * 6;
        packet[start..start + 6].copy_from_slice(&mac);
    }
    packet
}

/// Parses a 48-bit MAC address in Go `net.ParseMAC` notation (`aa:bb:cc:dd:ee:ff`,
/// `aa-bb-cc-dd-ee-ff`, or Cisco `aabb.ccdd.eeff`). Rejects 64-bit / 160-bit
/// addresses with Go's message.
pub(crate) fn parse_mac(raw: &str) -> Result<[u8; 6], String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty MAC address".to_owned());
    }
    let bytes = trimmed.as_bytes();
    let parsed: Vec<u8> = if bytes.len() >= 3 && matches!(bytes[2], b':' | b'-') {
        let sep = bytes[2] as char;
        parse_byte_groups(trimmed, sep)?
    } else if bytes.len() >= 5 && bytes[4] == b'.' {
        parse_word_groups(trimmed)?
    } else {
        return Err(format!("address {trimmed}: invalid MAC address"));
    };

    if parsed.len() != 6 {
        return Err(format!(
            "expected 48-bit MAC address, got {}-bit",
            parsed.len() * 8
        ));
    }
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&parsed);
    Ok(mac)
}

fn parse_byte_groups(trimmed: &str, sep: char) -> Result<Vec<u8>, String> {
    let parts: Vec<&str> = trimmed.split(sep).collect();
    if !matches!(parts.len(), 6 | 8 | 20) {
        return Err(format!("address {trimmed}: invalid MAC address"));
    }
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("address {trimmed}: invalid MAC address"));
        }
        let value = u8::from_str_radix(part, 16)
            .map_err(|_| format!("address {trimmed}: invalid MAC address"))?;
        out.push(value);
    }
    Ok(out)
}

fn parse_word_groups(trimmed: &str) -> Result<Vec<u8>, String> {
    let parts: Vec<&str> = trimmed.split('.').collect();
    if !matches!(parts.len(), 3 | 4 | 10) {
        return Err(format!("address {trimmed}: invalid MAC address"));
    }
    let mut out = Vec::with_capacity(parts.len() * 2);
    for part in parts {
        if part.len() != 4 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("address {trimmed}: invalid MAC address"));
        }
        let hi = u8::from_str_radix(&part[..2], 16)
            .map_err(|_| format!("address {trimmed}: invalid MAC address"))?;
        let lo = u8::from_str_radix(&part[2..], 16)
            .map_err(|_| format!("address {trimmed}: invalid MAC address"))?;
        out.push(hi);
        out.push(lo);
    }
    Ok(out)
}

/// Sends a Wake-on-LAN magic packet over UDP to `broadcast_addr`.
pub(crate) fn send_udp(mac: [u8; 6], broadcast_addr: &str) -> Result<(), String> {
    let packet = build_magic_packet(mac);
    let addr = broadcast_addr.trim();
    let target = addr
        .to_socket_addrs()
        .map_err(|e| format!("failed to dial broadcast: {e}"))?
        .next()
        .ok_or_else(|| format!("failed to dial broadcast: no address for {addr}"))?;
    let bind_addr = if target.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let socket =
        UdpSocket::bind(bind_addr).map_err(|e| format!("failed to dial broadcast: {e}"))?;
    let _ = socket.set_broadcast(true);
    socket
        .connect(target)
        .map_err(|e| format!("failed to dial broadcast: {e}"))?;
    socket.send(&packet).map_err(|e| e.to_string())?;
    Ok(())
}

/// Go's `HandleWoLSend`: validates MAC, applies default broadcast address,
/// invokes `send`, and builds `wol.result`.
pub(crate) fn answer<F>(req: WoLSendData, send: F) -> WoLResultData
where
    F: FnOnce([u8; 6], &str) -> Result<(), String>,
{
    let mac = match parse_mac(&req.mac) {
        Ok(mac) => mac,
        Err(error) => {
            return WoLResultData {
                request_id: req.request_id,
                mac: req.mac,
                ok: false,
                error,
            };
        }
    };
    let broadcast = if req.broadcast.is_empty() {
        DEFAULT_BROADCAST
    } else {
        req.broadcast.as_str()
    };
    match send(mac, broadcast) {
        Ok(()) => {
            log::info!("wol: sent magic packet for {} via {broadcast}", req.mac);
            WoLResultData {
                request_id: req.request_id,
                mac: req.mac,
                ok: true,
                error: String::new(),
            }
        }
        Err(error) => WoLResultData {
            request_id: req.request_id,
            mac: req.mac,
            ok: false,
            error,
        },
    }
}
