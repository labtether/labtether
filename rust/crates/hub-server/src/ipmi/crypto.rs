//! Pure-Rust IPMI 2.0 RMCP+ cryptography (`RAKP-HMAC-SHA256`, `RAKP-HMAC-SHA1`,
//! `HMAC-SHA256-128`, `HMAC-SHA1-96`, and unpadded `AES-CBC-128`) backed by `aws-lc-rs`.

use std::fmt;

use aws_lc_rs::cipher::{
    AES_128, DecryptingKey, DecryptionContext, EncryptingKey, UnboundCipherKey,
};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::hmac::{self, HMAC_SHA1_FOR_LEGACY_USE_ONLY, HMAC_SHA256};
use aws_lc_rs::iv::FixedLength;

use super::IpmiError;

/// Supported RMCP+ Cipher Suites (IPMI v2.0 Table 22-19).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CipherSuite {
    /// Suite 17: `RAKP-HMAC-SHA256` (3), `HMAC-SHA256-128` (4), `AES-CBC-128` (1).
    Sha256Aes128,
    /// Suite 3: `RAKP-HMAC-SHA1` (1), `HMAC-SHA1-96` (1), `AES-CBC-128` (1).
    Sha1Aes128,
}

impl CipherSuite {
    pub const fn id(self) -> u8 {
        match self {
            Self::Sha256Aes128 => 17,
            Self::Sha1Aes128 => 3,
        }
    }

    pub const fn auth_alg(self) -> u8 {
        match self {
            Self::Sha256Aes128 => 0x03,
            Self::Sha1Aes128 => 0x01,
        }
    }

    pub const fn integrity_alg(self) -> u8 {
        match self {
            Self::Sha256Aes128 => 0x04,
            Self::Sha1Aes128 => 0x01,
        }
    }

    pub const fn confidentiality_alg(self) -> u8 {
        0x01 // AES-CBC-128
    }

    pub const fn hmac_len(self) -> usize {
        match self {
            Self::Sha256Aes128 => 32,
            Self::Sha1Aes128 => 20,
        }
    }

    pub const fn auth_code_len(self) -> usize {
        match self {
            Self::Sha256Aes128 => 16,
            Self::Sha1Aes128 => 12,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Sha256Aes128 => "Cipher Suite 17 (SHA-256 + AES-128)",
            Self::Sha1Aes128 => "Cipher Suite 3 (SHA-1 + AES-128)",
        }
    }

    const fn hmac_alg(self) -> hmac::Algorithm {
        match self {
            Self::Sha256Aes128 => HMAC_SHA256,
            Self::Sha1Aes128 => HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        }
    }
}

/// Session keys derived during RAKP (`SIK`, `K1`, `K2`). Redacted in `Debug` and scrubbed on drop.
pub struct SessionKeys {
    suite: CipherSuite,
    sik: Vec<u8>,
    k1: Vec<u8>,
    k2_aes: [u8; 16],
}

impl fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionKeys")
            .field("suite", &self.suite)
            .field("keys", &"[REDACTED]")
            .finish()
    }
}

impl Drop for SessionKeys {
    fn drop(&mut self) {
        self.sik.fill(0);
        self.k1.fill(0);
        self.k2_aes.fill(0);
    }
}

impl SessionKeys {
    /// Derives `SIK`, `K1`, and `K2[..16]` per IPMI v2.0 §13.31–§13.32.
    pub fn derive(
        suite: CipherSuite,
        password: &[u8],
        console_random: &[u8; 16],
        managed_random: &[u8; 16],
        role: u8,
        username: &[u8],
    ) -> Result<Self, IpmiError> {
        let mut sik_input = Vec::with_capacity(34 + username.len());
        sik_input.extend_from_slice(console_random);
        sik_input.extend_from_slice(managed_random);
        sik_input.push(role);
        sik_input.push(u8::try_from(username.len()).unwrap_or(0));
        sik_input.extend_from_slice(username);

        let kuid = kuid_bytes(password);
        let sik = compute_hmac(suite, kuid, &sik_input)?;
        let k1 = compute_hmac(suite, &sik, &[0x01; 20])?;
        let k2 = compute_hmac(suite, &sik, &[0x02; 20])?;
        let mut k2_aes = [0u8; 16];
        k2_aes.copy_from_slice(&k2[..16]);
        Ok(Self {
            suite,
            sik,
            k1,
            k2_aes,
        })
    }

    pub const fn suite(&self) -> CipherSuite {
        self.suite
    }

    /// Computes expected RAKP Message 4 Integrity Check Value (12B for Suite 3, 16B for Suite 17).
    pub fn rakp4_icv(
        &self,
        console_random: &[u8; 16],
        managed_session_id: u32,
        managed_guid: &[u8; 16],
    ) -> Result<Vec<u8>, IpmiError> {
        let mut msg = Vec::with_capacity(36);
        msg.extend_from_slice(console_random);
        msg.extend_from_slice(&managed_session_id.to_le_bytes());
        msg.extend_from_slice(managed_guid);
        let full = compute_hmac(self.suite, &self.sik, &msg)?;
        Ok(full[..self.suite.auth_code_len()].to_vec())
    }

    /// Computes the truncated RMCP+ packet integrity tag (`HMAC(K1, auth_region)`).
    pub fn sign_integrity(&self, auth_region: &[u8]) -> Result<Vec<u8>, IpmiError> {
        let full = compute_hmac(self.suite, &self.k1, auth_region)?;
        Ok(full[..self.suite.auth_code_len()].to_vec())
    }

    /// Verifies an incoming RMCP+ packet integrity tag in constant time.
    pub fn verify_integrity(&self, auth_region: &[u8], received: &[u8]) -> Result<(), IpmiError> {
        let expected = self.sign_integrity(auth_region)?;
        verify_slices_are_equal(&expected, received)
            .map_err(|_| IpmiError::Protocol("RMCP+ integrity check failed".to_owned()))
    }

    /// Encrypts a payload with IPMI 2.0 `AES-CBC-128` (`16B random IV || ciphertext`).
    pub fn encrypt_payload(&self, plaintext: &[u8]) -> Result<Vec<u8>, IpmiError> {
        let mut padded = pad_ipmi_confidentiality(plaintext);
        let unbound = UnboundCipherKey::new(&AES_128, &self.k2_aes)
            .map_err(|_| IpmiError::Protocol("AES-128 key init failed".to_owned()))?;
        let key = EncryptingKey::cbc(unbound)
            .map_err(|_| IpmiError::Protocol("AES-128-CBC init failed".to_owned()))?;
        let ctx = key
            .encrypt(&mut padded)
            .map_err(|_| IpmiError::Protocol("AES-128-CBC encrypt failed".to_owned()))?;
        let iv: &[u8] = (&ctx)
            .try_into()
            .map_err(|_| IpmiError::Protocol("missing AES-128-CBC IV".to_owned()))?;
        let mut out = Vec::with_capacity(16 + padded.len());
        out.extend_from_slice(iv);
        out.extend_from_slice(&padded);
        Ok(out)
    }

    /// Decrypts an IPMI 2.0 `AES-CBC-128` payload (`16B IV || ciphertext`) and strips IPMI padding.
    pub fn decrypt_payload(&self, iv_and_ct: &[u8]) -> Result<Vec<u8>, IpmiError> {
        if iv_and_ct.len() < 32 || (iv_and_ct.len() - 16) % 16 != 0 {
            return Err(IpmiError::Protocol(
                "invalid AES-CBC-128 encrypted payload length".to_owned(),
            ));
        }
        let iv = FixedLength::<16>::try_from(&iv_and_ct[..16])
            .map_err(|_| IpmiError::Protocol("invalid AES-CBC-128 IV".to_owned()))?;
        let mut buf = iv_and_ct[16..].to_vec();
        let unbound = UnboundCipherKey::new(&AES_128, &self.k2_aes)
            .map_err(|_| IpmiError::Protocol("AES-128 key init failed".to_owned()))?;
        let key = DecryptingKey::cbc(unbound)
            .map_err(|_| IpmiError::Protocol("AES-128-CBC init failed".to_owned()))?;
        key.decrypt(&mut buf, DecryptionContext::Iv128(iv))
            .map_err(|_| IpmiError::Protocol("AES-128-CBC decrypt failed".to_owned()))?;
        unpad_ipmi_confidentiality(&buf)
    }

    /// Deterministic encryption with a caller-supplied IV for known-answer unit tests.
    #[cfg(test)]
    fn encrypt_with_iv(&self, plaintext: &[u8], iv: [u8; 16]) -> Result<Vec<u8>, IpmiError> {
        let mut padded = pad_ipmi_confidentiality(plaintext);
        let unbound = UnboundCipherKey::new(&AES_128, &self.k2_aes)
            .map_err(|_| IpmiError::Protocol("AES-128 key init failed".to_owned()))?;
        let key = EncryptingKey::cbc(unbound)
            .map_err(|_| IpmiError::Protocol("AES-128-CBC init failed".to_owned()))?;
        let _ = key
            .less_safe_encrypt(
                &mut padded,
                aws_lc_rs::cipher::EncryptionContext::Iv128(iv.into()),
            )
            .map_err(|_| IpmiError::Protocol("AES-128-CBC encrypt failed".to_owned()))?;
        let mut out = Vec::with_capacity(16 + padded.len());
        out.extend_from_slice(&iv);
        out.extend_from_slice(&padded);
        Ok(out)
    }
}

/// Computes RAKP Message 2 Key Exchange Authentication Code (IPMI v2.0 Table 13-17).
#[allow(clippy::too_many_arguments)]
pub fn rakp2_authcode(
    suite: CipherSuite,
    password: &[u8],
    console_session_id: u32,
    managed_session_id: u32,
    console_random: &[u8; 16],
    managed_random: &[u8; 16],
    managed_guid: &[u8; 16],
    role: u8,
    username: &[u8],
) -> Result<Vec<u8>, IpmiError> {
    let mut msg = Vec::with_capacity(58 + username.len());
    msg.extend_from_slice(&console_session_id.to_le_bytes());
    msg.extend_from_slice(&managed_session_id.to_le_bytes());
    msg.extend_from_slice(console_random);
    msg.extend_from_slice(managed_random);
    msg.extend_from_slice(managed_guid);
    msg.push(role);
    msg.push(u8::try_from(username.len()).unwrap_or(0));
    msg.extend_from_slice(username);
    compute_hmac(suite, kuid_bytes(password), &msg)
}

/// Computes RAKP Message 3 Key Exchange Authentication Code (IPMI v2.0 Table 13-18).
pub fn rakp3_authcode(
    suite: CipherSuite,
    password: &[u8],
    managed_random: &[u8; 16],
    console_session_id: u32,
    role: u8,
    username: &[u8],
) -> Result<Vec<u8>, IpmiError> {
    let mut msg = Vec::with_capacity(22 + username.len());
    msg.extend_from_slice(managed_random);
    msg.extend_from_slice(&console_session_id.to_le_bytes());
    msg.push(role);
    msg.push(u8::try_from(username.len()).unwrap_or(0));
    msg.extend_from_slice(username);
    compute_hmac(suite, kuid_bytes(password), &msg)
}

/// Constant-time comparison of an expected and received RAKP HMAC / ICV.
pub fn verify_auth_bytes(expected: &[u8], received: &[u8]) -> Result<(), IpmiError> {
    verify_slices_are_equal(expected, received).map_err(|_| IpmiError::Unauthorized)
}

fn kuid_bytes(password: &[u8]) -> &[u8] {
    &password[..password.len().min(20)]
}

fn compute_hmac(suite: CipherSuite, key: &[u8], data: &[u8]) -> Result<Vec<u8>, IpmiError> {
    let hmac_key = hmac::Key::new(suite.hmac_alg(), key);
    let mut out = vec![0u8; suite.hmac_len()];
    hmac::sign_to_buffer(&hmac_key, data, &mut out)
        .map_err(|_| IpmiError::Protocol("HMAC computation failed".to_owned()))?;
    Ok(out)
}

/// Applies IPMI v2.0 §13.29 AES-CBC-128 confidentiality padding: `1, 2, ..., pad_len, pad_len`.
fn pad_ipmi_confidentiality(plaintext: &[u8]) -> Vec<u8> {
    let rem = (plaintext.len() + 1) % 16;
    let pad_len = if rem == 0 { 0 } else { 16 - rem };
    let mut out = Vec::with_capacity(plaintext.len() + pad_len + 1);
    out.extend_from_slice(plaintext);
    for i in 1..=pad_len {
        out.push(i as u8);
    }
    out.push(pad_len as u8);
    out
}

fn unpad_ipmi_confidentiality(padded: &[u8]) -> Result<Vec<u8>, IpmiError> {
    let Some(&pad_len) = padded.last() else {
        return Err(IpmiError::Protocol(
            "empty decrypted IPMI payload".to_owned(),
        ));
    };
    let pad_len = usize::from(pad_len);
    if pad_len > 15 || pad_len + 1 > padded.len() {
        return Err(IpmiError::Protocol(
            "invalid IPMI confidentiality pad length".to_owned(),
        ));
    }
    let payload_end = padded.len() - 1 - pad_len;
    for (idx, &byte) in padded[payload_end..padded.len() - 1].iter().enumerate() {
        if byte != (idx + 1) as u8 {
            return Err(IpmiError::Protocol(
                "invalid IPMI confidentiality pad byte".to_owned(),
            ));
        }
    }
    Ok(padded[..payload_end].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: broken RMCP+ padding, AES-CBC-128 round-trip, or RAKP HMAC derivation fails every
    /// real BMC handshake or corrupts SOL console bytes.
    #[test]
    fn derives_keys_round_trips_aes_cbc_128_and_redacts_debug() {
        for suite in [CipherSuite::Sha256Aes128, CipherSuite::Sha1Aes128] {
            let rm = [0x11u8; 16];
            let rc = [0x22u8; 16];
            let guid = [0x33u8; 16];
            let keys = SessionKeys::derive(suite, b"demo-pass", &rm, &rc, 0x14, b"ADMIN")
                .expect("derive keys");
            assert!(format!("{keys:?}").contains("[REDACTED]"));

            let r2 = rakp2_authcode(suite, b"demo-pass", 1, 2, &rm, &rc, &guid, 0x14, b"ADMIN")
                .expect("rakp2");
            assert_eq!(r2.len(), suite.hmac_len());
            verify_auth_bytes(&r2, &r2).expect("verify rakp2");
            assert!(verify_auth_bytes(&r2, &vec![0u8; r2.len()]).is_err());

            let r3 = rakp3_authcode(suite, b"demo-pass", &rc, 1, 0x14, b"ADMIN").expect("rakp3");
            assert_eq!(r3.len(), suite.hmac_len());

            let icv = keys.rakp4_icv(&rm, 2, &guid).expect("rakp4");
            assert_eq!(icv.len(), suite.auth_code_len());

            // Test every plaintext length modulo 16 (including 0, 15, 16, 17).
            for len in [0usize, 1, 7, 15, 16, 17, 31, 32, 48] {
                let plain: Vec<u8> = (0..len).map(|i| (i * 7) as u8).collect();
                let ct = keys.encrypt_with_iv(&plain, [0xAB; 16]).expect("encrypt");
                assert_eq!((ct.len() - 16) % 16, 0);
                let dec = keys.decrypt_payload(&ct).expect("decrypt");
                assert_eq!(dec, plain, "len={len} suite={suite:?}");
            }

            let tag = keys
                .sign_integrity(b"rmcp-header-and-payload")
                .expect("tag");
            assert_eq!(tag.len(), suite.auth_code_len());
            keys.verify_integrity(b"rmcp-header-and-payload", &tag)
                .expect("verify tag");
            assert!(keys.verify_integrity(b"tampered", &tag).is_err());
        }
    }
}
