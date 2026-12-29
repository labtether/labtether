//! Atomic on-disk persistence and X.509 expiry/SAN checks for ACME account keys and certificates.

use std::fmt;
use std::fs;
use std::path::Path;

use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use x509_parser::extensions::GeneralName;
use x509_parser::parse_x509_certificate;

use super::jws::AcmeAccountKey;

/// Maximum renewal window before expiry (30 days, matching Let's Encrypt recommendation for 90-day certs).
const MAX_RENEWAL_LEAD_SECS: i64 = 30 * 86_400;

/// Metadata saved beside `account.key` so existing ACME accounts are reused across restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAccountMeta {
    pub directory_url: String,
    pub kid: String,
}

/// Certificate and private key loaded from disk with validity and renewal assessment.
pub struct CachedCert {
    pub certs: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
    pub dns_names: Vec<String>,
    pub not_before_unix: i64,
    pub not_after_unix: i64,
    pub needs_renewal: bool,
}

impl fmt::Debug for CachedCert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedCert")
            .field("cert_count", &self.certs.len())
            .field("dns_names", &self.dns_names)
            .field("not_before_unix", &self.not_before_unix)
            .field("not_after_unix", &self.not_after_unix)
            .field("needs_renewal", &self.needs_renewal)
            .field("key", &"[REDACTED]")
            .finish()
    }
}

/// Loads an existing ACME account key from `<cache_dir>/account.key`, or generates and persists one.
pub fn load_or_create_account_key(cache_dir: &Path) -> Result<AcmeAccountKey, String> {
    let path = cache_dir.join("account.key");
    if path.is_file() {
        let pem =
            fs::read(&path).map_err(|err| format!("failed to read '{}': {err}", path.display()))?;
        return AcmeAccountKey::from_pkcs8_pem(&pem);
    }
    let key = AcmeAccountKey::generate()?;
    write_atomic(&path, key.to_pkcs8_pem().as_bytes(), 0o600)?;
    Ok(key)
}

/// Loads saved ACME account metadata if it matches the active `directory_url`.
pub fn load_account_meta(cache_dir: &Path, directory_url: &str) -> Option<SavedAccountMeta> {
    let path = cache_dir.join("account.json");
    let bytes = fs::read(&path).ok()?;
    let meta: SavedAccountMeta = serde_json::from_slice(&bytes).ok()?;
    (meta.directory_url == directory_url && !meta.kid.trim().is_empty()).then_some(meta)
}

/// Saves ACME account metadata atomically (`0600`).
pub fn save_account_meta(cache_dir: &Path, meta: &SavedAccountMeta) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(meta)
        .map_err(|err| format!("failed to encode ACME account metadata: {err}"))?;
    write_atomic(&cache_dir.join("account.json"), &bytes, 0o600)
}

/// Persists an issued fullchain + private key atomically (`0644` / `0600`).
pub fn save_certificate_pair(
    cache_dir: &Path,
    fullchain_pem: &str,
    privkey_pem: &str,
) -> Result<(), String> {
    // Write private key first, then fullchain, each via temp file + rename.
    write_atomic(
        &cache_dir.join("privkey.pem"),
        privkey_pem.as_bytes(),
        0o600,
    )?;
    write_atomic(
        &cache_dir.join("fullchain.pem"),
        fullchain_pem.as_bytes(),
        0o644,
    )
}

/// Loads a cached certificate pair if valid right now and covering all `expected_domains`.
///
/// Returns `None` if missing, unreadable, expired, or missing any requested domain.
/// When valid today but inside its renewal window, returns `Some(cert)` with `needs_renewal = true`
/// so the Hub can serve HTTPS immediately while renewing in the background.
pub fn load_cached_cert(
    cache_dir: &Path,
    expected_domains: &[String],
    now_unix: i64,
) -> Option<CachedCert> {
    let cert_pem = fs::read(cache_dir.join("fullchain.pem")).ok()?;
    let key_pem = fs::read(cache_dir.join("privkey.pem")).ok()?;
    let certs = load_pem_certs(&cert_pem).ok()?;
    let key = load_pem_private_key(&key_pem).ok()?;
    let leaf = certs.first()?;
    let (_, parsed) = parse_x509_certificate(leaf.as_ref()).ok()?;
    let not_before_unix = parsed.validity().not_before.timestamp();
    let not_after_unix = parsed.validity().not_after.timestamp();
    if now_unix >= not_after_unix {
        return None;
    }

    let mut dns_names = Vec::new();
    if let Ok(Some(san_ext)) = parsed.subject_alternative_name() {
        for entry in &san_ext.value.general_names {
            if let GeneralName::DNSName(name) = entry {
                dns_names.push(name.to_ascii_lowercase());
            }
        }
    }
    let covers_all = expected_domains
        .iter()
        .all(|want| dns_names.iter().any(|got| got.eq_ignore_ascii_case(want)));
    if !covers_all {
        return None;
    }

    let needs_renewal = should_renew(not_before_unix, not_after_unix, now_unix);
    Some(CachedCert {
        certs,
        key,
        dns_names,
        not_before_unix,
        not_after_unix,
        needs_renewal,
    })
}

/// Returns `true` when remaining certificate lifetime is within `min(lifetime / 3, 30 days)`.
pub fn should_renew(not_before_unix: i64, not_after_unix: i64, now_unix: i64) -> bool {
    if now_unix >= not_after_unix {
        return true;
    }
    let lifetime = (not_after_unix - not_before_unix).max(0);
    let lead = (lifetime / 3).clamp(60, MAX_RENEWAL_LEAD_SECS);
    let remaining = not_after_unix - now_unix;
    remaining <= lead
}

fn write_atomic(path: &Path, contents: &[u8], mode: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create '{}': {err}", parent.display()))?;
    }
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("acme"),
        std::process::id()
    );
    let tmp = path.with_file_name(tmp_name);
    fs::write(&tmp, contents)
        .map_err(|err| format!("failed to write '{}': {err}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))
            .map_err(|err| format!("failed to chmod '{}': {err}", tmp.display()))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    fs::rename(&tmp, path).map_err(|err| format!("failed to persist '{}': {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};

    use super::*;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "lt-acme-storage-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    /// Risk: a broken renewal calculation lets certificates expire silently or spams renewals.
    #[test]
    fn renewal_window_scales_for_90_day_and_short_lived_certs() {
        let start = 1_700_000_000;
        let end_90d = start + 90 * 86_400;
        assert!(!should_renew(start, end_90d, start + 59 * 86_400));
        assert!(should_renew(start, end_90d, start + 60 * 86_400));
        assert!(should_renew(start, end_90d, end_90d + 1));

        let end_6d = start + 6 * 86_400;
        assert!(!should_renew(start, end_6d, start + 3 * 86_400));
        assert!(should_renew(start, end_6d, start + 4 * 86_400));
    }

    /// Risk: cached ACME certs are reused for wrong domains or persisted with loose permissions.
    #[test]
    fn persists_account_key_and_validates_cached_cert_domains() {
        let dir = temp_dir("persist");
        let k1 = load_or_create_account_key(&dir).expect("create");
        let k2 = load_or_create_account_key(&dir).expect("reload");
        assert_eq!(k1.thumbprint(), k2.thumbprint());

        let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("leaf key");
        let params = CertificateParams::new(vec!["hub.example.test".to_owned()]).expect("params");
        let cert = params.self_signed(&leaf_key).expect("self-signed");
        save_certificate_pair(&dir, &cert.pem(), &leaf_key.serialize_pem()).expect("save");

        let now = labtether_hub_db::unix_now();
        let loaded =
            load_cached_cert(&dir, &["hub.example.test".to_owned()], now).expect("cached cert");
        assert_eq!(loaded.dns_names, vec!["hub.example.test"]);
        assert!(load_cached_cert(&dir, &["other.example.test".to_owned()], now).is_none());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in ["account.key", "privkey.pem"] {
                let mode = fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{name} mode {mode:o}");
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
