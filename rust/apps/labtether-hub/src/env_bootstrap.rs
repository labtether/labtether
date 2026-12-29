//! Post-quantum TLS auto-provisioning and Home Assistant add-on env bootstrap
//! for `labtether-hub-rs`.
//!
//! Supports `LABTETHER_API_TOKEN` -> `LABTETHER_OWNER_TOKEN` ->
//! `LABTETHER_API_TOKEN_FILE` and `LABTETHER_TLS_MODE=auto|acme|disabled`. The automatic
//! local certificates are made in `auto_certs`; ACME (Let's Encrypt) runs in `hub-server`.

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use labtether_hub_server::TrustedProxies;
use labtether_hub_server::acme::{
    AcmeConfig, DEFAULT_ACME_HTTP_BIND, parse_acme_domains, resolve_directory_url,
};
use labtether_hub_server::tailscale::{
    DEFAULT_TAILSCALE_SOCKET, TailscaleConfig, TailscaleServeMode, validate_funnel_port,
};
use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};

use crate::auto_certs::ensure_auto_certs;

pub struct TlsMaterial {
    pub certs: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
    pub strict_pq: bool,
    /// The CA the Hub made for itself, in automatic mode only.
    pub auto_ca_path: Option<PathBuf>,
    /// Live Let's Encrypt / ACME v2 configuration when `LABTETHER_TLS_MODE=acme`.
    pub acme: Option<AcmeConfig>,
    /// True when `LABTETHER_TLS_MODE=tailscale` hot-reloads the node's `.ts.net` certificate.
    pub tailscale_tls: bool,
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

/// Parses `LABTETHER_TRUSTED_PROXIES` (comma-separated IPs/CIDRs). Empty means ignore forwarding headers.
pub fn resolve_trusted_proxies_with(
    get: &impl Fn(&str) -> Option<String>,
) -> Result<TrustedProxies, String> {
    let raw = non_empty_env_with(get, "LABTETHER_TRUSTED_PROXIES").unwrap_or_default();
    TrustedProxies::parse(&raw)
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
                acme: None,
                tailscale_tls: false,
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
    let certs_dir = auto_certs_dir(get);
    let external_url = non_empty_env_with(get, "LABTETHER_EXTERNAL_URL");
    let ca_share_dir = non_empty_env_with(get, "LABTETHER_CA_SHARE_DIR").map(PathBuf::from);
    if mode == "acme" || mode == "letsencrypt" {
        let domains = parse_acme_domains(
            non_empty_env_with(get, "LABTETHER_ACME_DOMAINS").as_deref(),
            external_url.as_deref(),
        )?;
        let http_raw = non_empty_env_with(get, "LABTETHER_ACME_HTTP_BIND")
            .unwrap_or_else(|| DEFAULT_ACME_HTTP_BIND.to_owned());
        let http_bind = http_raw
            .parse::<SocketAddr>()
            .map_err(|err| format!("invalid LABTETHER_ACME_HTTP_BIND '{http_raw}': {err}"))?;
        let directory_url = resolve_directory_url(
            non_empty_env_with(get, "LABTETHER_ACME_DIRECTORY_URL").as_deref(),
        );
        let acme = AcmeConfig {
            domains,
            email: non_empty_env_with(get, "LABTETHER_ACME_EMAIL"),
            directory_url,
            http_bind,
            cache_dir: certs_dir.join("acme"),
            strict_pq,
            allow_insecure_http: false,
            ca_pem: None,
        };
        acme.validate()?;
        // Local loopback fallback cert keeps `healthcheck` working before and after ACME issuance.
        let (certs, key) = ensure_auto_certs(&certs_dir, None, ca_share_dir.as_deref())?;
        return Ok(Some(TlsMaterial {
            certs,
            key,
            strict_pq,
            auto_ca_path: None,
            acme: Some(acme),
            tailscale_tls: false,
        }));
    }
    if mode == "tailscale" {
        let (certs, key) = ensure_auto_certs(&certs_dir, None, ca_share_dir.as_deref())?;
        return Ok(Some(TlsMaterial {
            certs,
            key,
            strict_pq,
            auto_ca_path: None,
            acme: None,
            tailscale_tls: true,
        }));
    }
    if mode != "auto" {
        return Err(format!(
            "invalid LABTETHER_TLS_MODE '{mode}': expected auto, acme, tailscale, or disabled"
        ));
    }

    let (certs, key) =
        ensure_auto_certs(&certs_dir, external_url.as_deref(), ca_share_dir.as_deref())?;
    Ok(Some(TlsMaterial {
        certs,
        key,
        strict_pq,
        auto_ca_path: Some(certs_dir.join("ca.crt")),
        acme: None,
        tailscale_tls: false,
    }))
}

/// Resolves optional Tailscale LocalAPI socket and Serve/Funnel startup configuration.
pub fn resolve_tailscale_config_with(
    get: &impl Fn(&str) -> Option<String>,
    target_port: u16,
    hub_tls_enabled: bool,
    tailscale_tls: bool,
) -> Result<TailscaleConfig, String> {
    let socket = non_empty_env_with(get, "LABTETHER_TAILSCALE_SOCKET")
        .unwrap_or_else(|| DEFAULT_TAILSCALE_SOCKET.to_owned());
    let initial_mode = match non_empty_env_with(get, "LABTETHER_TAILSCALE_SERVE") {
        Some(raw) => Some(TailscaleServeMode::parse(&raw).ok_or_else(|| {
            format!("invalid LABTETHER_TAILSCALE_SERVE '{raw}': expected off, serve, or funnel")
        })?),
        None => None,
    };
    let initial_port = match non_empty_env_with(get, "LABTETHER_TAILSCALE_PORT") {
        Some(raw) => {
            let port = raw
                .parse::<u16>()
                .map_err(|_| format!("invalid LABTETHER_TAILSCALE_PORT '{raw}'"))?;
            validate_funnel_port(port)?
        }
        None => 443,
    };
    let cache_dir = tailscale_tls.then(|| auto_certs_dir(get).join("tailscale"));
    Ok(TailscaleConfig {
        socket,
        target_port,
        hub_tls_enabled,
        tls_passthrough: tailscale_tls,
        cache_dir,
        initial_mode,
        initial_port,
    })
}

fn auto_certs_dir(get: &impl Fn(&str) -> Option<String>) -> PathBuf {
    let data_dir = non_empty_env_with(get, "LABTETHER_DATA_DIR").unwrap_or_else(|| "/data".into());
    PathBuf::from(data_dir).join("certs")
}

/// Points `healthcheck` at the CA the Hub made for itself, so the container's
/// health check trusts an automatic or ACME loopback certificate without extra settings.
pub fn healthcheck_args_with_auto_ca(
    get: &impl Fn(&str) -> Option<String>,
    mut args: Vec<String>,
) -> Vec<String> {
    let is_set = |name: &str| non_empty_env_with(get, name).is_some();
    let uses_local_loopback_ca =
        non_empty_env_with(get, "LABTETHER_TLS_MODE").is_some_and(|mode| {
            mode.eq_ignore_ascii_case("auto")
                || mode.eq_ignore_ascii_case("acme")
                || mode.eq_ignore_ascii_case("letsencrypt")
                || mode.eq_ignore_ascii_case("tailscale")
        }) && !is_set("LABTETHER_TLS_CERT");
    if args.first().map(String::as_str) != Some("healthcheck")
        || !uses_local_loopback_ca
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

pub fn load_pair(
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

    /// Risk: ACME mode fails to parse domains/staging/http-bind or breaks container healthcheck.
    #[test]
    fn acme_mode_bootstraps_config_and_loopback_healthcheck_ca() {
        let dir = temp_dir("acme-tls");
        let data_dir = dir.join("data");
        let env = HashMap::from([
            ("LABTETHER_TLS_MODE", "acme".to_owned()),
            ("LABTETHER_DATA_DIR", data_dir.display().to_string()),
            (
                "LABTETHER_EXTERNAL_URL",
                "https://hub.example.test:8443".to_owned(),
            ),
            ("LABTETHER_ACME_EMAIL", "admin@example.test".to_owned()),
            ("LABTETHER_ACME_DIRECTORY_URL", "staging".to_owned()),
            ("LABTETHER_ACME_HTTP_BIND", "127.0.0.1:8081".to_owned()),
        ]);
        let mat = resolve_tls_material_with(&|k| env.get(k).cloned())
            .expect("resolve acme")
            .expect("tls material");
        assert!(mat.strict_pq);
        assert!(mat.auto_ca_path.is_none());
        let acme = mat.acme.expect("acme config");
        assert_eq!(acme.domains, vec!["hub.example.test"]);
        assert_eq!(acme.email.as_deref(), Some("admin@example.test"));
        assert!(acme.directory_url.contains("staging"));
        assert_eq!(acme.http_bind.to_string(), "127.0.0.1:8081");
        assert_eq!(acme.cache_dir, data_dir.join("certs/acme"));
        let ca_path = data_dir.join("certs/ca.crt");
        assert_eq!(
            healthcheck_args_with_auto_ca(&|k| env.get(k).cloned(), vec!["healthcheck".to_owned()]),
            [
                "healthcheck".to_owned(),
                "--ca-cert".to_owned(),
                ca_path.display().to_string(),
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Risk: `LABTETHER_TLS_MODE=tailscale` or `LABTETHER_TAILSCALE_SERVE` fails to parse or breaks healthcheck.
    #[test]
    fn tailscale_mode_bootstraps_tls_config_and_funnel_port() {
        let dir = temp_dir("tailscale-tls");
        let data_dir = dir.join("data");
        let env = HashMap::from([
            ("LABTETHER_TLS_MODE", "tailscale".to_owned()),
            ("LABTETHER_DATA_DIR", data_dir.display().to_string()),
            ("LABTETHER_TAILSCALE_SERVE", "funnel".to_owned()),
            ("LABTETHER_TAILSCALE_PORT", "8443".to_owned()),
            ("LABTETHER_TAILSCALE_SOCKET", "/tmp/ts.sock".to_owned()),
        ]);
        let mat = resolve_tls_material_with(&|k| env.get(k).cloned())
            .expect("resolve tailscale tls")
            .expect("tls material");
        assert!(mat.strict_pq);
        assert!(mat.tailscale_tls);
        assert!(mat.acme.is_none());
        let ts_cfg = resolve_tailscale_config_with(&|k| env.get(k).cloned(), 8443, true, true)
            .expect("tailscale cfg");
        assert_eq!(ts_cfg.socket, "/tmp/ts.sock");
        assert_eq!(ts_cfg.initial_mode, Some(TailscaleServeMode::Funnel));
        assert_eq!(ts_cfg.initial_port, 8443);
        assert!(ts_cfg.tls_passthrough);
        assert_eq!(ts_cfg.cache_dir, Some(data_dir.join("certs/tailscale")));
        let ca_path = data_dir.join("certs/ca.crt");
        assert_eq!(
            healthcheck_args_with_auto_ca(&|k| env.get(k).cloned(), vec!["healthcheck".to_owned()]),
            [
                "healthcheck".to_owned(),
                "--ca-cert".to_owned(),
                ca_path.display().to_string(),
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
