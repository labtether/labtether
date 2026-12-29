//! Pure-Rust Tailscale `.ts.net` PQ TLS 1.3 certificate fetch, PEM cache, and renewal loop.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use labtether_hub_db::unix_now;
use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use x509_parser::prelude::{FromDer, X509Certificate};

use super::localapi::LocalApiClient;
use super::manager::TailscaleManager;
use crate::acme::HotCertResolver;

const RENEW_BEFORE_SECS: i64 = 30 * 24 * 3600;
const RENEW_CHECK_INTERVAL: Duration = Duration::from_secs(12 * 3600);
const RETRY_INTERVAL: Duration = Duration::from_secs(300);

/// Handle returned by [`start_tailscale_tls`] owning the hot-reloading PQ TLS 1.3 cert resolver.
#[derive(Clone)]
pub struct TailscaleHandle {
    resolver: Arc<HotCertResolver>,
}

impl TailscaleHandle {
    pub fn resolver(&self) -> Arc<HotCertResolver> {
        Arc::clone(&self.resolver)
    }
}

/// Starts pure-Rust Tailscale `.ts.net` PQ TLS 1.3 certificate provisioning and background renewal.
pub async fn start_tailscale_tls(
    manager: TailscaleManager,
    fallback_certs: Vec<CertificateDer<'static>>,
    fallback_key: PrivateKeyDer<'static>,
    strict_pq: bool,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<(TailscaleHandle, JoinHandle<()>, Option<String>), String> {
    let cfg = manager.config();
    let client = LocalApiClient::new(&cfg.socket).map_err(|err| err.to_string())?;
    let local = client.status().await.map_err(|err| err.to_string())?;
    let dns_name = local.dns_name().ok_or_else(|| {
        "LABTETHER_TLS_MODE=tailscale requires a running Tailscale node with MagicDNS enabled."
            .to_owned()
    })?;

    let resolver = Arc::new(
        HotCertResolver::new(
            vec![dns_name.clone()],
            fallback_certs,
            fallback_key,
            strict_pq,
        )
        .map_err(|err| format!("failed to initialize Tailscale TLS resolver: {err}"))?,
    );

    if let Some(dir) = &cfg.cache_dir
        && let Ok((certs, key, exp)) = load_cached_cert(dir)
        && exp - unix_now() > RENEW_BEFORE_SECS
        && resolver.swap_acme_cert(certs, key, strict_pq).is_ok()
    {
        manager.record_cert_state(true, Some(exp), None);
    } else {
        match refresh_cert(
            &client,
            &dns_name,
            cfg.cache_dir.as_deref(),
            &resolver,
            strict_pq,
        )
        .await
        {
            Ok(exp) => manager.record_cert_state(true, Some(exp), None),
            Err(err) => {
                eprintln!("labtether-hub: initial Tailscale cert fetch failed (will retry): {err}");
                manager.record_cert_state(true, None, Some(err));
            }
        }
    }

    let bg_resolver = Arc::clone(&resolver);
    let bg_manager = manager.clone();
    let bg_dns = dns_name.clone();
    let cache_dir = cfg.cache_dir;
    let task = tokio::spawn(async move {
        let mut shutdown = shutdown_rx;
        loop {
            let needs_soon = bg_manager
                .cert_expires_unix()
                .is_none_or(|exp| exp - unix_now() <= RENEW_BEFORE_SECS);
            let wait = if needs_soon {
                RETRY_INTERVAL
            } else {
                RENEW_CHECK_INTERVAL
            };
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                () = tokio::time::sleep(wait) => {
                    match refresh_cert(&client, &bg_dns, cache_dir.as_deref(), &bg_resolver, strict_pq).await {
                        Ok(exp) => bg_manager.record_cert_state(true, Some(exp), None),
                        Err(err) => {
                            eprintln!("labtether-hub: Tailscale cert renewal failed: {err}");
                            bg_manager.record_cert_state(true, None, Some(err));
                        }
                    }
                }
            }
        }
    });

    Ok((TailscaleHandle { resolver }, task, Some(dns_name)))
}

async fn refresh_cert(
    client: &LocalApiClient,
    dns_name: &str,
    cache_dir: Option<&Path>,
    resolver: &HotCertResolver,
    strict_pq: bool,
) -> Result<i64, String> {
    let (cert_pem, key_pem) = client
        .fetch_cert_pair(dns_name)
        .await
        .map_err(|err| err.to_string())?;
    let certs =
        load_pem_certs(&cert_pem).map_err(|err| format!("invalid Tailscale cert: {err}"))?;
    let key =
        load_pem_private_key(&key_pem).map_err(|err| format!("invalid Tailscale key: {err}"))?;
    let exp = leaf_expiry_unix(&certs)?;
    resolver
        .swap_acme_cert(certs, key, strict_pq)
        .map_err(|err| format!("failed to install Tailscale cert: {err}"))?;
    if let Some(dir) = cache_dir {
        save_cached_cert(dir, &cert_pem, &key_pem)?;
    }
    Ok(exp)
}

fn leaf_expiry_unix(certs: &[CertificateDer<'static>]) -> Result<i64, String> {
    let leaf = certs
        .first()
        .ok_or_else(|| "Tailscale returned an empty certificate chain".to_owned())?;
    let (_, parsed) = X509Certificate::from_der(leaf.as_ref())
        .map_err(|err| format!("failed to parse Tailscale leaf certificate: {err}"))?;
    Ok(parsed.validity().not_after.timestamp())
}

fn load_cached_cert(
    dir: &Path,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>, i64), String> {
    let cert_pem = fs::read(dir.join("fullchain.pem")).map_err(|err| err.to_string())?;
    let key_pem = fs::read(dir.join("privkey.pem")).map_err(|err| err.to_string())?;
    let certs = load_pem_certs(&cert_pem).map_err(|err| err.to_string())?;
    let key = load_pem_private_key(&key_pem).map_err(|err| err.to_string())?;
    let exp = leaf_expiry_unix(&certs)?;
    Ok((certs, key, exp))
}

fn save_cached_cert(dir: &Path, cert_pem: &[u8], key_pem: &[u8]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|err| format!("create tailscale cert dir: {err}"))?;
    let cert_path = dir.join("fullchain.pem");
    let key_path = dir.join("privkey.pem");
    fs::write(&cert_path, cert_pem).map_err(|err| format!("write tailscale cert: {err}"))?;
    fs::write(&key_path, key_pem).map_err(|err| format!("write tailscale key: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}
