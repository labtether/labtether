//! Pure-Rust RFC 8555 ACME v2 HTTP client (directory, nonce management, account registration,
//! HTTP-01 challenge flow, CSR finalization, and PEM chain download).

use std::fmt;
use std::time::Duration;

use data_encoding::BASE64URL_NOPAD;
use http::{Method, Request, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use labtether_pq_crypto::load_pem_certs;
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

use super::jws::AcmeAccountKey;
use super::resolver::AcmeChallenges;
use super::wire::{
    AuthzResponse, Directory, HttpAnswer, OrderResponse, acme_error, generate_csr, header_str,
    is_bad_nonce, is_unknown_account,
};
use crate::VERSION;
use crate::http_util::{PqHttpClient, build_pq_https_client};

const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_POLL_ATTEMPTS: usize = 30;
const MIN_POLL_WAIT: Duration = Duration::from_millis(100);
const MAX_POLL_WAIT: Duration = Duration::from_secs(15);

/// Issued certificate chain and freshly generated ECDSA P-256 private key (redacted in `Debug`).
pub struct IssuedCert {
    pub fullchain_pem: String,
    pub privkey_pem: String,
}

impl fmt::Debug for IssuedCert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedCert")
            .field("fullchain_bytes", &self.fullchain_pem.len())
            .field("privkey_pem", &"[REDACTED]")
            .finish()
    }
}

struct ChallengeGuard {
    challenges: AcmeChallenges,
    token: String,
}

impl Drop for ChallengeGuard {
    fn drop(&mut self) {
        self.challenges.remove(&self.token);
    }
}

/// Stateful RFC 8555 ACME v2 client for a single account and directory URL.
pub struct AcmeClient {
    http: PqHttpClient,
    directory_url: String,
    directory: Option<Directory>,
    nonce: Option<String>,
    account_key: AcmeAccountKey,
    kid: Option<String>,
}

impl fmt::Debug for AcmeClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeClient")
            .field("directory_url", &self.directory_url)
            .field("has_kid", &self.kid.is_some())
            .finish()
    }
}

impl AcmeClient {
    /// Creates an ACME client using `rustls` + `aws-lc-rs` (PQ-preferred, never `strict_pq`).
    pub fn new(
        directory_url: String,
        account_key: AcmeAccountKey,
        kid: Option<String>,
        allow_insecure_http: bool,
        ca_pem: Option<&str>,
    ) -> Result<Self, String> {
        let http = build_pq_https_client(false, allow_insecure_http, ca_pem)
            .map_err(|err| format!("failed to build ACME HTTP client: {err}"))?;
        Ok(Self {
            http,
            directory_url,
            directory: None,
            nonce: None,
            account_key,
            kid,
        })
    }

    /// Returns the registered ACME account `kid` URL if known.
    pub fn kid(&self) -> Option<&str> {
        self.kid.as_deref()
    }

    /// Registers or looks up the ACME account and returns its `kid` URL.
    pub async fn ensure_account(&mut self, email: Option<&str>) -> Result<String, String> {
        if let Some(kid) = &self.kid {
            return Ok(kid.clone());
        }
        let dir = self.directory().await?;
        let payload = match email.map(str::trim).filter(|e| !e.is_empty()) {
            Some(email) => json!({
                "termsOfServiceAgreed": true,
                "contact": [format!("mailto:{email}")],
            }),
            None => json!({ "termsOfServiceAgreed": true }),
        };
        let payload_bytes = serde_json::to_vec(&payload)
            .map_err(|err| format!("failed to encode newAccount payload: {err}"))?;
        let resp = self
            .signed_post(&dir.new_account, Some(&payload_bytes), false, None)
            .await?;
        if !resp.status.is_success() {
            return Err(acme_error("ACME newAccount failed", &resp));
        }
        let kid = resp
            .location
            .filter(|loc| !loc.trim().is_empty())
            .ok_or_else(|| "ACME newAccount response missing Location header".to_owned())?;
        self.kid = Some(kid.clone());
        Ok(kid)
    }

    /// Runs a full RFC 8555 HTTP-01 certificate order and returns the PEM chain + private key.
    pub async fn obtain_certificate(
        &mut self,
        domains: &[String],
        email: Option<&str>,
        challenges: &AcmeChallenges,
    ) -> Result<IssuedCert, String> {
        self.ensure_account(email).await?;
        let dir = self.directory().await?;

        let identifiers: Vec<Value> = domains
            .iter()
            .map(|domain| json!({ "type": "dns", "value": domain }))
            .collect();
        let order_payload = serde_json::to_vec(&json!({ "identifiers": identifiers }))
            .map_err(|err| format!("failed to encode newOrder payload: {err}"))?;
        let mut created = self
            .signed_post(&dir.new_order, Some(&order_payload), true, None)
            .await?;
        if is_unknown_account(&created) {
            self.kid = None;
            self.ensure_account(email).await?;
            created = self
                .signed_post(&dir.new_order, Some(&order_payload), true, None)
                .await?;
        }
        if !created.status.is_success() {
            return Err(acme_error("ACME newOrder failed", &created));
        }
        let order_url = created
            .location
            .clone()
            .ok_or_else(|| "ACME newOrder response missing Location header".to_owned())?;
        let mut order: OrderResponse = serde_json::from_slice(&created.body)
            .map_err(|err| format!("invalid ACME newOrder JSON: {err}"))?;

        for authz_url in &order.authorizations {
            self.complete_http01_authz(authz_url, challenges).await?;
        }

        let (leaf_key, csr_der) = generate_csr(domains)?;
        let finalize_payload = serde_json::to_vec(&json!({
            "csr": BASE64URL_NOPAD.encode(&csr_der),
        }))
        .map_err(|err| format!("failed to encode finalize payload: {err}"))?;
        let finalized = self
            .signed_post(&order.finalize, Some(&finalize_payload), true, None)
            .await?;
        if !finalized.status.is_success() {
            return Err(acme_error("ACME order finalize failed", &finalized));
        }
        order = serde_json::from_slice(&finalized.body)
            .map_err(|err| format!("invalid ACME finalize JSON: {err}"))?;

        let cert_url = self.wait_for_certificate(&order_url, order).await?;
        let cert_resp = self
            .signed_post(
                &cert_url,
                None,
                true,
                Some("application/pem-certificate-chain"),
            )
            .await?;
        if !cert_resp.status.is_success() {
            return Err(acme_error("ACME certificate download failed", &cert_resp));
        }
        let fullchain_pem = String::from_utf8(cert_resp.body)
            .map_err(|_| "ACME certificate response is not valid UTF-8 PEM".to_owned())?;
        load_pem_certs(fullchain_pem.as_bytes())
            .map_err(|err| format!("ACME returned invalid PEM chain: {err}"))?;

        Ok(IssuedCert {
            fullchain_pem,
            privkey_pem: leaf_key.serialize_pem(),
        })
    }

    async fn complete_http01_authz(
        &mut self,
        authz_url: &str,
        challenges: &AcmeChallenges,
    ) -> Result<(), String> {
        let initial = self.signed_post(authz_url, None, true, None).await?;
        if !initial.status.is_success() {
            return Err(acme_error("ACME authorization fetch failed", &initial));
        }
        let authz: AuthzResponse = serde_json::from_slice(&initial.body)
            .map_err(|err| format!("invalid ACME authorization JSON: {err}"))?;
        if authz.status == "valid" {
            return Ok(());
        }
        let http01 = authz
            .challenges
            .into_iter()
            .find(|c| c.kind == "http-01" && !c.token.is_empty())
            .ok_or_else(|| "ACME authorization offers no http-01 challenge".to_owned())?;
        if http01.status == "valid" {
            return Ok(());
        }

        let key_auth = self.account_key.key_authorization(&http01.token);
        challenges.insert(http01.token.clone(), key_auth);
        let _guard = ChallengeGuard {
            challenges: challenges.clone(),
            token: http01.token,
        };

        let triggered = self
            .signed_post(&http01.url, Some(b"{}"), true, None)
            .await?;
        if !triggered.status.is_success() {
            return Err(acme_error("ACME http-01 trigger failed", &triggered));
        }

        let mut wait = triggered.retry_after.unwrap_or(Duration::from_secs(1));
        for _ in 0..MAX_POLL_ATTEMPTS {
            sleep(wait.clamp(MIN_POLL_WAIT, MAX_POLL_WAIT)).await;
            let polled = self.signed_post(authz_url, None, true, None).await?;
            if !polled.status.is_success() {
                return Err(acme_error("ACME authorization poll failed", &polled));
            }
            let state: AuthzResponse = serde_json::from_slice(&polled.body)
                .map_err(|err| format!("invalid ACME authorization poll JSON: {err}"))?;
            match state.status.as_str() {
                "valid" => return Ok(()),
                "pending" | "processing" => {
                    wait = polled.retry_after.unwrap_or(Duration::from_secs(2));
                }
                other => {
                    return Err(format!(
                        "ACME http-01 authorization ended with status '{other}'"
                    ));
                }
            }
        }
        Err("ACME http-01 authorization timed out".to_owned())
    }

    async fn wait_for_certificate(
        &mut self,
        order_url: &str,
        mut order: OrderResponse,
    ) -> Result<String, String> {
        for _ in 0..MAX_POLL_ATTEMPTS {
            if order.status == "valid"
                && let Some(cert_url) = order.certificate
            {
                return Ok(cert_url);
            }
            if order.status == "invalid" {
                return Err("ACME order ended in status 'invalid'".to_owned());
            }
            sleep(Duration::from_secs(1).clamp(MIN_POLL_WAIT, MAX_POLL_WAIT)).await;
            let polled = self.signed_post(order_url, None, true, None).await?;
            if !polled.status.is_success() {
                return Err(acme_error("ACME order poll failed", &polled));
            }
            order = serde_json::from_slice(&polled.body)
                .map_err(|err| format!("invalid ACME order poll JSON: {err}"))?;
        }
        Err("ACME order finalization timed out".to_owned())
    }

    async fn directory(&mut self) -> Result<Directory, String> {
        if let Some(dir) = &self.directory {
            return Ok(dir.clone());
        }
        let url = self.directory_url.clone();
        let resp = self
            .raw_request(Method::GET, &url, None, None, None)
            .await?;
        if !resp.status.is_success() {
            return Err(acme_error("ACME directory fetch failed", &resp));
        }
        let dir: Directory = serde_json::from_slice(&resp.body)
            .map_err(|err| format!("invalid ACME directory JSON: {err}"))?;
        self.directory = Some(dir.clone());
        Ok(dir)
    }

    async fn take_nonce(&mut self) -> Result<String, String> {
        if let Some(nonce) = self.nonce.take() {
            return Ok(nonce);
        }
        let dir = self.directory().await?;
        let resp = self
            .raw_request(Method::HEAD, &dir.new_nonce, None, None, None)
            .await?;
        if !resp.status.is_success() {
            return Err(acme_error("ACME newNonce failed", &resp));
        }
        self.nonce
            .take()
            .ok_or_else(|| "ACME newNonce response missing Replay-Nonce header".to_owned())
    }

    async fn signed_post(
        &mut self,
        url: &str,
        payload: Option<&[u8]>,
        use_kid: bool,
        accept: Option<&str>,
    ) -> Result<HttpAnswer, String> {
        for attempt in 0..2 {
            let nonce = self.take_nonce().await?;
            let kid = if use_kid {
                Some(
                    self.kid
                        .as_deref()
                        .ok_or_else(|| "ACME account kid not initialized".to_owned())?,
                )
            } else {
                None
            };
            let jws = self.account_key.sign_jws(url, &nonce, kid, payload)?;
            let resp = self
                .raw_request(
                    Method::POST,
                    url,
                    Some("application/jose+json"),
                    accept,
                    Some(jws),
                )
                .await?;
            if attempt == 0 && is_bad_nonce(&resp) {
                continue;
            }
            return Ok(resp);
        }
        Err("ACME request failed after badNonce retry".to_owned())
    }

    async fn raw_request(
        &mut self,
        method: Method,
        url: &str,
        content_type: Option<&str>,
        accept: Option<&str>,
        body: Option<Vec<u8>>,
    ) -> Result<HttpAnswer, String> {
        let mut builder = Request::builder()
            .method(method)
            .uri(url)
            .header(header::USER_AGENT, format!("labtether-hub/{VERSION}"));
        if let Some(ct) = content_type {
            builder = builder.header(header::CONTENT_TYPE, ct);
        }
        if let Some(acc) = accept {
            builder = builder.header(header::ACCEPT, acc);
        }
        let request = builder
            .body(Full::new(Bytes::from(body.unwrap_or_default())))
            .map_err(|err| format!("failed to build ACME request for '{url}': {err}"))?;

        let response = timeout(HTTP_TIMEOUT, self.http.request(request))
            .await
            .map_err(|_| format!("ACME request timed out for '{url}'"))?
            .map_err(|err| format!("ACME HTTP transport error for '{url}': {err}"))?;

        let status = response.status();
        let headers = response.headers();
        if let Some(nonce) = header_str(headers.get("replay-nonce")) {
            self.nonce = Some(nonce);
        }
        let location = header_str(headers.get(header::LOCATION));
        let retry_after = header_str(headers.get(header::RETRY_AFTER))
            .and_then(|raw| raw.parse::<u64>().ok())
            .map(Duration::from_secs);

        let collected = timeout(HTTP_TIMEOUT, read_bounded_body(response.into_body()))
            .await
            .map_err(|_| format!("ACME response body timed out for '{url}'"))??;

        Ok(HttpAnswer {
            status,
            location,
            retry_after,
            body: collected,
        })
    }
}

async fn read_bounded_body(mut body: hyper::body::Incoming) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|err| format!("failed reading ACME response: {err}"))?;
        if let Ok(chunk) = frame.into_data() {
            if out.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err("ACME response exceeded 256 KiB limit".to_owned());
            }
            out.extend_from_slice(&chunk);
        }
    }
    Ok(out)
}
