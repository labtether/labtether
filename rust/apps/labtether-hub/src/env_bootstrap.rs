//! Post-quantum TLS auto-provisioning and Home Assistant add-on env bootstrap
//! for `labtether-hub-rs`.
//!
//! Supports `LABTETHER_API_TOKEN` -> `LABTETHER_OWNER_TOKEN` ->
//! `LABTETHER_API_TOKEN_FILE`, `LABTETHER_TLS_MODE=auto|disabled`, persisted
//! ECDSA P-256 CA and server certs under `${LABTETHER_DATA_DIR:-/data}/certs`,
//! SAN regeneration when `LABTETHER_EXTERNAL_URL` changes, and copying `ca.crt`
//! into `LABTETHER_CA_SHARE_DIR` with mode `0600`.

use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, SanType,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use url::Url;

pub struct TlsMaterial {
    pub certs: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
    pub strict_pq: bool,
    /// The CA the Hub made for itself, in automatic mode only.
    pub auto_ca_path: Option<PathBuf>,
}

pub fn non_empty_env_with(get: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    get(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

pub fn parse_bool_env_with(
    get: &impl Fn(&str) -> Option<String>,
    name: &str,
    default: bool,
) -> Result<bool, String> {
    let Some(raw) = non_empty_env_with(get, name) else {
        return Ok(default);
    };
    match raw.to_ascii_lowercase().as_str() {
        "1" | "true" => Ok(true),
        "0" | "false" => Ok(false),
        _ => Err(format!(
            "invalid {name} value '{raw}': expected true, false, 1, or 0"
        )),
    }
}

/// Resolves the bearer API token from `LABTETHER_API_TOKEN`, falling back to
/// `LABTETHER_OWNER_TOKEN` and then `LABTETHER_API_TOKEN_FILE`.
pub fn resolve_api_token_with(get: &impl Fn(&str) -> Option<String>) -> Result<String, String> {
    if let Some(tok) = non_empty_env_with(get, "LABTETHER_API_TOKEN") {
        return Ok(tok);
    }
    if let Some(tok) = non_empty_env_with(get, "LABTETHER_OWNER_TOKEN") {
        return Ok(tok);
    }
    if let Some(path) = non_empty_env_with(get, "LABTETHER_API_TOKEN_FILE") {
        let content = fs::read_to_string(&path)
            .map_err(|err| format!("failed to read LABTETHER_API_TOKEN_FILE '{path}': {err}"))?;
        return Ok(content.trim().to_owned());
    }
    Ok(String::new())
}

/// Resolves the bind address honoring `LABTETHER_LISTEN_ADDR`,
/// `LABTETHER_HTTPS_PORT`, `LABTETHER_HTTP_PORT`, and `LABTETHER_TLS_MODE`.
pub fn resolve_listen_addr_with(
    get: &impl Fn(&str) -> Option<String>,
    tls_enabled: bool,
) -> Result<SocketAddr, String> {
    let raw = if let Some(explicit) = non_empty_env_with(get, "LABTETHER_LISTEN_ADDR") {
        explicit
    } else if tls_enabled {
        let port = non_empty_env_with(get, "LABTETHER_HTTPS_PORT").unwrap_or_else(|| "8443".into());
        format!("0.0.0.0:{port}")
    } else if let Some(port) = non_empty_env_with(get, "LABTETHER_HTTP_PORT") {
        format!("0.0.0.0:{port}")
    } else {
        "127.0.0.1:8080".to_owned()
    };
    raw.parse::<SocketAddr>()
        .map_err(|err| format!("invalid listen address '{raw}': {err}"))
}

/// Resolves TLS certs/key from explicit paths or auto-provisions them when
/// `LABTETHER_TLS_MODE=auto`.
pub fn resolve_tls_material_with(
    get: &impl Fn(&str) -> Option<String>,
) -> Result<Option<TlsMaterial>, String> {
    let explicit_cert = non_empty_env_with(get, "LABTETHER_TLS_CERT");
    let explicit_key = non_empty_env_with(get, "LABTETHER_TLS_KEY");
    let strict_pq = parse_bool_env_with(get, "LABTETHER_TLS_STRICT_PQ", true)?;

    match (explicit_cert, explicit_key) {
        (Some(cert_path), Some(key_path)) => {
            let (certs, key) = load_pair(Path::new(&cert_path), Path::new(&key_path))?;
            return Ok(Some(TlsMaterial {
                certs,
                key,
                strict_pq,
                auto_ca_path: None,
            }));
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(
                "LABTETHER_TLS_CERT and LABTETHER_TLS_KEY must both be set when enabling TLS"
                    .to_owned(),
            );
        }
        (None, None) => {}
    }

    let mode = non_empty_env_with(get, "LABTETHER_TLS_MODE")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if mode.is_empty() || mode == "disabled" || mode == "off" {
        return Ok(None);
    }
    if mode != "auto" {
        return Err(format!(
            "invalid LABTETHER_TLS_MODE '{mode}': expected auto or disabled"
        ));
    }

    let certs_dir = auto_certs_dir(get);
    let external_url = non_empty_env_with(get, "LABTETHER_EXTERNAL_URL");
    let ca_share_dir = non_empty_env_with(get, "LABTETHER_CA_SHARE_DIR").map(PathBuf::from);
    let (certs, key) =
        ensure_auto_certs(&certs_dir, external_url.as_deref(), ca_share_dir.as_deref())?;
    Ok(Some(TlsMaterial {
        certs,
        key,
        strict_pq,
        auto_ca_path: Some(certs_dir.join("ca.crt")),
    }))
}

fn auto_certs_dir(get: &impl Fn(&str) -> Option<String>) -> PathBuf {
    let data_dir = non_empty_env_with(get, "LABTETHER_DATA_DIR").unwrap_or_else(|| "/data".into());
    PathBuf::from(data_dir).join("certs")
}

/// Points `healthcheck` at the CA the Hub made for itself, so the container's
/// health check trusts an automatic certificate without extra settings.
pub fn healthcheck_args_with_auto_ca(
    get: &impl Fn(&str) -> Option<String>,
    mut args: Vec<String>,
) -> Vec<String> {
    let is_set = |name: &str| non_empty_env_with(get, name).is_some();
    let auto_mode = non_empty_env_with(get, "LABTETHER_TLS_MODE")
        .is_some_and(|mode| mode.eq_ignore_ascii_case("auto"))
        && !is_set("LABTETHER_TLS_CERT");
    if args.first().map(String::as_str) != Some("healthcheck")
        || !auto_mode
        || is_set("LABTETHER_HEALTHCHECK_CA")
        || args
            .iter()
            .any(|arg| arg.starts_with("--ca-cert") || arg.starts_with("--url"))
    {
        return args;
    }
    let ca = auto_certs_dir(get).join("ca.crt");
    if ca.is_file() {
        args.push("--ca-cert".to_owned());
        args.push(ca.display().to_string());
    }
    args
}

fn load_pair(
    cert_path: &Path,
    key_path: &Path,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    let cert_pem = fs::read(cert_path)
        .map_err(|err| format!("failed to read cert '{}': {err}", cert_path.display()))?;
    let key_pem = fs::read(key_path)
        .map_err(|err| format!("failed to read key '{}': {err}", key_path.display()))?;
    let certs = load_pem_certs(&cert_pem)
        .map_err(|err| format!("invalid cert '{}': {err}", cert_path.display()))?;
    let key = load_pem_private_key(&key_pem)
        .map_err(|err| format!("invalid key '{}': {err}", key_path.display()))?;
    Ok((certs, key))
}

fn write_file_mode(path: &Path, contents: &[u8], mode: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create '{}': {err}", parent.display()))?;
    }
    fs::write(path, contents)
        .map_err(|err| format!("failed to write '{}': {err}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|err| format!("failed to chmod '{}': {err}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

fn collect_sans(external_url: Option<&str>) -> Vec<String> {
    let mut sans = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    if let Some(raw) = external_url
        && let Ok(parsed) = Url::parse(raw)
        && let Some(host) = parsed.host_str()
    {
        let normalized = host.trim_matches(['[', ']']).to_ascii_lowercase();
        if !normalized.is_empty() && !sans.iter().any(|s| s == &normalized) {
            sans.push(normalized);
        }
    }
    sans
}

fn san_entry(value: &str) -> Result<SanType, String> {
    if let Ok(ip) = value.parse::<IpAddr>() {
        Ok(SanType::IpAddress(ip))
    } else {
        let dns = value
            .to_owned()
            .try_into()
            .map_err(|err| format!("invalid DNS SAN '{value}': {err}"))?;
        Ok(SanType::DnsName(dns))
    }
}

fn ca_cert_params() -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, "LabTether Local Hub CA");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    params
}

fn generate_ca() -> Result<(String, String), String> {
    let params = ca_cert_params();
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|err| format!("failed to generate CA key: {err}"))?;
    let cert = params
        .self_signed(&key)
        .map_err(|err| format!("failed to self-sign CA cert: {err}"))?;
    Ok((cert.pem(), key.serialize_pem()))
}

fn generate_leaf(ca_key_pem: &str, sans: &[String]) -> Result<(String, String), String> {
    let ca_key = KeyPair::from_pem(ca_key_pem)
        .map_err(|err| format!("failed to parse persisted CA key: {err}"))?;
    let issuer = Issuer::new(ca_cert_params(), &ca_key);
    let mut params = CertificateParams::new(Vec::<String>::new())
        .map_err(|err| format!("failed to build leaf cert params: {err}"))?;
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, "LabTether Hub");
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.subject_alt_names = sans
        .iter()
        .map(|s| san_entry(s))
        .collect::<Result<_, _>>()?;
    let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|err| format!("failed to generate server key: {err}"))?;
    let leaf_cert = params
        .signed_by(&leaf_key, &issuer)
        .map_err(|err| format!("failed to sign server cert: {err}"))?;
    Ok((leaf_cert.pem(), leaf_key.serialize_pem()))
}

fn ensure_auto_certs(
    certs_dir: &Path,
    external_url: Option<&str>,
    ca_share_dir: Option<&Path>,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    fs::create_dir_all(certs_dir)
        .map_err(|err| format!("failed to create '{}': {err}", certs_dir.display()))?;
    let ca_cert_path = certs_dir.join("ca.crt");
    let ca_key_path = certs_dir.join("ca.key");
    let server_cert_path = certs_dir.join("server.crt");
    let server_key_path = certs_dir.join("server.key");
    let sans_marker_path = certs_dir.join("server.sans");

    let (ca_cert_pem, ca_key_pem) = if ca_cert_path.is_file() && ca_key_path.is_file() {
        (
            fs::read_to_string(&ca_cert_path)
                .map_err(|err| format!("failed to read '{}': {err}", ca_cert_path.display()))?,
            fs::read_to_string(&ca_key_path)
                .map_err(|err| format!("failed to read '{}': {err}", ca_key_path.display()))?,
        )
    } else {
        let (cert, key) = generate_ca()?;
        write_file_mode(&ca_cert_path, cert.as_bytes(), 0o644)?;
        write_file_mode(&ca_key_path, key.as_bytes(), 0o600)?;
        (cert, key)
    };

    let sans = collect_sans(external_url);
    let sans_marker = sans.join("\n");
    let existing_marker = fs::read_to_string(&sans_marker_path).unwrap_or_default();
    if !server_cert_path.is_file()
        || !server_key_path.is_file()
        || existing_marker.trim() != sans_marker
    {
        let (leaf_cert, leaf_key) = generate_leaf(&ca_key_pem, &sans)?;
        write_file_mode(&server_cert_path, leaf_cert.as_bytes(), 0o644)?;
        write_file_mode(&server_key_path, leaf_key.as_bytes(), 0o600)?;
        write_file_mode(&sans_marker_path, sans_marker.as_bytes(), 0o600)?;
    }

    if let Some(share_dir) = ca_share_dir {
        write_file_mode(&share_dir.join("ca.crt"), ca_cert_pem.as_bytes(), 0o600)?;
    }

    let (mut certs, key) = load_pair(&server_cert_path, &server_key_path)?;
    // Sent along so an app can show the CA's fingerprint and ask to trust it.
    certs.extend(
        load_pem_certs(ca_cert_pem.as_bytes())
            .map_err(|err| format!("invalid cert '{}': {err}", ca_cert_path.display()))?,
    );
    Ok((certs, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "lt-hub-bootstrap-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    /// Risk: losing owner token fallback, leaving private keys/shared CA world-readable,
    /// or reusing stale server SANs breaks Home Assistant add-on startup and TLS checks.
    #[test]
    fn token_fallback_and_auto_cert_san_regeneration() {
        let dir = temp_dir("auto-tls");
        let token_file = dir.join("api-token");
        fs::write(&token_file, "  file-secret \n").unwrap();
        let data_dir = dir.join("data");
        let ca_share = dir.join("ca");

        let from_file =
            HashMap::from([("LABTETHER_API_TOKEN_FILE", token_file.display().to_string())]);
        assert_eq!(
            resolve_api_token_with(&|k| from_file.get(k).cloned()).unwrap(),
            "file-secret"
        );
        let from_owner = HashMap::from([
            ("LABTETHER_OWNER_TOKEN", "owner-secret".to_owned()),
            ("LABTETHER_API_TOKEN_FILE", token_file.display().to_string()),
        ]);
        assert_eq!(
            resolve_api_token_with(&|k| from_owner.get(k).cloned()).unwrap(),
            "owner-secret"
        );

        let env_first = HashMap::from([
            ("LABTETHER_TLS_MODE", "auto".to_owned()),
            ("LABTETHER_DATA_DIR", data_dir.display().to_string()),
            ("LABTETHER_CA_SHARE_DIR", ca_share.display().to_string()),
            (
                "LABTETHER_EXTERNAL_URL",
                "https://hub-a.invalid:8443".to_owned(),
            ),
        ]);
        let mat1 = resolve_tls_material_with(&|k| env_first.get(k).cloned())
            .unwrap()
            .expect("auto TLS material");
        assert!(mat1.strict_pq);
        // Risk: without this path the Hub has no CA to hand out and its own
        // container health check fails, so the container never turns healthy.
        let ca_path = data_dir.join("certs/ca.crt");
        assert_eq!(mat1.auto_ca_path.as_ref(), Some(&ca_path));
        assert_eq!(
            healthcheck_args_with_auto_ca(
                &|k| env_first.get(k).cloned(),
                vec!["healthcheck".to_owned()]
            ),
            [
                "healthcheck".to_owned(),
                "--ca-cert".to_owned(),
                ca_path.display().to_string()
            ]
        );
        let ca1 = fs::read(data_dir.join("certs/ca.crt")).unwrap();
        let leaf1 = fs::read(data_dir.join("certs/server.crt")).unwrap();
        assert_eq!(fs::read(ca_share.join("ca.crt")).unwrap(), ca1);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for (path, want) in [
                (data_dir.join("certs/ca.key"), 0o600),
                (data_dir.join("certs/server.key"), 0o600),
                (ca_share.join("ca.crt"), 0o600),
            ] {
                let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, want, "{} mode {mode:o}", path.display());
            }
        }

        let env_second = HashMap::from([
            ("LABTETHER_TLS_MODE", "auto".to_owned()),
            ("LABTETHER_DATA_DIR", data_dir.display().to_string()),
            ("LABTETHER_CA_SHARE_DIR", ca_share.display().to_string()),
            (
                "LABTETHER_EXTERNAL_URL",
                "https://hub-b.invalid:8443".to_owned(),
            ),
        ]);
        let _ = resolve_tls_material_with(&|k| env_second.get(k).cloned())
            .unwrap()
            .expect("regenerated TLS material");
        assert_eq!(fs::read(data_dir.join("certs/ca.crt")).unwrap(), ca1);
        assert_ne!(fs::read(data_dir.join("certs/server.crt")).unwrap(), leaf1);
        assert!(
            fs::read_to_string(data_dir.join("certs/server.sans"))
                .unwrap()
                .contains("hub-b.invalid")
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
