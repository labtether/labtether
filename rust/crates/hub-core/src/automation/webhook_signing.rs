//! HMAC-SHA256 webhook signing, constant-time verification, and bounded retry backoff.

use std::fmt;

use aws_lc_rs::hmac;
use data_encoding::{HEXLOWER, HEXLOWER_PERMISSIVE};
use serde::{Deserialize, Serialize};

use super::AutomationError;

const DEFAULT_BACKOFF_BASE_SECS: u64 = 5;
const DEFAULT_BACKOFF_MAX_SECS: u64 = 3_600;
const DEFAULT_MAX_ATTEMPTS: u32 = 5;

/// HMAC-SHA256 webhook payload signer and constant-time verifier using `aws-lc-rs`.
#[derive(Clone)]
pub struct WebhookSigner {
    key: hmac::Key,
}

impl fmt::Debug for WebhookSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookSigner")
            .field("algorithm", &"HMAC_SHA256")
            .finish_non_exhaustive()
    }
}

impl WebhookSigner {
    pub fn new(secret: impl AsRef<[u8]>) -> Result<Self, AutomationError> {
        let bytes = secret.as_ref();
        if bytes.is_empty() {
            return Err(AutomationError::InvalidWebhook(
                "signing secret is required".to_owned(),
            ));
        }
        Ok(Self {
            key: hmac::Key::new(hmac::HMAC_SHA256, bytes),
        })
    }

    pub fn sign_hex(&self, payload: &[u8]) -> String {
        let tag = hmac::sign(&self.key, payload);
        HEXLOWER.encode(tag.as_ref())
    }

    /// Verifies a hex HMAC-SHA256 signature (with optional `sha256=` prefix) in constant time.
    pub fn verify_hex(&self, payload: &[u8], signature: &str) -> Result<(), AutomationError> {
        let raw_hex = signature
            .trim()
            .strip_prefix("sha256=")
            .unwrap_or_else(|| signature.trim());
        let decoded = HEXLOWER_PERMISSIVE
            .decode(raw_hex.as_bytes())
            .map_err(|_| AutomationError::InvalidSignature)?;
        hmac::verify(&self.key, payload, &decoded).map_err(|_| AutomationError::InvalidSignature)
    }

    /// Produces a replay-resistant signature header formatted as `t=<unix>,v1=<hex>`.
    pub fn sign_timestamped(&self, timestamp_unix: i64, payload: &[u8]) -> String {
        let signed = timestamped_bytes(timestamp_unix, payload);
        let hex = self.sign_hex(&signed);
        format!("t={timestamp_unix},v1={hex}")
    }

    /// Verifies a `t=<unix>,v1=<hex>` signature header against `max_skew_secs`.
    pub fn verify_timestamped(
        &self,
        header: &str,
        payload: &[u8],
        now_unix: i64,
        max_skew_secs: u64,
    ) -> Result<(), AutomationError> {
        let mut ts: Option<i64> = None;
        let mut sig: Option<&str> = None;
        for part in header.split(',') {
            let trimmed = part.trim();
            if let Some(raw_ts) = trimmed.strip_prefix("t=") {
                ts = raw_ts.parse::<i64>().ok();
            } else if let Some(raw_sig) = trimmed.strip_prefix("v1=") {
                sig = Some(raw_sig);
            }
        }
        let (Some(timestamp_unix), Some(signature_hex)) = (ts, sig) else {
            return Err(AutomationError::InvalidSignature);
        };
        if now_unix.abs_diff(timestamp_unix) > max_skew_secs {
            return Err(AutomationError::InvalidSignature);
        }
        let signed = timestamped_bytes(timestamp_unix, payload);
        self.verify_hex(&signed, signature_hex)
    }
}

fn timestamped_bytes(timestamp_unix: i64, payload: &[u8]) -> Vec<u8> {
    let prefix = timestamp_unix.to_string();
    let mut out = Vec::with_capacity(prefix.len() + 1 + payload.len());
    out.extend_from_slice(prefix.as_bytes());
    out.push(b'.');
    out.extend_from_slice(payload);
    out
}

/// Bounded exponential retry backoff shared by webhook deliveries and background jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryBackoff {
    pub base_secs: u64,
    pub max_secs: u64,
    pub max_attempts: u32,
}

impl Default for RetryBackoff {
    fn default() -> Self {
        Self {
            base_secs: DEFAULT_BACKOFF_BASE_SECS,
            max_secs: DEFAULT_BACKOFF_MAX_SECS,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
        }
    }
}

impl RetryBackoff {
    pub fn new(base_secs: u64, max_secs: u64, max_attempts: u32) -> Result<Self, AutomationError> {
        if base_secs == 0 || max_secs < base_secs || max_attempts == 0 {
            return Err(AutomationError::InvalidJob(
                "backoff requires base_secs > 0, max_secs >= base_secs, and max_attempts > 0"
                    .to_owned(),
            ));
        }
        Ok(Self {
            base_secs,
            max_secs,
            max_attempts,
        })
    }

    /// Returns delay before the next attempt after `completed_attempts` failures,
    /// or `None` once `max_attempts` is exhausted.
    pub fn delay_secs_for_attempt(&self, completed_attempts: u32) -> Option<u64> {
        if completed_attempts == 0 {
            return Some(0);
        }
        if completed_attempts >= self.max_attempts {
            return None;
        }
        let shift = completed_attempts.saturating_sub(1).min(63);
        let factor = 1_u64 << shift;
        Some(self.base_secs.saturating_mul(factor).min(self.max_secs))
    }

    pub fn next_attempt_unix(&self, now_unix: i64, completed_attempts: u32) -> Option<i64> {
        let delay = self.delay_secs_for_attempt(completed_attempts)?;
        let delta = i64::try_from(delay).unwrap_or(i64::MAX);
        Some(now_unix.saturating_add(delta))
    }
}

/// Lifecycle state for a webhook delivery attempt record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookDeliveryStatus {
    Pending,
    Delivered,
    Failed,
    Cancelled,
}

/// Tracked outbound webhook delivery with retry metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookDelivery {
    pub id: String,
    pub webhook_id: String,
    pub event_type: String,
    pub payload_json: String,
    pub signature: String,
    pub status: WebhookDeliveryStatus,
    pub attempt_count: u32,
    pub max_attempts: u32,
    pub http_status: Option<u16>,
    pub last_error: String,
    pub next_attempt_unix: i64,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub delivered_unix: Option<i64>,
}

impl WebhookDelivery {
    pub fn record_success(&mut self, http_status: u16, now_unix: i64) {
        self.attempt_count = self.attempt_count.saturating_add(1);
        self.http_status = Some(http_status);
        self.status = WebhookDeliveryStatus::Delivered;
        self.last_error.clear();
        self.delivered_unix = Some(now_unix);
        self.updated_unix = now_unix;
    }

    pub fn record_failure(
        &mut self,
        http_status: Option<u16>,
        error: &str,
        now_unix: i64,
        backoff: RetryBackoff,
    ) {
        self.attempt_count = self.attempt_count.saturating_add(1);
        self.http_status = http_status;
        self.last_error = error.trim().to_owned();
        self.updated_unix = now_unix;
        let bounded = RetryBackoff {
            max_attempts: self.max_attempts,
            ..backoff
        };
        match bounded.next_attempt_unix(now_unix, self.attempt_count) {
            Some(next) => {
                self.status = WebhookDeliveryStatus::Pending;
                self.next_attempt_unix = next;
            }
            None => {
                self.status = WebhookDeliveryStatus::Failed;
            }
        }
    }

    pub fn cancel(&mut self, now_unix: i64) {
        self.status = WebhookDeliveryStatus::Cancelled;
        self.updated_unix = now_unix;
    }
}

#[cfg(test)]
mod tests {
    use super::{RetryBackoff, WebhookSigner};
    use crate::automation::AutomationError;

    /// Risk: weak or broken HMAC verification could accept forged or replayed webhook payloads.
    #[test]
    fn signs_verifies_and_rejects_tampered_or_stale_hmac_payloads() {
        let signer = WebhookSigner::new("test-webhook-key").expect("signer");
        let payload = br#"{"event":"alert.opened","asset_id":"node-01"}"#;
        let hex = signer.sign_hex(payload);
        assert!(signer.verify_hex(payload, &hex).is_ok());
        assert!(signer.verify_hex(payload, &format!("sha256={hex}")).is_ok());

        let tampered = br#"{"event":"alert.opened","asset_id":"node-02"}"#;
        assert_eq!(
            signer.verify_hex(tampered, &hex).unwrap_err(),
            AutomationError::InvalidSignature
        );
        assert_eq!(
            signer.verify_hex(payload, "not-hex").unwrap_err(),
            AutomationError::InvalidSignature
        );

        let header = signer.sign_timestamped(1_700_000_000, payload);
        assert!(
            signer
                .verify_timestamped(&header, payload, 1_700_000_030, 60)
                .is_ok()
        );
        assert_eq!(
            signer
                .verify_timestamped(&header, payload, 1_700_000_120, 60)
                .unwrap_err(),
            AutomationError::InvalidSignature
        );
    }

    /// Risk: unbounded retries could hammer failing webhook endpoints indefinitely.
    #[test]
    fn retry_backoff_bounds_delay_and_stops_at_max_attempts() {
        let backoff = RetryBackoff::new(5, 30, 5).expect("backoff");
        assert_eq!(backoff.delay_secs_for_attempt(0), Some(0));
        assert_eq!(backoff.delay_secs_for_attempt(1), Some(5));
        assert_eq!(backoff.delay_secs_for_attempt(2), Some(10));
        assert_eq!(backoff.delay_secs_for_attempt(3), Some(20));
        assert_eq!(backoff.delay_secs_for_attempt(4), Some(30));
        assert_eq!(backoff.delay_secs_for_attempt(5), None);
    }
}
