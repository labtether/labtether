//! The Hub this app is set up for, and the check of its address.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsDraft {
    pub hub_url: String,
    pub has_token: bool,
    /// The person who signed in. `None` with an API token.
    pub username: Option<String>,
    /// That person signed in with single sign-on.
    pub single_sign_on: bool,
    /// The address comes from `LABTETHER_HUB_URL`, which wins over anything set in the app.
    pub from_environment: bool,
    pub validation_error: Option<String>,
}

impl SettingsDraft {
    pub fn set_hub_url(&mut self, raw: impl Into<String>) -> bool {
        let raw = raw.into();
        match validate_hub_url(&raw) {
            Ok(normalized) => {
                self.hub_url = normalized;
                self.validation_error = None;
                true
            }
            Err(err) => {
                self.hub_url = raw;
                self.validation_error = Some(err);
                false
            }
        }
    }

    pub fn is_valid(&self) -> bool {
        !self.hub_url.is_empty() && self.validation_error.is_none()
    }
}

/// Validates and normalizes a Hub HTTP/HTTPS base URL without network or URL crate I/O.
pub fn validate_hub_url(raw: &str) -> Result<String, String> {
    if raw.chars().any(char::is_control) {
        return Err("The Hub address cannot contain control characters.".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter the Hub address.".to_owned());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("The Hub address cannot contain spaces.".to_owned());
    }

    let Some((raw_scheme, rest)) = trimmed.split_once("://") else {
        return Err("The Hub address must start with https://.".to_owned());
    };
    let scheme = raw_scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("The Hub address must start with https://.".to_owned());
    }

    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err("The Hub address needs a host name.".to_owned());
    }
    if authority.contains('@') {
        return Err("The Hub address cannot include a user name or password.".to_owned());
    }
    validate_authority(authority)?;

    let normalized_rest = if rest.contains(['?', '#']) {
        rest
    } else {
        rest.trim_end_matches('/')
    };
    Ok(format!("{scheme}://{normalized_rest}"))
}

fn validate_authority(authority: &str) -> Result<(), String> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((host, remainder)) = after_open.split_once(']') else {
            return Err("The IPv6 address is missing its closing bracket.".to_owned());
        };
        if host.is_empty()
            || !host.contains(':')
            || !host
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return Err("This is not a valid IPv6 address.".to_owned());
        }
        if let Some(port) = remainder.strip_prefix(':') {
            validate_port(port)?;
        } else if !remainder.is_empty() {
            return Err("The Hub address has extra characters after the host.".to_owned());
        }
        return Ok(());
    }

    if authority.contains(['[', ']']) {
        return Err("This is not a valid host name.".to_owned());
    }

    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err("This is not a valid host name.".to_owned());
    }
    if let Some(port) = port {
        validate_port(port)?;
    }
    Ok(())
}

fn validate_port(port: &str) -> Result<(), String> {
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err("The port must be a number.".to_owned());
    }
    match port.parse::<u16>() {
        Ok(value) if value > 0 => Ok(()),
        _ => Err("The port must be between 1 and 65535.".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::{SettingsDraft, validate_hub_url};

    /// Risk: accepting malformed, hostless, or control-character Hub addresses lets settings save
    /// broken or header-injectable endpoints instead of reporting a validation error up front.
    #[test]
    fn validate_hub_url_accepts_valid_and_rejects_malformed_inputs() {
        assert_eq!(
            validate_hub_url("  HTTP://192.0.2.10:8080/  ").as_deref(),
            Ok("http://192.0.2.10:8080")
        );
        assert_eq!(
            validate_hub_url("https://hub.example.com").as_deref(),
            Ok("https://hub.example.com")
        );
        assert_eq!(
            validate_hub_url("http://[::1]:8080").as_deref(),
            Ok("http://[::1]:8080")
        );

        for invalid in [
            "",
            "   ",
            "ftp://192.0.2.10:8080",
            "file:///etc/passwd",
            "http://",
            "http:///",
            "https:///api",
            "http://192.0.2.10 :8080",
            "http://192.0.2.10:8080/path with space",
            "http://192.0.2.10:8080\n",
            "http://192.0.2.10:8080\t",
            "http://192.0.2.10:0",
            "http://192.0.2.10:70000",
            "http://user:pass@192.0.2.10:8080",
        ] {
            assert!(
                validate_hub_url(invalid).is_err(),
                "expected invalid Hub address to fail: {invalid:?}"
            );
        }
    }

    /// Risk: stale validation errors remain visible after the user supplies a valid Hub address.
    #[test]
    fn settings_draft_updates_and_clears_validation_error() {
        let mut draft = SettingsDraft::default();
        assert!(!draft.is_valid());

        assert!(!draft.set_hub_url("http:///"));
        assert!(draft.validation_error.is_some());
        assert!(!draft.is_valid());

        assert!(draft.set_hub_url("https://hub.example.com/"));
        assert_eq!(draft.hub_url, "https://hub.example.com");
        assert!(draft.validation_error.is_none());
        assert!(draft.is_valid());
    }
}
