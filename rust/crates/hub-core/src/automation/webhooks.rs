//! SSRF-safe webhook endpoint definitions and URL/IP validation.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};
use url::{Host, Url};

use super::AutomationError;

const BLOCKED_METADATA_HOSTS: &[&str] = &["metadata.google.internal", "metadata.goog"];

/// Outbound URL validation rules for webhook targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WebhookPolicy {
    pub allow_private: bool,
    pub allow_insecure_http: bool,
}

impl WebhookPolicy {
    pub fn strict() -> Self {
        Self::default()
    }

    pub fn allow_private_https() -> Self {
        Self {
            allow_private: true,
            allow_insecure_http: false,
        }
    }

    pub fn allow_private_http() -> Self {
        Self {
            allow_private: true,
            allow_insecure_http: true,
        }
    }
}

/// Registered webhook subscription. Encrypted secret material is never serialized.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookEndpoint {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(skip)]
    pub secret_ciphertext: String,
    pub events: Vec<String>,
    pub allow_private: bool,
    pub enabled: bool,
    pub max_attempts: u32,
    pub created_by: String,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub last_triggered_unix: Option<i64>,
}

/// The address often holds a secret, so logs get only the ID.
impl fmt::Debug for WebhookEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookEndpoint")
            .field("id", &self.id)
            .field("url", &"[REDACTED]")
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl WebhookEndpoint {
    /// Creates a validated webhook endpoint requiring `https://` and blocking private targets
    /// unless `allow_private` is explicitly enabled.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        name: String,
        raw_url: String,
        events: Vec<String>,
        allow_private: bool,
        max_attempts: u32,
        created_by: String,
        now_unix: i64,
    ) -> Result<Self, AutomationError> {
        let policy = WebhookPolicy {
            allow_private,
            allow_insecure_http: false,
        };
        Self::with_policy(
            id,
            name,
            raw_url,
            events,
            policy,
            max_attempts,
            created_by,
            now_unix,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_policy(
        id: String,
        name: String,
        raw_url: String,
        events: Vec<String>,
        policy: WebhookPolicy,
        max_attempts: u32,
        created_by: String,
        now_unix: i64,
    ) -> Result<Self, AutomationError> {
        let id = id.trim().to_owned();
        let name = name.trim().to_owned();
        let created_by = created_by.trim().to_owned();
        if id.is_empty() || name.is_empty() || created_by.is_empty() {
            return Err(AutomationError::InvalidWebhook(
                "id, name, and created_by are required".to_owned(),
            ));
        }
        if max_attempts == 0 {
            return Err(AutomationError::InvalidWebhook(
                "max_attempts must be at least 1".to_owned(),
            ));
        }
        let normalized_url = validate_webhook_url(&raw_url, policy)?;
        let normalized_events: Vec<String> = events
            .into_iter()
            .map(|e| e.trim().to_owned())
            .filter(|e| !e.is_empty())
            .collect();
        if normalized_events.is_empty() {
            return Err(AutomationError::InvalidWebhook(
                "at least one event subscription is required".to_owned(),
            ));
        }
        Ok(Self {
            id,
            name,
            url: normalized_url,
            secret_ciphertext: String::new(),
            events: normalized_events,
            allow_private: policy.allow_private,
            enabled: true,
            max_attempts,
            created_by,
            created_unix: now_unix,
            updated_unix: now_unix,
            last_triggered_unix: None,
        })
    }
}

/// Validates a webhook URL against scheme, credential, metadata, and SSRF rules.
pub fn validate_webhook_url(
    raw_url: &str,
    policy: WebhookPolicy,
) -> Result<String, AutomationError> {
    let parsed = Url::parse(raw_url.trim())
        .map_err(|_| AutomationError::InvalidWebhook("url is invalid".to_owned()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AutomationError::InvalidWebhook(
            "url must not contain embedded credentials".to_owned(),
        ));
    }
    if parsed.fragment().is_some() {
        return Err(AutomationError::InvalidWebhook(
            "url must not contain a fragment".to_owned(),
        ));
    }
    match parsed.scheme() {
        "https" => {}
        "http" if policy.allow_insecure_http => {}
        "http" => {
            return Err(AutomationError::InvalidWebhook(
                "webhook url must use https".to_owned(),
            ));
        }
        _ => {
            return Err(AutomationError::InvalidWebhook(
                "unsupported url scheme".to_owned(),
            ));
        }
    }

    let Some(host) = parsed.host() else {
        return Err(AutomationError::InvalidWebhook(
            "url host is required".to_owned(),
        ));
    };
    match host {
        Host::Ipv4(ip) => validate_resolved_ip(IpAddr::V4(ip), policy.allow_private)?,
        Host::Ipv6(ip) => validate_resolved_ip(IpAddr::V6(ip), policy.allow_private)?,
        Host::Domain(domain) => validate_domain_host(domain, policy.allow_private)?,
    }
    Ok(parsed.to_string())
}

/// Validates a resolved IP address before connecting to prevent DNS-rebinding SSRF.
pub fn validate_resolved_ip(ip: IpAddr, allow_private: bool) -> Result<(), AutomationError> {
    match ip {
        IpAddr::V4(v4) => validate_ipv4(v4, allow_private),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return validate_ipv4(mapped, allow_private);
            }
            if is_metadata_ipv6(v6) {
                return Err(AutomationError::InvalidWebhook(
                    "cloud metadata endpoints are blocked".to_owned(),
                ));
            }
            if v6.is_unspecified() || v6.is_multicast() {
                return Err(AutomationError::InvalidWebhook(
                    "unspecified and multicast addresses are blocked".to_owned(),
                ));
            }
            if !allow_private
                && (v6.is_loopback() || v6.is_unicast_link_local() || v6.is_unique_local())
            {
                return Err(AutomationError::InvalidWebhook(
                    "private, loopback, and link-local addresses are blocked".to_owned(),
                ));
            }
            Ok(())
        }
    }
}

fn validate_ipv4(v4: Ipv4Addr, allow_private: bool) -> Result<(), AutomationError> {
    let octets = v4.octets();
    if is_metadata_ipv4(v4) {
        return Err(AutomationError::InvalidWebhook(
            "cloud metadata endpoints are blocked".to_owned(),
        ));
    }
    if octets[0] == 0 || v4.is_broadcast() || v4.is_multicast() {
        return Err(AutomationError::InvalidWebhook(
            "unspecified, broadcast, and multicast addresses are blocked".to_owned(),
        ));
    }
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    if !allow_private && (v4.is_loopback() || v4.is_link_local() || v4.is_private() || is_cgnat) {
        return Err(AutomationError::InvalidWebhook(
            "private, loopback, and link-local addresses are blocked".to_owned(),
        ));
    }
    Ok(())
}

fn validate_domain_host(domain: &str, allow_private: bool) -> Result<(), AutomationError> {
    let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty() {
        return Err(AutomationError::InvalidWebhook(
            "url host is required".to_owned(),
        ));
    }
    if let Ok(ip) = normalized.parse::<IpAddr>() {
        return validate_resolved_ip(ip, allow_private);
    }
    if BLOCKED_METADATA_HOSTS
        .iter()
        .any(|blocked| normalized == *blocked || normalized.ends_with(&format!(".{blocked}")))
    {
        return Err(AutomationError::InvalidWebhook(
            "cloud metadata endpoints are blocked".to_owned(),
        ));
    }
    if !allow_private
        && (normalized == "localhost"
            || normalized.ends_with(".localhost")
            || normalized.ends_with(".local")
            || normalized.ends_with(".internal"))
    {
        return Err(AutomationError::InvalidWebhook(
            "local hostnames are blocked".to_owned(),
        ));
    }
    Ok(())
}

fn is_metadata_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    (o[0] == 169 && o[1] == 254 && o[2] == 169 && o[3] == 254)
        || (o[0] == 169 && o[1] == 254 && o[2] == 170)
}

fn is_metadata_ipv6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    s[0] == 0xfd00 && s[1] == 0x0ec2
}

#[cfg(test)]
mod tests {
    use super::{WebhookEndpoint, WebhookPolicy, validate_webhook_url};

    /// Risk: SSRF bypasses via http, loopback, private ranges, IPv4-mapped IPv6, or cloud
    /// metadata could reach internal services or instance credentials.
    #[test]
    fn blocks_ssrf_targets_and_enforces_https_and_metadata_blocks() {
        let strict = WebhookPolicy::strict();
        assert!(validate_webhook_url("https://hooks.example.com/recv", strict).is_ok());
        assert!(validate_webhook_url("https://203.0.113.10/hook", strict).is_ok());

        for bad in [
            "http://hooks.example.com/recv",
            "https://user:pass@hooks.example.com/recv",
            "https://hooks.example.com/recv#frag",
            "https://127.0.0.1/hook",
            "https://localhost/hook",
            "https://[::1]/hook",
            "https://0.0.0.0/hook",
            "https://10.0.0.5/hook",
            "https://172.16.1.5/hook",
            "https://192.168.1.5/hook",
            "https://100.64.0.1/hook",
            "https://169.254.1.1/hook",
            "https://169.254.169.254/latest/meta-data",
            "https://[::ffff:169.254.169.254]/latest/meta-data",
            "https://[::ffff:127.0.0.1]/hook",
            "https://[fd00:ec2::254]/latest/meta-data",
            "https://metadata.google.internal/computeMetadata/v1/",
            "https://printer.local/hook",
        ] {
            assert!(
                validate_webhook_url(bad, strict).is_err(),
                "expected strict SSRF rejection for {bad}"
            );
        }

        let private_https = WebhookPolicy::allow_private_https();
        assert!(validate_webhook_url("https://10.0.0.5/hook", private_https).is_ok());
        assert!(validate_webhook_url("https://127.0.0.1:8443/hook", private_https).is_ok());
        // Cloud metadata remains blocked even when private targets are opted in.
        assert!(
            validate_webhook_url("https://169.254.169.254/latest/meta-data", private_https)
                .is_err()
        );
        assert!(validate_webhook_url("https://[fd00:ec2::254]/", private_https).is_err());

        let ep = WebhookEndpoint::new(
            "wh-1".to_owned(),
            "Ops".to_owned(),
            "https://hooks.example.com/recv".to_owned(),
            vec!["alert.opened".to_owned()],
            false,
            5,
            "user-1".to_owned(),
            1_700_000_000,
        )
        .expect("create endpoint");
        let encoded = serde_json::to_string(&ep).expect("serialize endpoint");
        assert!(!encoded.contains("secret_ciphertext"));
    }
}
