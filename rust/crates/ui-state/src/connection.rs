//! The connection to the Hub: its state, why it failed, and the form that sets it up.

use crate::validate_hub_url;

const DEFAULT_HUB_PORT: u16 = 8443;
const PEM_BEGIN: &str = "-----BEGIN ";
const PEM_END: &str = "-----END ";
const PEM_DASHES: &str = "-----";

/// Why the Hub could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubFailure {
    NoAnswer,
    /// The CA certificate this app was given is not one.
    BadCertificate,
    UntrustedCertificate,
    NoPostQuantumTls,
    /// The API token or the sign-in is not valid, or not any more.
    TokenRefused,
    WrongPassword,
    /// Something answered, but not in a way this app understands.
    UnknownAnswer,
    /// Somebody else changed the group that this app tried to change.
    GroupChanged,
    /// The same for anything else that a form changes.
    RecordChanged,
    /// The Hub refused one field, by its own name for it, and said why.
    Refused {
        field: String,
        why: String,
    },
    /// The same for an incident.
    IncidentChanged,
    /// The Hub said why, in a sentence.
    Said(String),
}

impl HubFailure {
    /// One sentence about the Hub at `hub_url`.
    pub fn message(&self, hub_url: &str) -> String {
        let host = hub_address(hub_url);
        match self {
            Self::NoAnswer => format!("No answer from {host}."),
            Self::BadCertificate => "The CA certificate cannot be read.".to_owned(),
            Self::UntrustedCertificate => format!("The certificate of {host} is not trusted."),
            Self::NoPostQuantumTls => format!("{host} does not offer post-quantum TLS."),
            Self::TokenRefused => format!("{host} does not accept this sign-in any more."),
            Self::WrongPassword => "Wrong name or password.".to_owned(),
            Self::UnknownAnswer => format!("{host} did not answer like a LabTether Hub."),
            Self::GroupChanged => {
                "Someone else changed this group. Check it and save again.".to_owned()
            }
            Self::RecordChanged => "Someone else changed this. Check it and save again.".to_owned(),
            Self::IncidentChanged => "Someone else changed this incident first.".to_owned(),
            Self::Said(sentence) | Self::Refused { why: sentence, .. } => sentence.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
    /// The choice between the ways to sign in.
    Way,
    Username,
    Password,
    Code,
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

    pub fn from_failure(failure: &HubFailure, hub_url: &str) -> Self {
        let field = match failure {
            HubFailure::TokenRefused => {
                let host = hub_address(hub_url);
                let message = format!("{host} did not accept the API token.");
                return Self::new(ConnectField::Token, message);
            }
            HubFailure::WrongPassword => ConnectField::Password,
            HubFailure::BadCertificate
            | HubFailure::UntrustedCertificate
            | HubFailure::NoPostQuantumTls => ConnectField::Certificate,
            _ => ConnectField::Address,
        };
        Self::new(field, failure.message(hub_url))
    }
}

/// How the app proves to the Hub who it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SignInWay {
    Password,
    SingleSignOn,
    #[default]
    ApiToken,
}

/// What the connection form waits for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ConnectStep {
    /// An address and a way to sign in.
    #[default]
    Details,
    /// The password was right, and the account has two-factor sign-in.
    Code,
    /// The person signs in on this page of the provider.
    Browser { page: String },
}

/// The parts of the connection form that are not text. The text lives in the text fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectForm {
    pub way: SignInWay,
    pub step: ConnectStep,
    pub require_pq: bool,
    /// Whether the certificate step is open.
    pub show_certificate: bool,
    pub connecting: bool,
    pub error: Option<ConnectError>,
}

impl Default for ConnectForm {
    fn default() -> Self {
        Self {
            way: SignInWay::default(),
            step: ConnectStep::default(),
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
        if error.field != ConnectField::Code {
            self.step = ConnectStep::Details;
        }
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

/// Rebuilds PEM text, such as certificates or a key, that was pasted into a single-line field,
/// where the line breaks are lost. Returns `None` when `text` holds no complete block.
pub fn pem_from_text(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((_, after)) = rest.split_once(PEM_BEGIN) {
        let (label, after) = after.split_once(PEM_DASHES)?;
        let (body, after) = after.split_once(PEM_END)?;
        let (_, tail) = after.split_once(PEM_DASHES)?;
        let body: Vec<char> = body.chars().filter(|c| !c.is_whitespace()).collect();
        out.push_str(&format!("{PEM_BEGIN}{label}{PEM_DASHES}\n"));
        for line in body.chunks(64) {
            out.extend(line);
            out.push('\n');
        }
        out.push_str(&format!("{PEM_END}{label}{PEM_DASHES}\n"));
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

    /// Risk: a certificate or key pasted into the one-line field is refused, so a Hub or a Docker
    /// host with its own certificate authority can never be set up from the app.
    #[test]
    fn certificates_survive_a_single_line_paste() {
        let line = "A".repeat(64);
        let block = |label: &str| {
            format!("-----BEGIN {label}-----\n{line}\n{line}\nQUJD\n-----END {label}-----\n")
        };
        let two = format!("{}{}", block("CERTIFICATE"), block("EC TEST BLOCK"));
        let pasted = two.replace('\n', " ");
        assert_eq!(pem_from_text(&pasted), Some(two));
        assert_eq!(pem_from_text("/etc/labtether/ca.pem"), None);
        assert_eq!(pem_from_text("-----BEGIN CERTIFICATE-----"), None);
    }
}
