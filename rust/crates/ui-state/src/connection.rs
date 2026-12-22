//! The connection to the Hub: its state, why it failed, and the form that sets it up.

use crate::validate_hub_url;

const DEFAULT_HUB_PORT: u16 = 8443;
const PEM_BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const PEM_END: &str = "-----END CERTIFICATE-----";

/// Why the Hub could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubFailure {
    NoAnswer,
    /// The CA certificate this app was given is not one.
    BadCertificate,
    UntrustedCertificate,
    NoPostQuantumTls,
    TokenRefused,
    /// Something answered, but not in a way this app understands.
    UnknownAnswer,
    /// The Hub answered that it would not do it.
    Refused,
}

impl HubFailure {
    /// One sentence about the Hub at `hub_url`.
    pub fn message(self, hub_url: &str) -> String {
        let host = hub_address(hub_url);
        match self {
            Self::NoAnswer => format!("No answer from {host}."),
            Self::BadCertificate => "The CA certificate cannot be read.".to_owned(),
            Self::UntrustedCertificate => format!("The certificate of {host} is not trusted."),
            Self::NoPostQuantumTls => format!("{host} does not offer post-quantum TLS."),
            Self::TokenRefused => format!("{host} did not accept the API token."),
            Self::UnknownAnswer => format!("{host} did not answer like a LabTether Hub."),
            Self::Refused => format!("{host} refused the request."),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ConnectionState {
    /// No Hub is set up.
    #[default]
    NotConnected,
    Connecting,
    Connected,
    Offline(HubFailure),
}

/// Host and port of a Hub address, such as "hub01.example.test:8443".
pub fn hub_address(hub_url: &str) -> &str {
    let rest = hub_url.split_once("://").map_or(hub_url, |(_, rest)| rest);
    let address = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if address.is_empty() {
        "the Hub"
    } else {
        address
    }
}

/// What to call a Hub where there is little room: its address without the usual port.
pub fn hub_name(hub_url: &str) -> &str {
    let address = hub_address(hub_url);
    match address.rsplit_once(':') {
        Some((host, port)) if port.parse() == Ok(DEFAULT_HUB_PORT) => host,
        _ => address,
    }
}

/// The field a problem in the connection form belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectField {
    Address,
    Token,
    /// The certificate and encryption step.
    Certificate,
}

/// A problem with what was typed, or with what the Hub answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectError {
    pub field: ConnectField,
    pub message: String,
}

impl ConnectError {
    pub fn new(field: ConnectField, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }

    pub fn from_failure(failure: HubFailure, hub_url: &str) -> Self {
        let field = match failure {
            HubFailure::TokenRefused => ConnectField::Token,
            HubFailure::BadCertificate
            | HubFailure::UntrustedCertificate
            | HubFailure::NoPostQuantumTls => ConnectField::Certificate,
            _ => ConnectField::Address,
        };
        Self::new(field, failure.message(hub_url))
    }
}

/// The parts of the connection form that are not text. The text lives in the text fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectForm {
    pub require_pq: bool,
    /// Whether the certificate step is open.
    pub show_certificate: bool,
    pub connecting: bool,
    pub error: Option<ConnectError>,
}

impl Default for ConnectForm {
    fn default() -> Self {
        Self {
            require_pq: true,
            show_certificate: false,
            connecting: false,
            error: None,
        }
    }
}

impl ConnectForm {
    pub fn fail(&mut self, error: ConnectError) {
        self.connecting = false;
        self.show_certificate |= error.field == ConnectField::Certificate;
        self.error = Some(error);
    }
}

/// Checks a typed address and completes it: "hub01" becomes "https://hub01:8443".
pub fn complete_hub_address(raw: &str, require_pq: bool) -> Result<String, String> {
    let typed = raw.trim();
    let url = if typed.is_empty() || typed.contains("://") {
        validate_hub_url(typed)?
    } else {
        let host = typed.split(['/', '?', '#']).next().unwrap_or(typed);
        let has_port = host
            .rsplit_once(':')
            .is_some_and(|(before, _)| !before.contains(':') || before.ends_with(']'));
        if has_port {
            validate_hub_url(&format!("https://{typed}"))?
        } else {
            validate_hub_url(&format!("https://{host}:{DEFAULT_HUB_PORT}"))?
        }
    };
    if require_pq && url.starts_with("http://") {
        return Err("This address is not encrypted. Use https://.".to_owned());
    }
    Ok(url)
}

/// Rebuilds certificates pasted into a single-line field, where the line breaks are lost.
/// Returns `None` when `text` holds no complete certificate.
pub fn certificates_from_text(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((_, after)) = rest.split_once(PEM_BEGIN) {
        let (body, tail) = after.split_once(PEM_END)?;
        let body: Vec<char> = body.chars().filter(|c| !c.is_whitespace()).collect();
        out.push_str(PEM_BEGIN);
        out.push('\n');
        for line in body.chunks(64) {
            out.extend(line);
            out.push('\n');
        }
        out.push_str(PEM_END);
        out.push('\n');
        rest = tail;
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a person types only the name of the Hub, or an unencrypted address, and the app
    /// calls the wrong port or sends the API token in the clear.
    #[test]
    fn typed_addresses_are_completed_and_unencrypted_ones_refused() {
        for (typed, expected) in [
            ("hub01", "https://hub01:8443"),
            (" 192.0.2.10:9443 ", "https://192.0.2.10:9443"),
            ("[2001:db8::1]", "https://[2001:db8::1]:8443"),
            ("[2001:db8::1]:9443", "https://[2001:db8::1]:9443"),
            ("https://hub.example.test", "https://hub.example.test"),
        ] {
            assert_eq!(complete_hub_address(typed, true).as_deref(), Ok(expected));
        }
        assert!(complete_hub_address("http://192.0.2.10:8080", true).is_err());
        assert!(complete_hub_address("http://192.0.2.10:8080", false).is_ok());
        assert!(complete_hub_address("", true).is_err());
    }

    /// Risk: a certificate pasted into the one-line field is refused, so a Hub with its own
    /// certificate authority can never be set up from the app.
    #[test]
    fn certificates_survive_a_single_line_paste() {
        let line = "A".repeat(64);
        let pem = format!("{PEM_BEGIN}\n{line}\n{line}\nQUJD\n{PEM_END}\n");
        let two = format!("{pem}{pem}");
        let pasted = two.replace('\n', " ");
        assert_eq!(certificates_from_text(&pasted), Some(two));
        assert_eq!(certificates_from_text("/etc/labtether/ca.pem"), None);
        assert_eq!(certificates_from_text(PEM_BEGIN), None);
    }
}
