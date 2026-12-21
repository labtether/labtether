//! Pure-Rust Ed25519 release signing and verification (`ed25519-dalek`).
//!
//! Signs release checksums (`SHA256SUMS`), `candidate-manifest.json`, and
//! desktop updater feed payloads in a 4-line minisign-compatible text envelope
//! with trusted comments and verified global signatures.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use data_encoding::BASE64;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{atomic_write_bytes, sha256_file, take_flag_value};

const PUBKEY_PREFIX: &[u8; 2] = b"RW";
const SIG_PREFIX: &[u8; 2] = b"ED";
const SECKEY_PREFIX: &[u8; 2] = b"LT";

#[derive(Clone)]
pub struct ReleaseSecretKey {
    pub key_id: [u8; 8],
    pub seed: [u8; 32],
    pub public_key: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasePublicKey {
    pub key_id: [u8; 8],
    pub public_key: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSignature {
    pub key_id: [u8; 8],
    pub signature: [u8; 64],
    pub trusted_comment: String,
    pub global_signature: [u8; 64],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdaterPlatformAsset {
    pub url: String,
    pub sha256: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopUpdaterFeed {
    pub schema_version: u32,
    pub version: String,
    pub pub_date_unix: u64,
    pub notes: String,
    pub platforms: BTreeMap<String, UpdaterPlatformAsset>,
}

#[cfg(test)]
pub fn keypair_from_seed(seed: [u8; 32], key_id: [u8; 8]) -> (ReleaseSecretKey, ReleasePublicKey) {
    let signing = SigningKey::from_bytes(&seed);
    let public_key = signing.verifying_key().to_bytes();
    (
        ReleaseSecretKey {
            key_id,
            seed,
            public_key,
        },
        ReleasePublicKey { key_id, public_key },
    )
}

#[cfg(test)]
pub fn encode_public_key(pub_key: &ReleasePublicKey) -> String {
    let mut raw = Vec::with_capacity(42);
    raw.extend_from_slice(PUBKEY_PREFIX);
    raw.extend_from_slice(&pub_key.key_id);
    raw.extend_from_slice(&pub_key.public_key);
    format!(
        "untrusted comment: labtether release public key\n{}\n",
        BASE64.encode(&raw)
    )
}

pub fn decode_public_key(text: &str) -> Result<ReleasePublicKey, String> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("untrusted comment:"))
        .ok_or("empty public key text")?;
    let raw = BASE64
        .decode(line.as_bytes())
        .map_err(|e| format!("decode public key base64: {e}"))?;
    if raw.len() != 42 || &raw[0..2] != PUBKEY_PREFIX {
        return Err("invalid minisign RW public key payload".to_owned());
    }
    let mut key_id = [0u8; 8];
    key_id.copy_from_slice(&raw[2..10]);
    let mut public_key = [0u8; 32];
    public_key.copy_from_slice(&raw[10..42]);
    VerifyingKey::from_bytes(&public_key)
        .map_err(|e| format!("invalid Ed25519 public key: {e}"))?;
    Ok(ReleasePublicKey { key_id, public_key })
}

#[cfg(test)]
pub fn encode_secret_key(secret: &ReleaseSecretKey) -> String {
    let mut raw = Vec::with_capacity(74);
    raw.extend_from_slice(SECKEY_PREFIX);
    raw.extend_from_slice(&secret.key_id);
    raw.extend_from_slice(&secret.seed);
    raw.extend_from_slice(&secret.public_key);
    BASE64.encode(&raw)
}

pub fn decode_secret_key(encoded: &str) -> Result<ReleaseSecretKey, String> {
    let raw = BASE64
        .decode(encoded.trim().as_bytes())
        .map_err(|e| format!("decode secret key base64: {e}"))?;
    if raw.len() != 74 || &raw[0..2] != SECKEY_PREFIX {
        return Err("invalid LabTether release secret key envelope".to_owned());
    }
    let mut key_id = [0u8; 8];
    key_id.copy_from_slice(&raw[2..10]);
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&raw[10..42]);
    let mut public_key = [0u8; 32];
    public_key.copy_from_slice(&raw[42..74]);
    let signing = SigningKey::from_bytes(&seed);
    if signing.verifying_key().to_bytes() != public_key {
        return Err("secret key seed does not match embedded public key".to_owned());
    }
    Ok(ReleaseSecretKey {
        key_id,
        seed,
        public_key,
    })
}

pub fn trusted_comment(filename: &str, version: &str, now_unix: Option<u64>) -> String {
    let ts = now_unix.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    });
    format!("timestamp:{ts}\tfile:{filename}\tversion:{version}")
}

#[cfg(test)]
pub fn sign_bytes(secret: &ReleaseSecretKey, payload: &[u8], comment: &str) -> String {
    let digest: [u8; 32] = Sha256::digest(payload).into();
    sign_prehashed(secret, &digest, comment)
}

pub fn sign_prehashed(
    secret: &ReleaseSecretKey,
    sha256_digest: &[u8; 32],
    comment: &str,
) -> String {
    let signing = SigningKey::from_bytes(&secret.seed);
    let sig_bytes = signing.sign(sha256_digest).to_bytes();

    let mut global_msg = Vec::with_capacity(64 + comment.len());
    global_msg.extend_from_slice(&sig_bytes);
    global_msg.extend_from_slice(comment.as_bytes());
    let global_bytes = signing.sign(&global_msg).to_bytes();

    let mut tagged = Vec::with_capacity(74);
    tagged.extend_from_slice(SIG_PREFIX);
    tagged.extend_from_slice(&secret.key_id);
    tagged.extend_from_slice(&sig_bytes);

    format!(
        "untrusted comment: signature from labtether release key\n{}\ntrusted comment: {comment}\n{}\n",
        BASE64.encode(&tagged),
        BASE64.encode(&global_bytes),
    )
}

pub fn parse_signature(sig_text: &str) -> Result<ParsedSignature, String> {
    let lines: Vec<&str> = sig_text.lines().map(str::trim_end).collect();
    if lines.len() < 4 {
        return Err("signature envelope must contain 4 lines".to_owned());
    }
    if !lines[0].starts_with("untrusted comment:") {
        return Err("signature missing untrusted comment header".to_owned());
    }
    let tagged = BASE64
        .decode(lines[1].trim().as_bytes())
        .map_err(|e| format!("decode signature line: {e}"))?;
    if tagged.len() != 74 || &tagged[0..2] != SIG_PREFIX {
        return Err("signature payload must be 74-byte ED tagged Ed25519 signature".to_owned());
    }
    let trusted_comment = lines[2]
        .strip_prefix("trusted comment:")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("signature missing trusted comment")?
        .to_owned();
    let global = BASE64
        .decode(lines[3].trim().as_bytes())
        .map_err(|e| format!("decode global signature: {e}"))?;
    if global.len() != 64 {
        return Err("global signature must be 64 bytes".to_owned());
    }
    let mut key_id = [0u8; 8];
    key_id.copy_from_slice(&tagged[2..10]);
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&tagged[10..74]);
    let mut global_signature = [0u8; 64];
    global_signature.copy_from_slice(&global);
    Ok(ParsedSignature {
        key_id,
        signature,
        trusted_comment,
        global_signature,
    })
}

pub fn verify_bytes(
    pub_key: &ReleasePublicKey,
    payload: &[u8],
    sig_text: &str,
) -> Result<ParsedSignature, String> {
    let digest: [u8; 32] = Sha256::digest(payload).into();
    verify_prehashed(pub_key, &digest, sig_text)
}

pub fn verify_prehashed(
    pub_key: &ReleasePublicKey,
    sha256_digest: &[u8; 32],
    sig_text: &str,
) -> Result<ParsedSignature, String> {
    let parsed = parse_signature(sig_text)?;
    if parsed.key_id != pub_key.key_id {
        return Err("signature key ID does not match public key".to_owned());
    }
    let verifying = VerifyingKey::from_bytes(&pub_key.public_key)
        .map_err(|e| format!("invalid verifying key: {e}"))?;
    let sig = Signature::from_bytes(&parsed.signature);
    verifying
        .verify(sha256_digest, &sig)
        .map_err(|_| "payload signature verification failed".to_owned())?;

    let mut global_msg = Vec::with_capacity(64 + parsed.trusted_comment.len());
    global_msg.extend_from_slice(&parsed.signature);
    global_msg.extend_from_slice(parsed.trusted_comment.as_bytes());
    let global_sig = Signature::from_bytes(&parsed.global_signature);
    verifying
        .verify(&global_msg, &global_sig)
        .map_err(|_| "trusted comment global signature verification failed".to_owned())?;
    Ok(parsed)
}

pub fn sign_file_to_path(
    secret: &ReleaseSecretKey,
    file: &Path,
    version: &str,
    sig_out: &Path,
) -> Result<String, String> {
    let (hex, _) = sha256_file(file)?;
    let digest = decode_sha256_bytes(&hex)?;
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let comment = trusted_comment(name, version, None);
    let sig = sign_prehashed(secret, &digest, &comment);
    atomic_write_bytes(sig_out, sig.as_bytes())?;
    Ok(sig)
}

pub fn verify_file(
    pub_key: &ReleasePublicKey,
    file: &Path,
    sig_path: &Path,
) -> Result<ParsedSignature, String> {
    let (hex, _) = sha256_file(file)?;
    let digest = decode_sha256_bytes(&hex)?;
    let sig_text =
        fs::read_to_string(sig_path).map_err(|e| format!("read {}: {e}", sig_path.display()))?;
    verify_prehashed(pub_key, &digest, &sig_text)
}

fn decode_sha256_bytes(hex: &str) -> Result<[u8; 32], String> {
    let bytes = data_encoding::HEXLOWER
        .decode(hex.as_bytes())
        .map_err(|e| format!("decode sha256 hex: {e}"))?;
    bytes
        .try_into()
        .map_err(|_| "sha256 digest must be 32 bytes".to_owned())
}

pub fn cmd_sign_file(args: &[String]) -> Result<(), String> {
    let (mut file, mut version, mut sig_out) = (None, None, None);
    let mut key_env = "LABTETHER_RELEASE_SIGNING_KEY".to_owned();
    let mut idx = 0;
    while idx < args.len() {
        let (flag, val) = take_flag_value(args, &mut idx)?;
        match flag {
            "--file" => file = Some(PathBuf::from(val)),
            "--version" => version = Some(val),
            "--out" => sig_out = Some(PathBuf::from(val)),
            "--key-env" => key_env = val,
            other => return Err(format!("unknown flag for sign-file: {other}")),
        }
    }
    let file = file.ok_or("missing required flag --file")?;
    let version = version.ok_or("missing required flag --version")?;
    let sig_out = sig_out.unwrap_or_else(|| PathBuf::from(format!("{}.sig", file.display())));
    let encoded = std::env::var(&key_env)
        .map_err(|_| format!("environment variable {key_env} is not set"))?;
    let secret = decode_secret_key(&encoded)?;
    let _ = sign_file_to_path(&secret, &file, &version, &sig_out)?;
    let pub_key = ReleasePublicKey {
        key_id: secret.key_id,
        public_key: secret.public_key,
    };
    let _ = verify_file(&pub_key, &file, &sig_out)?;
    println!("PASS  signed {} -> {}", file.display(), sig_out.display());
    Ok(())
}

pub fn cmd_verify_sig(args: &[String]) -> Result<(), String> {
    let (mut file, mut sig, mut pubkey_path) = (None, None, None);
    let mut check_feed = false;
    let mut idx = 0;
    while idx < args.len() {
        if args[idx] == "--updater-feed" {
            check_feed = true;
            idx += 1;
            continue;
        }
        let (flag, val) = take_flag_value(args, &mut idx)?;
        match flag {
            "--file" => file = Some(PathBuf::from(val)),
            "--sig" => sig = Some(PathBuf::from(val)),
            "--pubkey" => pubkey_path = Some(PathBuf::from(val)),
            other => return Err(format!("unknown flag for verify-sig: {other}")),
        }
    }
    let file = file.ok_or("missing required flag --file")?;
    let sig = sig.ok_or("missing required flag --sig")?;
    let pubkey_path = pubkey_path.ok_or("missing required flag --pubkey")?;
    let pub_text = fs::read_to_string(&pubkey_path)
        .map_err(|e| format!("read {}: {e}", pubkey_path.display()))?;
    let pub_key = decode_public_key(&pub_text)?;
    let parsed = if check_feed {
        let payload = fs::read(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
        let sig_text =
            fs::read_to_string(&sig).map_err(|e| format!("read {}: {e}", sig.display()))?;
        let parsed = verify_bytes(&pub_key, &payload, &sig_text)?;
        let feed: DesktopUpdaterFeed =
            serde_json::from_slice(&payload).map_err(|e| format!("parse updater feed: {e}"))?;
        if feed.schema_version != 1 || feed.platforms.is_empty() {
            return Err("invalid desktop updater feed schema or empty platforms".to_owned());
        }
        parsed
    } else {
        verify_file(&pub_key, &file, &sig)?
    };
    println!(
        "PASS  verified {} ({})",
        file.display(),
        parsed.trusted_comment
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: forged signatures, tampered trusted comments, or mismatched key IDs
    /// could trick desktop auto-updaters or promotion gates into accepting tampered artifacts.
    #[test]
    fn ed25519_sign_verify_and_tamper_rejection() {
        let (secret, pub_key) = keypair_from_seed([0x2Au8; 32], *b"LTKEY001");
        let pub_text = encode_public_key(&pub_key);
        assert_eq!(decode_public_key(&pub_text).unwrap(), pub_key);

        let sec_text = encode_secret_key(&secret);
        let decoded_sec = decode_secret_key(&sec_text).unwrap();
        assert_eq!(decoded_sec.public_key, pub_key.public_key);

        let payload = b"deadbeef  labtether-hub-rs-v3.0.0\n";
        let comment = trusted_comment("SHA256SUMS", "v3.0.0", Some(1_760_000_000));
        let sig = sign_bytes(&secret, payload, &comment);

        let verified = verify_bytes(&pub_key, payload, &sig).expect("valid sig");
        assert_eq!(verified.trusted_comment, comment);

        // Tampered payload fails.
        assert!(verify_bytes(&pub_key, b"tampered", &sig).is_err());

        // Tampered trusted comment fails global signature verification.
        let tampered_comment = sig.replace("v3.0.0", "v9.9.9");
        assert!(verify_bytes(&pub_key, payload, &tampered_comment).is_err());

        // Wrong key ID fails.
        let (_, other_pub) = keypair_from_seed([0x3Bu8; 32], *b"LTKEY002");
        assert!(verify_bytes(&other_pub, payload, &sig).is_err());

        // Desktop updater feed serialization + signature round-trip.
        let mut platforms = BTreeMap::new();
        platforms.insert(
            "darwin-universal".to_owned(),
            UpdaterPlatformAsset {
                url: "https://github.com/labtether/labtether/releases/download/v3.0.0/LabTether-v3.0.0-darwin-universal.app.tar.zst".to_owned(),
                sha256: "b".repeat(64),
                signature: sig.clone(),
            },
        );
        let feed = DesktopUpdaterFeed {
            schema_version: 1,
            version: "v3.0.0".to_owned(),
            pub_date_unix: 1_760_000_000,
            notes: "LabTether v3.0.0".to_owned(),
            platforms,
        };
        let feed_bytes = serde_json::to_vec(&feed).unwrap();
        let feed_sig = sign_bytes(
            &secret,
            &feed_bytes,
            "timestamp:1760000000\tfile:latest.json",
        );
        assert!(verify_bytes(&pub_key, &feed_bytes, &feed_sig).is_ok());
    }
}
