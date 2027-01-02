use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use labtether_hub_db::MemoryStore;
use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};

use super::{HealthcheckConfig, parse_healthcheck_args_with_env, run_healthcheck};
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
    server_pem: String,
    server_certs: Vec<CertificateDer<'static>>,
    server_key: PrivateKeyDer<'static>,
}

fn generate_test_pki() -> TestPki {
    generate_test_pki_for(&["localhost", "127.0.0.1"])
}

fn generate_test_pki_for(names: &[&str]) -> TestPki {
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA cert params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().expect("CA key pair");
    let ca = CertifiedIssuer::self_signed(ca_params, ca_key).expect("self-signed CA");

    let server_key = KeyPair::generate().expect("server key pair");
    let server_params = CertificateParams::new(args(names)).expect("server cert params");
    let server_cert = server_params
        .signed_by(&server_key, &ca)
        .expect("signed server cert");

    let ca_pem = ca.pem();
    let server_certs = load_pem_certs(server_cert.pem().as_bytes()).expect("parse server cert PEM");
    let server_key = load_pem_private_key(server_key.serialize_pem().as_bytes())
        .expect("parse server private key PEM");

    TestPki {
        ca_pem,
        server_pem: server_cert.pem(),
        server_certs,
        server_key,
    }
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn parse_no_env(items: &[&str]) -> Result<Option<HealthcheckConfig>, String> {
    parse_healthcheck_args_with_env(&args(items), |_| None)
}

/// Risk: treating empty arguments or other subcommands as `healthcheck` prevents
/// `labtether-hub-rs` from starting in server mode or running database commands.
#[test]
fn returns_none_for_non_healthcheck_args() {
    assert_eq!(parse_no_env(&[]), Ok(None));
    assert_eq!(parse_no_env(&["serve"]), Ok(None));
    assert_eq!(parse_no_env(&["migrate"]), Ok(None));
    assert_eq!(parse_no_env(&["--listen", "127.0.0.1:8080"]), Ok(None));
}

/// Risk: broken default selection, env-var fallback, or flag parsing breaks container
/// probes running without shell wrapper scripts.
#[test]
fn parses_defaults_env_fallbacks_and_all_supported_flags() {
    assert_eq!(
        parse_no_env(&["healthcheck"]),
        Ok(Some(HealthcheckConfig {
            url: "http://127.0.0.1:8080".to_owned(),
            ca_cert_path: None,
            own_cert_path: None,
            strict_pq: true,
            timeout: Duration::from_secs(5),
        }))
    );

    let env_map = BTreeMap::from([
        ("LABTETHER_LISTEN_ADDR", "0.0.0.0:9443"),
        ("LABTETHER_TLS_CERT", "/etc/demo/hub.crt"),
        ("LABTETHER_TLS_KEY", "/etc/demo/hub.key"),
        ("LABTETHER_HEALTHCHECK_CA", "/etc/demo/ca.pem"),
        ("LABTETHER_TLS_STRICT_PQ", "false"),
    ]);
    assert_eq!(
        parse_healthcheck_args_with_env(&args(&["healthcheck", "--timeout-secs", "4"]), |k| {
            env_map.get(k).map(|v| (*v).to_owned())
        }),
        Ok(Some(HealthcheckConfig {
            url: "https://127.0.0.1:9443".to_owned(),
            ca_cert_path: None,
            own_cert_path: Some(PathBuf::from("/etc/demo/hub.crt")),
            strict_pq: false,
            timeout: Duration::from_secs(4),
        }))
    );

    assert_eq!(
        parse_no_env(&["healthcheck", "--ca-cert", "/etc/demo/ca.pem"]),
        Ok(Some(HealthcheckConfig {
            url: "https://127.0.0.1:8080".to_owned(),
            ca_cert_path: Some(PathBuf::from("/etc/demo/ca.pem")),
            own_cert_path: None,
            strict_pq: true,
            timeout: Duration::from_secs(5),
        }))
    );

    assert_eq!(
        parse_no_env(&[
            "healthcheck",
            "--url",
            "https://[::1]:8443/healthz",
            "--ca-cert=/etc/demo/ca.pem",
            "--no-strict-pq",
            "--timeout-secs",
            "15",
        ]),
        Ok(Some(HealthcheckConfig {
            url: "https://[::1]:8443/healthz".to_owned(),
            ca_cert_path: Some(PathBuf::from("/etc/demo/ca.pem")),
            own_cert_path: None,
            strict_pq: false,
            timeout: Duration::from_secs(15),
        }))
    );
}

/// Risk: accepting unknown flags, duplicate flags, non-HTTP schemes, embedded URL
/// credentials, or unbounded timeouts lets probes silently misbehave or leak secrets.
#[test]
fn rejects_invalid_flags_urls_credentials_and_timeouts() {
    for bad in [
        &["healthcheck", "--unknown"][..],
        &["healthcheck", "http://127.0.0.1:8080"],
        &["healthcheck", "--url"],
        &["healthcheck", "--url="],
        &["healthcheck", "--url", "   "],
        &["healthcheck", "--url", "--strict-pq"],
        &["healthcheck", "--url", "http://a", "--url=http://b"],
        &["healthcheck", "--ca-cert"],
        &["healthcheck", "--ca-cert="],
        &["healthcheck", "--ca-cert", "   "],
        &["healthcheck", "--ca-cert", "--timeout-secs"],
        &["healthcheck", "--ca-cert", "a.pem", "--ca-cert=b.pem"],
        &["healthcheck", "--strict-pq", "--strict-pq"],
        &["healthcheck", "--no-strict-pq", "--no-strict-pq"],
        &["healthcheck", "--strict-pq", "--no-strict-pq"],
        &["healthcheck", "--strict-pq=true"],
        &["healthcheck", "--timeout-secs"],
        &["healthcheck", "--timeout-secs="],
        &["healthcheck", "--timeout-secs", "0"],
        &["healthcheck", "--timeout-secs", "61"],
        &["healthcheck", "--timeout-secs", "-5"],
        &["healthcheck", "--timeout-secs", "+5"],
        &["healthcheck", "--timeout-secs", "abc"],
        &["healthcheck", "--timeout-secs", "5", "--timeout-secs=6"],
        &["healthcheck", "--url", "ftp://127.0.0.1:8080"],
        &["healthcheck", "--url", "file:///etc/passwd"],
        &["healthcheck", "--url", "127.0.0.1:8080"],
        &["healthcheck", "--url", "http:///healthz"],
        &["healthcheck", "--url", "https://:8080"],
        &["healthcheck", "--url", "http://user:pass@127.0.0.1:8080"],
        &["healthcheck", "--url", "https://token@127.0.0.1:8080"],
        &["healthcheck", "--url", "https://@127.0.0.1:8080"],
        &["healthcheck", "--url", "https://[::1"],
        &["healthcheck", "--url", "http://127.0.0.1:8080\\@demo"],
    ] {
        assert!(parse_no_env(bad).is_err(), "expected error for {bad:?}");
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
        own_cert_path: None,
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
        own_cert_path: None,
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
        own_cert_path: None,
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
        own_cert_path: None,
        strict_pq: true,
        timeout: Duration::from_secs(5),
    };
    assert!(
        run_healthcheck(&missing_ca_cfg).await.is_err(),
        "healthcheck must fail closed when --ca-cert file is missing"
    );
}

/// Risk: with a certificate from a public authority, which cannot name `127.0.0.1`, Docker calls
/// a Hub that works unhealthy and the installer stops. Or any other certificate is accepted.
#[tokio::test]
async fn accepts_the_certificate_that_the_hub_was_told_to_use_and_no_other() {
    let temp = TempDirGuard::new("lt-healthcheck-own");
    let own = generate_test_pki_for(&["hub01.example.test"]);
    let own_cert = temp.write_file("hub.crt", own.server_pem.as_bytes());
    let other = generate_test_pki();
    let other_cert = temp.write_file("other.crt", other.server_pem.as_bytes());

    let hub = TestHub::start_pq_tls_with_certs(
        Arc::new(MemoryStore::new()),
        "",
        "",
        own.server_certs,
        own.server_key,
        true,
    )
    .await;

    let mut cfg = HealthcheckConfig {
        url: hub.base_url(),
        ca_cert_path: None,
        own_cert_path: Some(own_cert),
        strict_pq: true,
        timeout: Duration::from_secs(5),
    };
    let report = run_healthcheck(&cfg).await.expect("own certificate");
    assert!(report.strict_pq);

    cfg.own_cert_path = Some(other_cert);
    let refused = run_healthcheck(&cfg).await.expect_err("another one");
    assert!(refused.contains("restart the Hub"), "{refused}");

    cfg.own_cert_path = Some(temp.path.join("missing.crt"));
    assert!(run_healthcheck(&cfg).await.is_err());
}
