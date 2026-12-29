//! Lifecycle orchestration for ACME HTTP-01 serving, cold-boot issuance, and automatic renewal.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use labtether_hub_db::unix_now;
use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::sleep;

use super::AcmeConfig;
use super::client::AcmeClient;
use super::resolver::{AcmeChallenges, HotCertResolver, spawn_http01_server};
use super::storage::{
    SavedAccountMeta, load_account_meta, load_cached_cert, load_or_create_account_key,
    save_account_meta, save_certificate_pair,
};

const RENEWAL_CHECK_INTERVAL: Duration = Duration::from_secs(12 * 3600);
const INITIAL_RETRY_BACKOFF: Duration = Duration::from_secs(30);
const MAX_RETRY_BACKOFF: Duration = Duration::from_secs(6 * 3600);

/// Live handles for an active ACME certificate manager.
#[derive(Clone)]
pub struct AcmeHandle {
    resolver: Arc<HotCertResolver>,
    challenges: AcmeChallenges,
}

impl fmt::Debug for AcmeHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeHandle")
            .field("resolver", &self.resolver)
            .field("challenges", &self.challenges)
            .finish()
    }
}

impl AcmeHandle {
    /// Dynamic `rustls` certificate resolver to pass to [`crate::serve_pq_tls_with_resolver`].
    pub fn resolver(&self) -> Arc<HotCertResolver> {
        Arc::clone(&self.resolver)
    }

    /// Active HTTP-01 challenge map served on the ACME HTTP listener.
    pub fn challenges(&self) -> &AcmeChallenges {
        &self.challenges
    }
}

/// Validates ACME settings, loads any valid cached certificate, binds the HTTP-01 challenge
/// listener, and spawns the background issuance + renewal loop.
pub async fn start_acme(
    cfg: AcmeConfig,
    fallback_certs: Vec<CertificateDer<'static>>,
    fallback_key: PrivateKeyDer<'static>,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<(AcmeHandle, Vec<JoinHandle<()>>), String> {
    cfg.validate()?;
    let resolver = Arc::new(HotCertResolver::new(
        cfg.domains.clone(),
        fallback_certs,
        fallback_key,
        cfg.strict_pq,
    )?);

    if let Some(cached) = load_cached_cert(&cfg.cache_dir, &cfg.domains, unix_now()) {
        resolver.swap_acme_cert(cached.certs, cached.key, cfg.strict_pq)?;
        eprintln!(
            "labtether-hub: loaded cached ACME certificate for {} (needs_renewal={})",
            cfg.domains.join(", "),
            cached.needs_renewal
        );
    }

    let http_listener = TcpListener::bind(cfg.http_bind).await.map_err(|err| {
        format!(
            "failed to bind ACME HTTP-01 listener on {}: {err}",
            cfg.http_bind
        )
    })?;
    let bound_http = http_listener.local_addr().unwrap_or(cfg.http_bind);
    eprintln!(
        "labtether-hub: ACME HTTP-01 challenge listener on http://{bound_http} (domains: {})",
        cfg.domains.join(", ")
    );

    let challenges = AcmeChallenges::default();
    let http_task = spawn_http01_server(http_listener, challenges.clone(), shutdown_rx.clone());
    let renew_task =
        spawn_renewal_loop(cfg, challenges.clone(), Arc::clone(&resolver), shutdown_rx);

    let handle = AcmeHandle {
        resolver,
        challenges,
    };
    Ok((handle, vec![http_task, renew_task]))
}

/// Performs one ACME issuance/renewal pass, saves the resulting PEM files atomically, and
/// hot-reloads `resolver` without restarting TLS.
pub async fn issue_once(
    cfg: &AcmeConfig,
    challenges: &AcmeChallenges,
    resolver: &HotCertResolver,
) -> Result<(), String> {
    cfg.validate()?;
    let account_key = load_or_create_account_key(&cfg.cache_dir)?;
    let saved_kid = load_account_meta(&cfg.cache_dir, &cfg.directory_url).map(|m| m.kid);
    let mut client = AcmeClient::new(
        cfg.directory_url.clone(),
        account_key,
        saved_kid,
        cfg.allow_insecure_http,
        cfg.ca_pem.as_deref(),
    )?;

    let issued = client
        .obtain_certificate(&cfg.domains, cfg.email.as_deref(), challenges)
        .await?;
    if let Some(kid) = client.kid() {
        let meta = SavedAccountMeta {
            directory_url: cfg.directory_url.clone(),
            kid: kid.to_owned(),
        };
        save_account_meta(&cfg.cache_dir, &meta)?;
    }

    let certs = load_pem_certs(issued.fullchain_pem.as_bytes())
        .map_err(|err| format!("failed to parse issued ACME chain: {err}"))?;
    let key = load_pem_private_key(issued.privkey_pem.as_bytes())
        .map_err(|err| format!("failed to parse issued ACME key: {err}"))?;
    save_certificate_pair(&cfg.cache_dir, &issued.fullchain_pem, &issued.privkey_pem)?;
    resolver.swap_acme_cert(certs, key, cfg.strict_pq)?;
    Ok(())
}

fn spawn_renewal_loop(
    cfg: AcmeConfig,
    challenges: AcmeChallenges,
    resolver: Arc<HotCertResolver>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff = INITIAL_RETRY_BACKOFF;
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let cached = load_cached_cert(&cfg.cache_dir, &cfg.domains, unix_now());
            let wait = if cached.as_ref().is_some_and(|c| !c.needs_renewal) {
                backoff = INITIAL_RETRY_BACKOFF;
                RENEWAL_CHECK_INTERVAL
            } else {
                match issue_once(&cfg, &challenges, &resolver).await {
                    Ok(()) => {
                        eprintln!(
                            "labtether-hub: ACME certificate active for {}",
                            cfg.domains.join(", ")
                        );
                        backoff = INITIAL_RETRY_BACKOFF;
                        RENEWAL_CHECK_INTERVAL
                    }
                    Err(err) => {
                        eprintln!(
                            "labtether-hub: ACME certificate issuance failed (retrying in {}s): {err}",
                            backoff.as_secs()
                        );
                        let delay = backoff;
                        backoff = backoff.saturating_mul(2).min(MAX_RETRY_BACKOFF);
                        delay
                    }
                }
            };

            tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut shutdown_rx) => break,
                _ = sleep(wait) => {}
            }
        }
    })
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}
