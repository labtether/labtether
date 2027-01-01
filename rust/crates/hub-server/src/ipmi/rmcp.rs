//! IPMI 2.0 RMCP+ session handshake (Open Session + RAKP 1..4) and encrypted IPMB LAN commands.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::time::timeout;

use super::crypto::{CipherSuite, SessionKeys, rakp2_authcode, rakp3_authcode, verify_auth_bytes};
use super::{BmcTestInfo, IpmiConfig, IpmiError, bind_connected_udp};

pub(crate) const RMCP_HEADER: [u8; 4] = [0x06, 0x00, 0xFF, 0x07];
pub(crate) const AUTH_TYPE_RMCP_PLUS: u8 = 0x06;
pub(crate) const PAYLOAD_IPMI: u8 = 0x00;
pub(crate) const PAYLOAD_SOL: u8 = 0x01;
pub(crate) const PAYLOAD_OPEN_SESSION_REQ: u8 = 0x10;
pub(crate) const PAYLOAD_OPEN_SESSION_RESP: u8 = 0x11;
/// RMCP+ status codes of a BMC without an algorithm or a suite that was asked for.
const NO_SUCH_SUITE: [u8; 6] = [0x04, 0x05, 0x06, 0x07, 0x10, 0x11];
pub(crate) const PAYLOAD_RAKP1: u8 = 0x12;
pub(crate) const PAYLOAD_RAKP2: u8 = 0x13;
pub(crate) const PAYLOAD_RAKP3: u8 = 0x14;
pub(crate) const PAYLOAD_RAKP4: u8 = 0x15;
pub(crate) const PAYLOAD_FLAG_ENCRYPTED: u8 = 0x80;
pub(crate) const PAYLOAD_FLAG_AUTHENTICATED: u8 = 0x40;

const ROLE_ADMIN_NAME_ONLY: u8 = 0x14;
const PRIV_ADMIN: u8 = 0x04;
const PACKET_TIMEOUT: Duration = Duration::from_millis(1_500);
const MAX_RETRIES: usize = 3;
const MAX_UDP_PACKET: usize = 2048;

/// Authenticated IPMI 2.0 RMCP+ UDP session ready for IPMI commands and SOL streaming.
pub(crate) struct RmcpSession {
    pub(crate) socket: UdpSocket,
    pub(crate) console_session_id: u32,
    pub(crate) managed_session_id: u32,
    pub(crate) tx_seq: u32,
    pub(crate) rq_seq: u8,
    pub(crate) keys: SessionKeys,
}

/// Opens and authenticates an RMCP+ session, trying candidate cipher suites in priority order.
pub(crate) async fn open_authenticated_session(
    peer: SocketAddr,
    cfg: &IpmiConfig,
) -> Result<RmcpSession, IpmiError> {
    let suites = cfg.candidate_suites()?;
    let mut last_err = IpmiError::Timeout;
    for suite in suites {
        match handshake_with_suite(peer, cfg, suite).await {
            Ok(session) => return Ok(session),
            Err(IpmiError::UnsupportedSuite(id)) => {
                last_err = IpmiError::UnsupportedSuite(id);
                continue;
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err)
}

async fn handshake_with_suite(
    peer: SocketAddr,
    cfg: &IpmiConfig,
    suite: CipherSuite,
) -> Result<RmcpSession, IpmiError> {
    let socket = bind_connected_udp(peer).await?;
    let mut rand_buf = [0u8; 20];
    aws_lc_rs::rand::fill(&mut rand_buf)
        .map_err(|_| IpmiError::Protocol("random generation failed".to_owned()))?;
    let mut console_session_id = u32::from_le_bytes(rand_buf[0..4].try_into().unwrap());
    if console_session_id == 0 {
        console_session_id = 0x1A2B_3C4D;
    }
    let console_random: [u8; 16] = rand_buf[4..20].try_into().unwrap();

    // 1. RMCP+ Open Session Request / Response
    let open_req = build_open_session_req(console_session_id, suite);
    let open_resp = exchange_unauth(
        &socket,
        PAYLOAD_OPEN_SESSION_REQ,
        &open_req,
        PAYLOAD_OPEN_SESSION_RESP,
    )
    .await?;
    // A refusal can end after its status code.
    if open_resp.len() < 2 {
        return Err(IpmiError::Protocol(
            "short Open Session response".to_owned(),
        ));
    }
    let status = open_resp[1];
    if status != 0x00 {
        if NO_SUCH_SUITE.contains(&status) {
            return Err(IpmiError::UnsupportedSuite(suite.id()));
        }
        return Err(rmcp_status_error("Open Session", status));
    }
    if open_resp.len() < 12 {
        return Err(IpmiError::Protocol(
            "truncated Open Session response".to_owned(),
        ));
    }
    let managed_session_id = u32::from_le_bytes(open_resp[8..12].try_into().unwrap());

    // 2. RAKP Message 1 / Message 2
    let user = cfg.username.as_bytes();
    let pass = cfg.password.as_bytes();
    let rakp1 = build_rakp1(
        managed_session_id,
        &console_random,
        ROLE_ADMIN_NAME_ONLY,
        user,
    );
    let rakp2 = exchange_unauth(&socket, PAYLOAD_RAKP1, &rakp1, PAYLOAD_RAKP2).await?;
    if rakp2.len() < 2 {
        return Err(IpmiError::Protocol("short RAKP 2 response".to_owned()));
    }
    if rakp2[1] != 0x00 {
        return Err(rmcp_status_error("RAKP 2", rakp2[1]));
    }
    let expected_r2_len = 40 + suite.hmac_len();
    if rakp2.len() < expected_r2_len {
        return Err(IpmiError::Protocol("truncated RAKP 2 message".to_owned()));
    }
    let managed_random: [u8; 16] = rakp2[8..24].try_into().unwrap();
    let managed_guid: [u8; 16] = rakp2[24..40].try_into().unwrap();
    let received_r2_hmac = &rakp2[40..40 + suite.hmac_len()];

    let expected_r2_hmac = rakp2_authcode(
        suite,
        pass,
        console_session_id,
        managed_session_id,
        &console_random,
        &managed_random,
        &managed_guid,
        ROLE_ADMIN_NAME_ONLY,
        user,
    )?;
    verify_auth_bytes(&expected_r2_hmac, received_r2_hmac)?;

    // 3. Derive SIK, K1, K2 and send RAKP 3 / verify RAKP 4
    let keys = SessionKeys::derive(
        suite,
        pass,
        &console_random,
        &managed_random,
        ROLE_ADMIN_NAME_ONLY,
        user,
    )?;
    let r3_hmac = rakp3_authcode(
        suite,
        pass,
        &managed_random,
        console_session_id,
        ROLE_ADMIN_NAME_ONLY,
        user,
    )?;
    let mut rakp3 = Vec::with_capacity(8 + r3_hmac.len());
    rakp3.extend_from_slice(&[0x03, 0x00, 0x00, 0x00]);
    rakp3.extend_from_slice(&managed_session_id.to_le_bytes());
    rakp3.extend_from_slice(&r3_hmac);

    let rakp4 = exchange_unauth(&socket, PAYLOAD_RAKP3, &rakp3, PAYLOAD_RAKP4).await?;
    if rakp4.len() < 2 {
        return Err(IpmiError::Protocol("short RAKP 4 response".to_owned()));
    }
    if rakp4[1] != 0x00 {
        return Err(rmcp_status_error("RAKP 4", rakp4[1]));
    }
    let icv_len = suite.auth_code_len();
    if rakp4.len() < 8 + icv_len {
        return Err(IpmiError::Protocol("truncated RAKP 4 ICV".to_owned()));
    }
    let expected_icv = keys.rakp4_icv(&console_random, managed_session_id, &managed_guid)?;
    verify_auth_bytes(&expected_icv, &rakp4[8..8 + icv_len])?;

    Ok(RmcpSession {
        socket,
        console_session_id,
        managed_session_id,
        tx_seq: 1,
        rq_seq: 1,
        keys,
    })
}

impl RmcpSession {
    /// Sends an encrypted + authenticated RMCP+ payload (IPMI `0x00` or SOL `0x01`).
    pub(crate) async fn send_encrypted(
        &mut self,
        base_payload_type: u8,
        plaintext: &[u8],
    ) -> Result<(), IpmiError> {
        let packet = self.encode_encrypted_packet(base_payload_type, plaintext)?;
        self.socket
            .send(&packet)
            .await
            .map_err(|err| IpmiError::Transport(err.to_string()))?;
        Ok(())
    }

    pub(crate) fn encode_encrypted_packet(
        &mut self,
        base_payload_type: u8,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, IpmiError> {
        let encrypted = self.keys.encrypt_payload(plaintext)?;
        let seq = self.tx_seq;
        self.tx_seq = self.tx_seq.wrapping_add(1).max(1);
        let payload_type = base_payload_type | PAYLOAD_FLAG_ENCRYPTED | PAYLOAD_FLAG_AUTHENTICATED;
        let payload_len = u16::try_from(encrypted.len())
            .map_err(|_| IpmiError::Protocol("RMCP+ payload too large".to_owned()))?;

        let mut packet = Vec::with_capacity(4 + 12 + encrypted.len() + 24);
        packet.extend_from_slice(&RMCP_HEADER);
        packet.push(AUTH_TYPE_RMCP_PLUS);
        packet.push(payload_type);
        packet.extend_from_slice(&self.managed_session_id.to_le_bytes());
        packet.extend_from_slice(&seq.to_le_bytes());
        packet.extend_from_slice(&payload_len.to_le_bytes());
        packet.extend_from_slice(&encrypted);

        // RMCP+ integrity pad aligns authenticated region (starting at byte 4) to 4 bytes.
        let auth_len = packet.len() - 4;
        let pad_len = (4 - ((auth_len + 2) % 4)) % 4;
        packet.extend(std::iter::repeat_n(0xFF, pad_len));
        packet.push(pad_len as u8);
        packet.push(0x07);
        let tag = self.keys.sign_integrity(&packet[4..])?;
        packet.extend_from_slice(&tag);
        Ok(packet)
    }

    /// Decodes, authenticates, and decrypts an incoming RMCP+ UDP packet.
    /// Returns `(base_payload_type, plaintext)`.
    pub(crate) fn decode_packet(&self, datagram: &[u8]) -> Result<(u8, Vec<u8>), IpmiError> {
        if datagram.len() < 16 || datagram[..4] != RMCP_HEADER || datagram[4] != AUTH_TYPE_RMCP_PLUS
        {
            return Err(IpmiError::Protocol("not an RMCP+ packet".to_owned()));
        }
        let payload_type = datagram[5];
        let sid = u32::from_le_bytes(datagram[6..10].try_into().unwrap());
        if sid != self.console_session_id {
            return Err(IpmiError::Protocol("unexpected session ID".to_owned()));
        }
        let payload_len = usize::from(u16::from_le_bytes(datagram[14..16].try_into().unwrap()));
        let payload_end = 16 + payload_len;
        if payload_end > datagram.len() {
            return Err(IpmiError::Protocol("truncated RMCP+ payload".to_owned()));
        }
        if payload_type & PAYLOAD_FLAG_AUTHENTICATED == 0
            || payload_type & PAYLOAD_FLAG_ENCRYPTED == 0
        {
            return Err(IpmiError::Protocol(
                "BMC sent unencrypted or unauthenticated RMCP+ packet".to_owned(),
            ));
        }
        let tag_len = self.keys.suite().auth_code_len();
        if datagram.len() < payload_end + 2 + tag_len {
            return Err(IpmiError::Protocol(
                "truncated RMCP+ integrity trailer".to_owned(),
            ));
        }
        let tag_start = datagram.len() - tag_len;
        self.keys
            .verify_integrity(&datagram[4..tag_start], &datagram[tag_start..])?;
        let plaintext = self.keys.decrypt_payload(&datagram[16..payload_end])?;
        Ok((payload_type & 0x3F, plaintext))
    }

    /// Sends an IPMI command (`NetFn`, `Cmd`, `data`) and returns the response completion code + data.
    pub(crate) async fn ipmi_command(
        &mut self,
        netfn: u8,
        cmd: u8,
        data: &[u8],
    ) -> Result<(u8, Vec<u8>), IpmiError> {
        let rq_seq = self.rq_seq;
        self.rq_seq = (self.rq_seq + 1) & 0x3F;
        let ipmb = encode_ipmb_request(netfn, rq_seq, cmd, data);
        let mut buf = [0u8; MAX_UDP_PACKET];

        for _ in 0..MAX_RETRIES {
            self.send_encrypted(PAYLOAD_IPMI, &ipmb).await?;
            let deadline = tokio::time::Instant::now() + PACKET_TIMEOUT;
            while let Ok(Ok(len)) = timeout(
                deadline.saturating_duration_since(tokio::time::Instant::now()),
                self.socket.recv(&mut buf),
            )
            .await
            {
                let Ok((ptype, plain)) = self.decode_packet(&buf[..len]) else {
                    continue;
                };
                if ptype != PAYLOAD_IPMI || plain.len() < 8 {
                    continue;
                }
                if plain[4] >> 2 == rq_seq && plain[5] == cmd {
                    let cc = plain[6];
                    let body = plain[7..plain.len() - 1].to_vec();
                    return Ok((cc, body));
                }
            }
        }
        Err(IpmiError::Timeout)
    }

    /// Queries IPMI `Get Device ID` (`NetFn=0x06, Cmd=0x01`).
    pub(crate) async fn get_device_id(&mut self) -> Result<BmcTestInfo, IpmiError> {
        let (cc, data) = self.ipmi_command(0x06, 0x01, &[]).await?;
        if cc != 0x00 || data.len() < 5 {
            return Err(IpmiError::Protocol(format!(
                "Get Device ID returned completion code 0x{cc:02x}"
            )));
        }
        let ver = data[4];
        let ipmi_version = format!("{}.{}", ver & 0x0F, (ver >> 4) & 0x0F);
        Ok(BmcTestInfo {
            suite: self.keys.suite(),
            device_id: data[0],
            firmware_major: data[2] & 0x7F,
            firmware_minor_bcd: data[3],
            ipmi_version,
        })
    }

    /// Activates encrypted + authenticated SOL payload (`NetFn=0x06, Cmd=0x48`).
    /// Returns the maximum inbound (console -> BMC) SOL character payload size.
    pub(crate) async fn activate_sol(&mut self) -> Result<usize, IpmiError> {
        let req = [0x01, 0x01, 0xC0, 0x00, 0x00, 0x00];
        let (cc, data) = self.ipmi_command(0x06, 0x48, &req).await?;
        if cc != 0x00 {
            let why = match cc {
                0x80 => "SOL payload is already active in another session.".to_owned(),
                0x81 => "SOL payload is disabled on this BMC.".to_owned(),
                0x82 => "BMC reached its SOL activation limit.".to_owned(),
                _ => format!("BMC refused SOL activation (completion code 0x{cc:02x})."),
            };
            return Err(IpmiError::Protocol(why));
        }
        let max_inbound = if data.len() >= 6 {
            usize::from(u16::from_le_bytes([data[4], data[5]]))
                .saturating_sub(4)
                .clamp(16, 240)
        } else {
            128
        };
        Ok(max_inbound)
    }

    pub(crate) async fn deactivate_sol(&mut self) -> Result<(), IpmiError> {
        let req = [0x01, 0x01, 0x00, 0x00, 0x00, 0x00];
        let _ = self.ipmi_command(0x06, 0x49, &req).await;
        Ok(())
    }

    pub(crate) async fn close(&mut self) -> Result<(), IpmiError> {
        let sid = self.managed_session_id.to_le_bytes();
        let _ = self.ipmi_command(0x06, 0x3C, &sid).await;
        Ok(())
    }
}

fn build_open_session_req(console_session_id: u32, suite: CipherSuite) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(&[0x01, PRIV_ADMIN, 0x00, 0x00]);
    out.extend_from_slice(&console_session_id.to_le_bytes());
    out.extend_from_slice(&[0x00, 0x00, 0x00, 0x08, suite.auth_alg(), 0x00, 0x00, 0x00]);
    out.extend_from_slice(&[
        0x01,
        0x00,
        0x00,
        0x08,
        suite.integrity_alg(),
        0x00,
        0x00,
        0x00,
    ]);
    out.extend_from_slice(&[
        0x02,
        0x00,
        0x00,
        0x08,
        suite.confidentiality_alg(),
        0x00,
        0x00,
        0x00,
    ]);
    out
}

fn build_rakp1(
    managed_session_id: u32,
    console_random: &[u8; 16],
    role: u8,
    username: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(28 + username.len());
    out.extend_from_slice(&[0x02, 0x00, 0x00, 0x00]);
    out.extend_from_slice(&managed_session_id.to_le_bytes());
    out.extend_from_slice(console_random);
    out.push(role);
    out.extend_from_slice(&[0x00, 0x00]);
    out.push(u8::try_from(username.len()).unwrap_or(0));
    out.extend_from_slice(username);
    out
}

async fn exchange_unauth(
    socket: &UdpSocket,
    req_type: u8,
    payload: &[u8],
    expected_resp_type: u8,
) -> Result<Vec<u8>, IpmiError> {
    let mut packet = Vec::with_capacity(16 + payload.len());
    packet.extend_from_slice(&RMCP_HEADER);
    packet.push(AUTH_TYPE_RMCP_PLUS);
    packet.push(req_type);
    packet.extend_from_slice(&0u32.to_le_bytes());
    packet.extend_from_slice(&0u32.to_le_bytes());
    packet.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    packet.extend_from_slice(payload);

    let mut buf = [0u8; MAX_UDP_PACKET];
    for _ in 0..MAX_RETRIES {
        socket
            .send(&packet)
            .await
            .map_err(|err| IpmiError::Transport(err.to_string()))?;
        if let Ok(Ok(len)) = timeout(PACKET_TIMEOUT, socket.recv(&mut buf)).await
            && len >= 16
            && buf[..4] == RMCP_HEADER
            && buf[4] == AUTH_TYPE_RMCP_PLUS
            && (buf[5] & 0x3F) == expected_resp_type
        {
            let plen = usize::from(u16::from_le_bytes([buf[14], buf[15]]));
            if 16 + plen <= len {
                return Ok(buf[16..16 + plen].to_vec());
            }
        }
    }
    Err(IpmiError::Timeout)
}

pub(crate) fn encode_ipmb_request(netfn: u8, rq_seq: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
    let rs_addr: u8 = 0x20;
    let netfn_lun = netfn << 2;
    let chk1 = 0u8.wrapping_sub(rs_addr.wrapping_add(netfn_lun));
    let rq_addr: u8 = 0x81;
    let rq_seq_lun = rq_seq << 2;
    let mut out = Vec::with_capacity(7 + data.len());
    out.extend_from_slice(&[rs_addr, netfn_lun, chk1, rq_addr, rq_seq_lun, cmd]);
    out.extend_from_slice(data);
    let sum = out[3..].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    out.push(0u8.wrapping_sub(sum));
    out
}

fn rmcp_status_error(stage: &str, code: u8) -> IpmiError {
    match code {
        0x09 | 0x0A | 0x0C | 0x0D | 0x0F | 0x10 => IpmiError::Unauthorized,
        other => IpmiError::Protocol(format!("{stage} rejected by BMC (status 0x{other:02x})")),
    }
}
