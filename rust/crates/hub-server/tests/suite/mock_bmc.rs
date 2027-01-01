//! In-process authentic IPMI 2.0 RMCP+ / RAKP / AES-CBC-128 / SOL UDP server for integration tests.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use labtether_hub_server::ipmi::crypto::{
    CipherSuite, SessionKeys, rakp2_authcode, rakp3_authcode, verify_auth_bytes,
};
use tokio::net::UdpSocket;

const RMCP_HEADER: [u8; 4] = [0x06, 0x00, 0xFF, 0x07];
const AUTH_RMCP_PLUS: u8 = 0x06;
const PAYLOAD_IPMI: u8 = 0x00;
const PAYLOAD_SOL: u8 = 0x01;
const PAYLOAD_OPEN_REQ: u8 = 0x10;
const PAYLOAD_OPEN_RESP: u8 = 0x11;
const PAYLOAD_RAKP1: u8 = 0x12;
const PAYLOAD_RAKP2: u8 = 0x13;
const PAYLOAD_RAKP3: u8 = 0x14;
const PAYLOAD_RAKP4: u8 = 0x15;
const SOL_OP_BREAK: u8 = 0x10;

pub struct MockBmc {
    pub addr: SocketAddr,
    breaks: Arc<AtomicUsize>,
    deactivated: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    _task: tokio::task::JoinHandle<()>,
}

impl MockBmc {
    pub async fn start(suites: Vec<CipherSuite>, username: &str, password: &str) -> Self {
        let sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind mock BMC");
        let addr = sock.local_addr().expect("mock BMC addr");
        let breaks = Arc::new(AtomicUsize::new(0));
        let deactivated = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(run_bmc(
            sock,
            suites,
            username.to_owned(),
            password.to_owned(),
            Arc::clone(&breaks),
            Arc::clone(&deactivated),
            Arc::clone(&closed),
        ));
        Self {
            addr,
            breaks,
            deactivated,
            closed,
            _task: task,
        }
    }

    pub fn breaks_received(&self) -> usize {
        self.breaks.load(Ordering::Acquire)
    }

    pub fn was_deactivated(&self) -> bool {
        self.deactivated.load(Ordering::Acquire)
    }

    pub fn was_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

struct SessionState {
    suite: CipherSuite,
    console_sid: u32,
    managed_sid: u32,
    console_rand: [u8; 16],
    managed_rand: [u8; 16],
    managed_guid: [u8; 16],
    role: u8,
    keys: Option<SessionKeys>,
    tx_seq: u32,
    sol_seq: u8,
}

async fn run_bmc(
    sock: UdpSocket,
    allowed: Vec<CipherSuite>,
    username: String,
    password: String,
    breaks: Arc<AtomicUsize>,
    deactivated: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
) {
    let mut buf = [0u8; 2048];
    let mut state: Option<SessionState> = None;
    let mut next_sid: u32 = 0x5500_0001;

    while let Ok((len, peer)) = sock.recv_from(&mut buf).await {
        let pkt = &buf[..len];
        if pkt.len() < 16 || pkt[..4] != RMCP_HEADER || pkt[4] != AUTH_RMCP_PLUS {
            continue;
        }
        let ptype = pkt[5];
        let base_type = ptype & 0x3F;
        let plen = usize::from(u16::from_le_bytes([pkt[14], pkt[15]]));
        if 16 + plen > pkt.len() {
            continue;
        }
        let body = &pkt[16..16 + plen];

        match base_type {
            PAYLOAD_OPEN_REQ if body.len() >= 32 => {
                let console_sid = u32::from_le_bytes(body[4..8].try_into().unwrap());
                let auth = body[12];
                let integ = body[20];
                let conf = body[28];
                let requested = match (auth, integ, conf) {
                    (0x03, 0x04, 0x01) => Some(CipherSuite::Sha256Aes128),
                    (0x01, 0x01, 0x01) => Some(CipherSuite::Sha1Aes128),
                    _ => None,
                };
                if let Some(suite) = requested.filter(|s| allowed.contains(s)) {
                    let managed_sid = next_sid;
                    next_sid += 1;
                    state = Some(SessionState {
                        suite,
                        console_sid,
                        managed_sid,
                        console_rand: [0; 16],
                        managed_rand: [0x22; 16],
                        managed_guid: [0x33; 16],
                        role: 0x14,
                        keys: None,
                        tx_seq: 1,
                        sol_seq: 1,
                    });
                    let mut resp = vec![body[0], 0x00, 0x04, 0x00];
                    resp.extend_from_slice(&console_sid.to_le_bytes());
                    resp.extend_from_slice(&managed_sid.to_le_bytes());
                    resp.extend_from_slice(&body[8..32]);
                    send_unauth(&sock, peer, PAYLOAD_OPEN_RESP, &resp).await;
                } else {
                    // Real ones name the algorithm they lack and send nothing after that.
                    let resp = [body[0], 0x04, 0x00, 0x00];
                    send_unauth(&sock, peer, PAYLOAD_OPEN_RESP, &resp).await;
                }
            }
            PAYLOAD_RAKP1 if body.len() >= 28 => {
                let Some(sess) = state.as_mut() else { continue };
                let ulen = usize::from(body[27]);
                if body.len() < 28 + ulen {
                    continue;
                }
                let user = &body[28..28 + ulen];
                if user != username.as_bytes() {
                    let resp = [body[0], 0x0D, 0x00, 0x00];
                    send_unauth(&sock, peer, PAYLOAD_RAKP2, &resp).await;
                    continue;
                }
                sess.console_rand.copy_from_slice(&body[8..24]);
                sess.role = body[24];
                let hmac = rakp2_authcode(
                    sess.suite,
                    password.as_bytes(),
                    sess.console_sid,
                    sess.managed_sid,
                    &sess.console_rand,
                    &sess.managed_rand,
                    &sess.managed_guid,
                    sess.role,
                    user,
                )
                .unwrap();
                let mut resp = vec![body[0], 0x00, 0x00, 0x00];
                resp.extend_from_slice(&sess.console_sid.to_le_bytes());
                resp.extend_from_slice(&sess.managed_rand);
                resp.extend_from_slice(&sess.managed_guid);
                resp.extend_from_slice(&hmac);
                send_unauth(&sock, peer, PAYLOAD_RAKP2, &resp).await;
            }
            PAYLOAD_RAKP3 if body.len() >= 8 => {
                let Some(sess) = state.as_mut() else { continue };
                let expected = rakp3_authcode(
                    sess.suite,
                    password.as_bytes(),
                    &sess.managed_rand,
                    sess.console_sid,
                    sess.role,
                    username.as_bytes(),
                )
                .unwrap();
                let got = &body[8..];
                if verify_auth_bytes(&expected, got).is_err() {
                    let resp = [body[0], 0x0F, 0x00, 0x00];
                    send_unauth(&sock, peer, PAYLOAD_RAKP4, &resp).await;
                    continue;
                }
                let keys = SessionKeys::derive(
                    sess.suite,
                    password.as_bytes(),
                    &sess.console_rand,
                    &sess.managed_rand,
                    sess.role,
                    username.as_bytes(),
                )
                .unwrap();
                let icv = keys
                    .rakp4_icv(&sess.console_rand, sess.managed_sid, &sess.managed_guid)
                    .unwrap();
                sess.keys = Some(keys);
                let mut resp = vec![body[0], 0x00, 0x00, 0x00];
                resp.extend_from_slice(&sess.console_sid.to_le_bytes());
                resp.extend_from_slice(&icv);
                send_unauth(&sock, peer, PAYLOAD_RAKP4, &resp).await;
            }
            PAYLOAD_IPMI | PAYLOAD_SOL => {
                let Some(sess) = state.as_mut() else { continue };
                let Some(keys) = sess.keys.as_ref() else {
                    continue;
                };
                let tag_len = keys.suite().auth_code_len();
                if pkt.len() < 16 + plen + 2 + tag_len {
                    continue;
                }
                let tag_start = pkt.len() - tag_len;
                if keys
                    .verify_integrity(&pkt[4..tag_start], &pkt[tag_start..])
                    .is_err()
                {
                    continue;
                }
                let Ok(plain) = keys.decrypt_payload(body) else {
                    continue;
                };
                if base_type == PAYLOAD_IPMI && plain.len() >= 7 {
                    let rq_seq = plain[4] >> 2;
                    let cmd = plain[5];
                    let reply_data: Vec<u8> = match cmd {
                        // Get Device ID -> dev=0x20, fw=3.14, IPMI 2.0 (0x02)
                        0x01 => vec![0x20, 0x01, 0x03, 0x14, 0x02, 0xFF],
                        // Activate Payload (SOL) -> max inbound/outbound 240 bytes
                        0x48 => vec![0x00, 0x00, 0x00, 0x00, 0xF0, 0x00, 0xF0, 0x00],
                        0x49 => {
                            deactivated.store(true, Ordering::Release);
                            Vec::new()
                        }
                        0x3C => {
                            closed.store(true, Ordering::Release);
                            Vec::new()
                        }
                        _ => Vec::new(),
                    };
                    let ipmb = encode_ipmb_reply(0x07, rq_seq, cmd, 0x00, &reply_data);
                    send_encrypted(&sock, peer, sess, PAYLOAD_IPMI, &ipmb).await;
                    if cmd == 0x48 {
                        let seq = take_sol_seq(&mut sess.sol_seq);
                        let mut banner = vec![seq, 0, 0, 0];
                        banner.extend_from_slice(b"BMC-SOL-READY\r\n");
                        send_encrypted(&sock, peer, sess, PAYLOAD_SOL, &banner).await;
                    }
                } else if base_type == PAYLOAD_SOL && plain.len() >= 4 {
                    let console_seq = plain[0] & 0x0F;
                    let op = plain[3];
                    let data = &plain[4..];
                    if console_seq == 0 {
                        continue;
                    }
                    let seq = take_sol_seq(&mut sess.sol_seq);
                    if op & SOL_OP_BREAK != 0 {
                        breaks.fetch_add(1, Ordering::AcqRel);
                        let mut reply = vec![seq, console_seq, 0, 0];
                        reply.extend_from_slice(b"[BREAK-ACK]\r\n");
                        send_encrypted(&sock, peer, sess, PAYLOAD_SOL, &reply).await;
                    } else {
                        let mut reply = vec![seq, console_seq, data.len() as u8, 0];
                        reply.extend_from_slice(b"ECHO:");
                        reply.extend_from_slice(data);
                        send_encrypted(&sock, peer, sess, PAYLOAD_SOL, &reply).await;
                    }
                }
            }
            _ => {}
        }
    }
}

fn take_sol_seq(next: &mut u8) -> u8 {
    let seq = *next;
    *next = if seq >= 15 { 1 } else { seq + 1 };
    seq
}

async fn send_unauth(sock: &UdpSocket, peer: SocketAddr, ptype: u8, payload: &[u8]) {
    let mut out = Vec::with_capacity(16 + payload.len());
    out.extend_from_slice(&RMCP_HEADER);
    out.push(AUTH_RMCP_PLUS);
    out.push(ptype);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.extend_from_slice(payload);
    let _ = sock.send_to(&out, peer).await;
}

async fn send_encrypted(
    sock: &UdpSocket,
    peer: SocketAddr,
    sess: &mut SessionState,
    base_type: u8,
    plain: &[u8],
) {
    let keys = sess.keys.as_ref().unwrap();
    let enc = keys.encrypt_payload(plain).unwrap();
    let seq = sess.tx_seq;
    sess.tx_seq += 1;
    let mut out = Vec::with_capacity(16 + enc.len() + 24);
    out.extend_from_slice(&RMCP_HEADER);
    out.push(AUTH_RMCP_PLUS);
    out.push(base_type | 0xC0);
    out.extend_from_slice(&sess.console_sid.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&(enc.len() as u16).to_le_bytes());
    out.extend_from_slice(&enc);
    let pad = (4 - ((out.len() - 4 + 2) % 4)) % 4;
    out.extend(std::iter::repeat_n(0xFF, pad));
    out.push(pad as u8);
    out.push(0x07);
    let tag = keys.sign_integrity(&out[4..]).unwrap();
    out.extend_from_slice(&tag);
    let _ = sock.send_to(&out, peer).await;
}

fn encode_ipmb_reply(netfn: u8, rq_seq: u8, cmd: u8, cc: u8, data: &[u8]) -> Vec<u8> {
    let rq_addr: u8 = 0x81;
    let netfn_lun = netfn << 2;
    let chk1 = 0u8.wrapping_sub(rq_addr.wrapping_add(netfn_lun));
    let rs_addr: u8 = 0x20;
    let rq_seq_lun = rq_seq << 2;
    let mut out = Vec::with_capacity(8 + data.len());
    out.extend_from_slice(&[rq_addr, netfn_lun, chk1, rs_addr, rq_seq_lun, cmd, cc]);
    out.extend_from_slice(data);
    let sum = out[3..].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    out.push(0u8.wrapping_sub(sum));
    out
}
