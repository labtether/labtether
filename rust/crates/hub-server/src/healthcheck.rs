//! Self-contained post-quantum HTTPS `/healthz` probe for `labtether-hub-rs`.
//!
//! Lets hardened container, Kubernetes, and systemd probes verify a Hub
//! endpoint over TLS 1.3 with hybrid `X25519MLKEM768` key exchange without
//! depending on an external `curl` binary or OpenSSL 3.0.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use labtether_client_core::HubClient;
use labtether_pq_crypto::{native_root_cert_store, root_cert_store_from_pem};
use rustls::RootCertStore;
use tokio::time::timeout;

const DEFAULT_HTTP_URL: &str = "http://127.0.0.1:8080";
const DEFAULT_HTTPS_URL: &str = "https://127.0.0.1:8080";
const DEFAULT_TIMEOUT_SECS: u64 = 5;
const MIN_TIMEOUT_SECS: u64 = 1;
const MAX_TIMEOUT_SECS: u64 = 60;

/// Configuration for the `labtether-hub-rs healthcheck` subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthcheckConfig {
    pub url: String,
    pub ca_cert_path: Option<PathBuf>,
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

/// Parses `healthcheck` subcommand arguments (excluding `argv[0]`).
///
/// Returns `Ok(None)` when `args` is empty or `args[0] != "healthcheck"`,
/// allowing `labtether-hub-rs` to fall through to other subcommands or server mode.
pub fn parse_healthcheck_args(args: &[String]) -> Result<Option<HealthcheckConfig>, String> {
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

    let url = match url {
        Some(value) => value,
        None if ca_cert_path.is_some() => DEFAULT_HTTPS_URL.to_owned(),
        None => DEFAULT_HTTP_URL.to_owned(),
    };

    Ok(Some(HealthcheckConfig {
        url,
        ca_cert_path,
        strict_pq: strict_pq.unwrap_or(true),
        timeout: Duration::from_secs(timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS)),
    }))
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
    let roots = load_root_store(cfg, is_https)?;
    let client = HubClient::with_root_certs(&cfg.url, None, roots, cfg.strict_pq)
        .map_err(|err| format!("failed to build healthcheck client for {}: {err}", cfg.url))?;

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
        .map_err(|err| format!("healthcheck request failed for {}: {err}", cfg.url))?;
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use labtether_hub_db::MemoryStore;
    use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
    use rustls_pki_types::{CertificateDer, PrivateKeyDer};

    use super::{HealthcheckConfig, parse_healthcheck_args, run_healthcheck};
    use crate::TestHub;

    static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }

        fn write_file(&self, name: &str, contents: &[u8]) -> PathBuf {
            let file_path = self.path.join(name);
            fs::write(&file_path, contents).expect("write temp test file");
            file_path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    struct TestPki {
        ca_pem: String,
        server_certs: Vec<CertificateDer<'static>>,
        server_key: PrivateKeyDer<'static>,
    }

    fn generate_test_pki() -> TestPki {
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA cert params");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_key = KeyPair::generate().expect("CA key pair");
        let ca = CertifiedIssuer::self_signed(ca_params, ca_key).expect("self-signed CA");

        let server_key = KeyPair::generate().expect("server key pair");
        let server_params =
            CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
                .expect("server cert params");
        let server_cert = server_params
            .signed_by(&server_key, &ca)
            .expect("signed server cert");

        let ca_pem = ca.pem();
        let server_certs =
            load_pem_certs(server_cert.pem().as_bytes()).expect("parse server cert PEM");
        let server_key = load_pem_private_key(server_key.serialize_pem().as_bytes())
            .expect("parse server private key PEM");

        TestPki {
            ca_pem,
            server_certs,
            server_key,
        }
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// Risk: treating empty arguments or other subcommands as `healthcheck` prevents
    /// `labtether-hub-rs` from starting in server mode or running database commands.
    #[test]
    fn returns_none_for_non_healthcheck_args() {
        assert_eq!(parse_healthcheck_args(&[]), Ok(None));
        assert_eq!(parse_healthcheck_args(&args(&["serve"])), Ok(None));
        assert_eq!(parse_healthcheck_args(&args(&["migrate"])), Ok(None));
        assert_eq!(
            parse_healthcheck_args(&args(&["--listen", "127.0.0.1:8080"])),
            Ok(None)
        );
    }

    /// Risk: broken default selection or flag parsing breaks container and systemd
    /// probes targeting plaintext HTTP or custom-CA HTTPS endpoints.
    #[test]
    fn parses_defaults_and_all_supported_flags() {
        assert_eq!(
            parse_healthcheck_args(&args(&["healthcheck"])),
            Ok(Some(HealthcheckConfig {
                url: "http://127.0.0.1:8080".to_owned(),
                ca_cert_path: None,
                strict_pq: true,
                timeout: Duration::from_secs(5),
            }))
        );

        assert_eq!(
            parse_healthcheck_args(&args(&["healthcheck", "--ca-cert", "/etc/demo/ca.pem"])),
            Ok(Some(HealthcheckConfig {
                url: "https://127.0.0.1:8080".to_owned(),
                ca_cert_path: Some(PathBuf::from("/etc/demo/ca.pem")),
                strict_pq: true,
                timeout: Duration::from_secs(5),
            }))
        );

        assert_eq!(
            parse_healthcheck_args(&args(&[
                "healthcheck",
                "--url",
                "https://[::1]:8443/healthz",
                "--ca-cert=/etc/demo/ca.pem",
                "--no-strict-pq",
                "--timeout-secs",
                "15",
            ])),
            Ok(Some(HealthcheckConfig {
                url: "https://[::1]:8443/healthz".to_owned(),
                ca_cert_path: Some(PathBuf::from("/etc/demo/ca.pem")),
                strict_pq: false,
                timeout: Duration::from_secs(15),
            }))
        );

        assert_eq!(
            parse_healthcheck_args(&args(&[
                "healthcheck",
                "--url=https://127.0.0.1:9443",
                "--strict-pq",
                "--timeout-secs=60",
            ])),
            Ok(Some(HealthcheckConfig {
                url: "https://127.0.0.1:9443".to_owned(),
                ca_cert_path: None,
                strict_pq: true,
                timeout: Duration::from_secs(60),
            }))
        );
    }

    /// Risk: accepting unknown flags, duplicate flags, non-HTTP schemes, embedded URL
    /// credentials, or unbounded timeouts lets probes silently misbehave or leak secrets.
    #[test]
    fn rejects_invalid_flags_urls_credentials_and_timeouts() {
        for bad in [
            args(&["healthcheck", "--unknown"]),
            args(&["healthcheck", "http://127.0.0.1:8080"]),
            args(&["healthcheck", "--url"]),
            args(&["healthcheck", "--url="]),
            args(&["healthcheck", "--url", "   "]),
            args(&["healthcheck", "--url", "--strict-pq"]),
            args(&["healthcheck", "--url", "http://a", "--url=http://b"]),
            args(&["healthcheck", "--ca-cert"]),
            args(&["healthcheck", "--ca-cert="]),
            args(&["healthcheck", "--ca-cert", "   "]),
            args(&["healthcheck", "--ca-cert", "--timeout-secs"]),
            args(&["healthcheck", "--ca-cert", "a.pem", "--ca-cert=b.pem"]),
            args(&["healthcheck", "--strict-pq", "--strict-pq"]),
            args(&["healthcheck", "--no-strict-pq", "--no-strict-pq"]),
            args(&["healthcheck", "--strict-pq", "--no-strict-pq"]),
            args(&["healthcheck", "--strict-pq=true"]),
            args(&["healthcheck", "--timeout-secs"]),
            args(&["healthcheck", "--timeout-secs="]),
            args(&["healthcheck", "--timeout-secs", "0"]),
            args(&["healthcheck", "--timeout-secs", "61"]),
            args(&["healthcheck", "--timeout-secs", "-5"]),
            args(&["healthcheck", "--timeout-secs", "+5"]),
            args(&["healthcheck", "--timeout-secs", "abc"]),
            args(&["healthcheck", "--timeout-secs", "5", "--timeout-secs=6"]),
            args(&["healthcheck", "--url", "ftp://127.0.0.1:8080"]),
            args(&["healthcheck", "--url", "file:///etc/passwd"]),
            args(&["healthcheck", "--url", "127.0.0.1:8080"]),
            args(&["healthcheck", "--url", "http:///healthz"]),
            args(&["healthcheck", "--url", "https://:8080"]),
            args(&["healthcheck", "--url", "http://user:pass@127.0.0.1:8080"]),
            args(&["healthcheck", "--url", "https://token@127.0.0.1:8080"]),
            args(&["healthcheck", "--url", "https://@127.0.0.1:8080"]),
            args(&["healthcheck", "--url", "https://[::1"]),
            args(&["healthcheck", "--url", "http://127.0.0.1:8080\\@demo"]),
        ] {
            assert!(
                parse_healthcheck_args(&bad).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    /// Risk: a regression in the HTTP healthcheck path falsely reports healthy local
    /// Hub instances as unhealthy during container startup probes.
    #[tokio::test]
    async fn probes_live_loopback_http_healthz() {
        let hub = TestHub::start("", "").await;
        let cfg = HealthcheckConfig {
            url: hub.base_url(),
            ca_cert_path: None,
            strict_pq: true,
            timeout: Duration::from_secs(5),
        };
        let report = run_healthcheck(&cfg).await.expect("HTTP healthcheck");
        assert_eq!(report.status, "ok");
        assert!(!report.version.is_empty());
        assert!(!report.strict_pq);
    }

    /// Risk: hardened deployments relying on `X25519MLKEM768` lose liveness checks or
    /// accept untrusted server certificates if CA pinning or strict PQ TLS fails open.
    #[tokio::test]
    async fn probes_live_strict_pq_https_and_rejects_untrusted_ca() {
        let temp = TempDirGuard::new("lt-healthcheck-pq");
        let server_pki = generate_test_pki();
        let trusted_ca = temp.write_file("trusted-ca.pem", server_pki.ca_pem.as_bytes());
        let untrusted_pki = generate_test_pki();
        let untrusted_ca = temp.write_file("untrusted-ca.pem", untrusted_pki.ca_pem.as_bytes());

        let hub = TestHub::start_pq_tls_with_certs(
            Arc::new(MemoryStore::new()),
            "",
            "",
            server_pki.server_certs,
            server_pki.server_key,
            true,
        )
        .await;

        let ok_cfg = HealthcheckConfig {
            url: hub.base_url(),
            ca_cert_path: Some(trusted_ca),
            strict_pq: true,
            timeout: Duration::from_secs(5),
        };
        let report = run_healthcheck(&ok_cfg)
            .await
            .expect("strict PQ HTTPS healthcheck");
        assert_eq!(report.status, "ok");
        assert!(!report.version.is_empty());
        assert!(report.strict_pq);

        let untrusted_cfg = HealthcheckConfig {
            url: hub.base_url(),
            ca_cert_path: Some(untrusted_ca),
            strict_pq: true,
            timeout: Duration::from_secs(5),
        };
        assert!(
            run_healthcheck(&untrusted_cfg).await.is_err(),
            "healthcheck must fail closed when server cert is not signed by --ca-cert"
        );

        let missing_ca_cfg = HealthcheckConfig {
            url: hub.base_url(),
            ca_cert_path: Some(temp.path.join("missing-ca.pem")),
            strict_pq: true,
            timeout: Duration::from_secs(5),
        };
        assert!(
            run_healthcheck(&missing_ca_cfg).await.is_err(),
            "healthcheck must fail closed when --ca-cert file is missing"
        );
    }
}
