//! Self-contained post-quantum HTTPS `/healthz` probe for `labtether-hub-rs`.
//!
//! Lets hardened container, Kubernetes, and systemd probes verify a Hub
//! endpoint over TLS 1.3 with hybrid `X25519MLKEM768` key exchange without
//! depending on an external `curl` binary or shell wrapper scripts.

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use labtether_client_core::HubClient;
use labtether_pq_crypto::{
    load_pem_certs, native_root_cert_store, root_cert_store_from_pem, spki_sha256,
};
use rustls::RootCertStore;
use tokio::time::timeout;

const DEFAULT_PORT: &str = "8080";
const DEFAULT_TIMEOUT_SECS: u64 = 5;
const MIN_TIMEOUT_SECS: u64 = 1;
const MAX_TIMEOUT_SECS: u64 = 60;

/// Configuration for the `labtether-hub-rs healthcheck` subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthcheckConfig {
    pub url: String,
    pub ca_cert_path: Option<PathBuf>,
    /// The certificate that the Hub of this machine was told to use. Only this one is accepted,
    /// whatever names it has: one from a public authority cannot name `127.0.0.1`.
    pub own_cert_path: Option<PathBuf>,
    pub strict_pq: bool,
    pub timeout: Duration,
}

/// Outcome returned when a Hub `/healthz` probe succeeds with status `ok`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthcheckReport {
    pub status: String,
    pub version: String,
    pub latency_ms: u64,
    /// `true` when the completed probe used HTTPS with strict `X25519MLKEM768` enforcement.
    pub strict_pq: bool,
}

/// Parses `healthcheck` subcommand arguments (excluding `argv[0]`), falling back
/// to runtime environment variables (`LABTETHER_LISTEN_ADDR`, `LABTETHER_TLS_CERT`,
/// `LABTETHER_TLS_KEY`, `LABTETHER_HEALTHCHECK_CA`, `LABTETHER_TLS_STRICT_PQ`)
/// when CLI flags are omitted.
pub fn parse_healthcheck_args(args: &[String]) -> Result<Option<HealthcheckConfig>, String> {
    parse_healthcheck_args_with_env(args, |name| std::env::var(name).ok())
}

/// Parses `healthcheck` arguments using a caller-supplied environment lookup.
pub fn parse_healthcheck_args_with_env<F>(
    args: &[String],
    env_get: F,
) -> Result<Option<HealthcheckConfig>, String>
where
    F: Fn(&str) -> Option<String>,
{
    let Some((first, rest)) = args.split_first() else {
        return Ok(None);
    };
    if first != "healthcheck" {
        return Ok(None);
    }

    let mut url: Option<String> = None;
    let mut ca_cert_path: Option<PathBuf> = None;
    let mut strict_pq: Option<bool> = None;
    let mut timeout_secs: Option<u64> = None;
    let mut idx = 0;

    while idx < rest.len() {
        let arg = &rest[idx];
        if arg == "--url" {
            let value = take_flag_value("--url", rest, &mut idx)?;
            set_unique_url(&mut url, value)?;
        } else if let Some(value) = arg.strip_prefix("--url=") {
            set_unique_url(&mut url, require_non_empty("--url", value)?)?;
        } else if arg == "--ca-cert" {
            let value = take_flag_value("--ca-cert", rest, &mut idx)?;
            set_unique_ca_cert(&mut ca_cert_path, value)?;
        } else if let Some(value) = arg.strip_prefix("--ca-cert=") {
            set_unique_ca_cert(&mut ca_cert_path, require_non_empty("--ca-cert", value)?)?;
        } else if arg == "--timeout-secs" {
            let value = take_flag_value("--timeout-secs", rest, &mut idx)?;
            set_unique_timeout(&mut timeout_secs, value)?;
        } else if let Some(value) = arg.strip_prefix("--timeout-secs=") {
            set_unique_timeout(
                &mut timeout_secs,
                require_non_empty("--timeout-secs", value)?,
            )?;
        } else if arg == "--strict-pq" {
            set_unique_strict_pq(&mut strict_pq, true, "--strict-pq")?;
        } else if arg == "--no-strict-pq" {
            set_unique_strict_pq(&mut strict_pq, false, "--no-strict-pq")?;
        } else {
            return Err(format!("unknown argument '{arg}' for healthcheck"));
        }
        idx += 1;
    }

    let non_empty = |name: &str| {
        env_get(name)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let own_cert =
        non_empty("LABTETHER_TLS_CERT").filter(|_| non_empty("LABTETHER_TLS_KEY").is_some());
    let tls_from_env = own_cert.is_some()
        || non_empty("LABTETHER_TLS_MODE").is_some_and(|mode| {
            mode.eq_ignore_ascii_case("auto")
                || mode.eq_ignore_ascii_case("acme")
                || mode.eq_ignore_ascii_case("letsencrypt")
                || mode.eq_ignore_ascii_case("tailscale")
        });

    let own_cert_path = own_cert
        .filter(|_| url.is_none() && ca_cert_path.is_none())
        .map(PathBuf::from);
    if ca_cert_path.is_none() && own_cert_path.is_none() {
        if let Some(ca_env) = non_empty("LABTETHER_HEALTHCHECK_CA") {
            ca_cert_path = Some(PathBuf::from(ca_env));
        } else if tls_from_env && let Some(share_dir) = non_empty("LABTETHER_CA_SHARE_DIR") {
            let candidate = PathBuf::from(share_dir).join("ca.crt");
            if candidate.is_file() {
                ca_cert_path = Some(candidate);
            }
        }
    }

    let strict_pq = match strict_pq {
        Some(flag) => flag,
        None => parse_strict_pq_env(non_empty("LABTETHER_TLS_STRICT_PQ").as_deref())?,
    };

    let url = match url {
        Some(value) => value,
        None => {
            let port = listen_port_from_env(non_empty("LABTETHER_LISTEN_ADDR").as_deref());
            let scheme = if tls_from_env || ca_cert_path.is_some() {
                "https"
            } else {
                "http"
            };
            format!("{scheme}://127.0.0.1:{port}")
        }
    };

    Ok(Some(HealthcheckConfig {
        url,
        ca_cert_path,
        own_cert_path,
        strict_pq,
        timeout: Duration::from_secs(timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS)),
    }))
}

fn listen_port_from_env(listen_addr: Option<&str>) -> String {
    let Some(raw) = listen_addr else {
        return DEFAULT_PORT.to_owned();
    };
    let Some((_, port)) = raw.rsplit_once(':') else {
        return DEFAULT_PORT.to_owned();
    };
    if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
        port.to_owned()
    } else {
        DEFAULT_PORT.to_owned()
    }
}

fn parse_strict_pq_env(raw: Option<&str>) -> Result<bool, String> {
    let Some(raw) = raw else {
        return Ok(true);
    };
    match raw.to_ascii_lowercase().as_str() {
        "1" | "true" => Ok(true),
        "0" | "false" => Ok(false),
        _ => Err(format!(
            "invalid LABTETHER_TLS_STRICT_PQ value '{raw}': expected true, false, 1, or 0"
        )),
    }
}

/// Probes `/healthz` using [`HubClient`] and enforces strict post-quantum TLS when configured.
///
/// Missing or invalid `--ca-cert` PEM files always fail closed. For `https://` URLs without
/// an explicit CA file, system root certificates must load successfully.
pub async fn run_healthcheck(cfg: &HealthcheckConfig) -> Result<HealthcheckReport, String> {
    validate_healthcheck_url(&cfg.url)?;
    if cfg.timeout.is_zero() {
        return Err("healthcheck timeout must be greater than zero".to_owned());
    }

    let is_https = cfg.url.starts_with("https://");
    let client = hub_client(cfg, None)?;

    let started = Instant::now();
    let health = timeout(cfg.timeout, client.health())
        .await
        .map_err(|_| {
            format!(
                "healthcheck timed out after {}ms for {}",
                cfg.timeout.as_millis(),
                cfg.url
            )
        })?
        .map_err(|err| {
            let hint = match &cfg.own_cert_path {
                Some(_) => ". If LABTETHER_TLS_CERT is new, restart the Hub.",
                None => "",
            };
            format!("healthcheck request failed for {}: {err}{hint}", cfg.url)
        })?;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    if !health.status.eq_ignore_ascii_case("ok") {
        return Err(format!(
            "healthcheck returned status '{}' (expected 'ok') from {}",
            health.status, cfg.url
        ));
    }

    Ok(HealthcheckReport {
        status: health.status,
        version: health.version,
        latency_ms,
        strict_pq: cfg.strict_pq && is_https,
    })
}

/// A client for the Hub that the health check looks at.
pub(crate) fn hub_client(
    cfg: &HealthcheckConfig,
    token: Option<String>,
) -> Result<HubClient, String> {
    let client = if let Some(path) = &cfg.own_cert_path {
        HubClient::with_spki_pin(&cfg.url, token, own_key(path)?, cfg.strict_pq)
    } else {
        let roots = load_root_store(cfg, cfg.url.starts_with("https://"))?;
        HubClient::with_root_certs(&cfg.url, token, roots, cfg.strict_pq)
    };
    client.map_err(|err| format!("failed to build healthcheck client for {}: {err}", cfg.url))
}

/// The SHA-256 of the public key in the certificate of this Hub, the first one in its file.
fn own_key(path: &Path) -> Result<[u8; 32], String> {
    let shown = path.display();
    let pem = std::fs::read(path)
        .map_err(|err| format!("failed to read LABTETHER_TLS_CERT '{shown}': {err}"))?;
    load_pem_certs(&pem)
        .and_then(|certs| spki_sha256(&certs[0]))
        .map_err(|err| format!("invalid certificate in LABTETHER_TLS_CERT '{shown}': {err}"))
}

fn load_root_store(cfg: &HealthcheckConfig, is_https: bool) -> Result<RootCertStore, String> {
    if let Some(ca_path) = &cfg.ca_cert_path {
        let pem = std::fs::read(ca_path).map_err(|err| {
            format!(
                "failed to read healthcheck CA certificate '{}': {err}",
                ca_path.display()
            )
        })?;
        return root_cert_store_from_pem(&pem).map_err(|err| {
            format!(
                "invalid healthcheck CA certificate '{}': {err}",
                ca_path.display()
            )
        });
    }

    match native_root_cert_store() {
        Ok(roots) => Ok(roots),
        Err(_) if !is_https => Ok(RootCertStore::empty()),
        Err(err) => Err(format!("failed to load native root certificates: {err}")),
    }
}

fn take_flag_value<'a>(flag: &str, args: &'a [String], idx: &mut usize) -> Result<&'a str, String> {
    *idx += 1;
    let Some(value) = args.get(*idx) else {
        return Err(format!("missing value after {flag} for healthcheck"));
    };
    if value.trim().is_empty() || value.starts_with('-') {
        return Err(format!("missing value after {flag} for healthcheck"));
    }
    Ok(value.as_str())
}

fn require_non_empty<'a>(flag: &str, value: &'a str) -> Result<&'a str, String> {
    if value.trim().is_empty() {
        return Err(format!("missing value for {flag} in healthcheck"));
    }
    Ok(value)
}

fn set_unique_url(slot: &mut Option<String>, raw: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err("duplicate --url flag for healthcheck".to_owned());
    }
    validate_healthcheck_url(raw)?;
    *slot = Some(raw.to_owned());
    Ok(())
}

fn set_unique_ca_cert(slot: &mut Option<PathBuf>, raw: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err("duplicate --ca-cert flag for healthcheck".to_owned());
    }
    *slot = Some(PathBuf::from(raw));
    Ok(())
}

fn set_unique_timeout(slot: &mut Option<u64>, raw: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err("duplicate --timeout-secs flag for healthcheck".to_owned());
    }
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!(
            "invalid --timeout-secs value '{raw}': expected integer in {MIN_TIMEOUT_SECS}..={MAX_TIMEOUT_SECS}"
        ));
    }
    let secs = raw.parse::<u64>().map_err(|_| {
        format!(
            "invalid --timeout-secs value '{raw}': expected integer in {MIN_TIMEOUT_SECS}..={MAX_TIMEOUT_SECS}"
        )
    })?;
    if !(MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS).contains(&secs) {
        return Err(format!(
            "invalid --timeout-secs value '{raw}': expected integer in {MIN_TIMEOUT_SECS}..={MAX_TIMEOUT_SECS}"
        ));
    }
    *slot = Some(secs);
    Ok(())
}

fn set_unique_strict_pq(slot: &mut Option<bool>, value: bool, flag: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!(
            "duplicate or conflicting {flag} flag for healthcheck"
        ));
    }
    *slot = Some(value);
    Ok(())
}

fn validate_healthcheck_url(raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err("healthcheck URL must not be empty".to_owned());
    }
    if raw
        .chars()
        .any(|ch| ch.is_ascii_control() || ch.is_whitespace())
    {
        return Err(format!(
            "invalid healthcheck URL '{raw}': must not contain whitespace or control characters"
        ));
    }
    let rest = if let Some(rest) = raw.strip_prefix("http://") {
        rest
    } else if let Some(rest) = raw.strip_prefix("https://") {
        rest
    } else {
        return Err(format!(
            "invalid healthcheck URL scheme in '{raw}': expected http:// or https://"
        ));
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.starts_with(':') {
        return Err(format!("invalid healthcheck URL '{raw}': missing host"));
    }
    if authority.contains('@') {
        return Err(format!(
            "invalid healthcheck URL '{raw}': embedded credentials are not allowed"
        ));
    }
    if authority.contains('\\') {
        return Err(format!(
            "invalid healthcheck URL '{raw}': backslashes are not allowed in host"
        ));
    }
    if authority.starts_with('[') {
        let Some(close) = authority.find(']') else {
            return Err(format!(
                "invalid healthcheck URL '{raw}': unclosed IPv6 host literal"
            ));
        };
        let after_bracket = &authority[close + 1..];
        if close == 1 || (!after_bracket.is_empty() && !after_bracket.starts_with(':')) {
            return Err(format!(
                "invalid healthcheck URL '{raw}': malformed IPv6 host literal"
            ));
        }
    }
    Ok(())
}
