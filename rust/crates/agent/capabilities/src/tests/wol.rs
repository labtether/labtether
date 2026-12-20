//! `wol.send` tests: MAC parsing, 102-byte magic packet layout, default
//! broadcast selection, and real loopback UDP transmission.

use std::net::UdpSocket;
use std::time::Duration;

use labtether_protocol::WoLSendData;

use crate::wol::{answer, build_magic_packet, parse_mac, send_udp};

// Fault: magic packet is not 6 bytes of 0xFF followed by 16 copies of the MAC.
#[test]
fn magic_packet_layout_matches_wol_spec() {
    let mac = parse_mac("AA:BB:CC:DD:EE:FF").unwrap();
    assert_eq!(mac, [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
    let packet = build_magic_packet(mac);
    assert_eq!(packet.len(), 102);
    assert_eq!(&packet[..6], &[0xFF; 6]);
    for rep in 0..16 {
        let start = 6 + rep * 6;
        assert_eq!(&packet[start..start + 6], &mac, "repetition {rep}");
    }
}

// Faults: valid colon/dash/dot 48-bit MACs are rejected, or 64-bit/invalid
// MACs are accepted.
#[test]
fn parse_mac_matches_go_rules() {
    for valid in [
        "AA:BB:CC:DD:EE:FF",
        "aa:bb:cc:dd:ee:ff",
        "AA-BB-CC-DD-EE-FF",
        "aabb.ccdd.eeff",
        " 00:00:5e:00:53:01 ",
    ] {
        assert!(parse_mac(valid).is_ok(), "rejected valid MAC {valid:?}");
    }
    assert_eq!(parse_mac("").unwrap_err(), "empty MAC address");
    assert_eq!(
        parse_mac("AA:BB:CC:DD:EE:FF:00:11").unwrap_err(),
        "expected 48-bit MAC address, got 64-bit"
    );
    for invalid in [
        "invalid",
        "AA:BB-CC:DD:EE:FF",
        "AA:BB:CC:DD:EE:GG",
        "AA:BB:CC:DD:EE",
    ] {
        assert!(
            parse_mac(invalid).is_err(),
            "accepted invalid MAC {invalid:?}"
        );
    }
}

// Faults: empty broadcast does not default to 255.255.255.255:9, invalid MAC
// still calls send, or UDP packet sent on loopback is malformed.
#[test]
fn wol_answer_defaults_broadcast_and_sends_udp_on_loopback() {
    let mut seen_broadcast = String::new();
    let ok = answer(
        WoLSendData {
            request_id: "w1".into(),
            mac: "00:00:5e:00:53:0a".into(),
            broadcast: String::new(),
        },
        |_mac, broadcast| {
            seen_broadcast = broadcast.to_owned();
            Ok(())
        },
    );
    assert!(ok.ok);
    assert!(ok.error.is_empty());
    assert_eq!(seen_broadcast, "255.255.255.255:9");

    let bad = answer(
        WoLSendData {
            request_id: "w2".into(),
            mac: "not-a-mac".into(),
            broadcast: String::new(),
        },
        |_, _| panic!("send must not run for invalid MAC"),
    );
    assert!(!bad.ok);
    assert!(!bad.error.is_empty());

    // Real loopback UDP delivery: zero packets leave the host.
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let addr = receiver.local_addr().unwrap().to_string();
    let sent = answer(
        WoLSendData {
            request_id: "w3".into(),
            mac: "00:00:5e:00:53:0b".into(),
            broadcast: addr,
        },
        send_udp,
    );
    assert!(sent.ok, "{}", sent.error);
    let mut buf = [0u8; 128];
    let (n, _) = receiver.recv_from(&mut buf).unwrap();
    assert_eq!(n, 102);
    assert_eq!(
        &buf[..102],
        &build_magic_packet([0x00, 0x00, 0x5e, 0x00, 0x53, 0x0b])
    );
}
