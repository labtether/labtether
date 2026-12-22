//! Single sign-on: the settings, and a sign-in in the system's browser.
//!
//! An app makes a [`Proof`] and sends only its challenge to the Hub. Whoever catches the
//! code that comes back through the browser cannot use it without the proof, which never
//! leaves the app until the last request to the Hub.

use std::fmt;

use data_encoding::BASE64URL_NOPAD;
use http::Method;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::{Host, Url};

use crate::people::SignedIn;
use crate::{ClientError, HubClient};

const SETTINGS: &str = "api/v2/settings/oidc";

/// Where the browser comes back to the desktop app. An admin enters exactly this address at
/// the provider, so the port is always the same.
pub const DESKTOP_REDIRECT_PORT: u16 = 43821;
pub const DESKTOP_REDIRECT_PATH: &str = "/oauth2redirect";
pub const DESKTOP_REDIRECT_URI: &str = "http://127.0.0.1:43821/oauth2redirect";
/// Where the browser comes back to the iPhone app, as in LabTether 2.x.
pub const PHONE_REDIRECT_URI: &str = "com.labtether.mobile:/oauth2redirect";
/// Path on the Hub's own address where the browser comes back to the web console.
pub const WEB_REDIRECT_PATH: &str = "/auth/oidc/callback";

/// Ways to sign in, from `GET /api/v2/auth/providers`. Anybody may read it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SignInWays {
    pub local: LocalWay,
    pub oidc: OidcWay,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalWay {
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OidcWay {
    pub enabled: bool,
    pub display_name: String,
}

/// The secret an app keeps while the browser is open (PKCE, RFC 7636).
#[derive(Clone, PartialEq, Eq)]
pub struct Proof(String);

impl fmt::Debug for Proof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Proof([REDACTED])")
    }
}

impl Proof {
    /// `None` when the system has no random numbers.
    pub fn new() -> Option<Self> {
        Some(Self(BASE64URL_NOPAD.encode(&random()?)))
    }

    #[cfg(target_family = "wasm")]
    pub(crate) fn as_text(&self) -> &str {
        &self.0
    }

    #[cfg(target_family = "wasm")]
    pub(crate) fn from_text(text: String) -> Self {
        Self(text)
    }

    pub fn challenge(&self) -> String {
        challenge_of(&self.0)
    }
}

#[cfg(not(target_family = "wasm"))]
fn random() -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    aws_lc_rs::rand::fill(&mut bytes).ok()?;
    Some(bytes)
}

#[cfg(target_family = "wasm")]
fn random() -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    let crypto = web_sys::window()?.crypto().ok()?;
    crypto.get_random_values_with_u8_array(&mut bytes).ok()?;
    Some(bytes)
}

/// Whether the app may open `page` for a sign-in. It must be a web page, and nobody on the way
/// may change it.
pub fn is_safe_page(page: &str) -> bool {
    let Ok(page) = Url::parse(page) else {
        return false;
    };
    let is_here = match page.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => return false,
    };
    page.scheme() == "https" || (page.scheme() == "http" && is_here)
}

/// The S256 challenge of a proof.
pub fn challenge_of(verifier: &str) -> String {
    let digest: [u8; 32] = Sha256::digest(verifier.as_bytes()).into();
    BASE64URL_NOPAD.encode(&digest)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsoStart {
    pub redirect_uri: String,
    pub code_challenge: String,
    pub code_challenge_method: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsoStarted {
    /// The provider's page, for the system's browser.
    pub auth_url: String,
    /// Comes back with the code. An answer with another one belongs to somebody else.
    pub state: String,
    pub expires_unix: i64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsoFinish {
    pub code: String,
    pub state: String,
    pub redirect_uri: String,
    pub code_verifier: String,
}

impl fmt::Debug for SsoFinish {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SsoFinish")
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

/// The settings from `GET /api/v2/settings/oidc`. The client secret is never in them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SsoSettings {
    pub enabled: bool,
    pub display_name: String,
    pub issuer_url: String,
    pub client_id: String,
    pub client_secret_configured: bool,
    pub scopes: Vec<String>,
    pub role_claim: String,
    pub admin_role_values: Vec<String>,
    pub operator_role_values: Vec<String>,
    /// Role of a person whom no value gives another one.
    pub default_role: String,
    /// Whether a person without an account gets one at the first sign-in.
    pub auto_provision: bool,
    pub ca_cert_pem: Option<String>,
    /// Addresses to allow at the provider.
    pub redirect_uris: Vec<String>,
    /// Why the saved settings cannot be used, if so.
    pub problem: Option<String>,
}

/// Settings to test or save.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveSso {
    pub enabled: bool,
    pub display_name: String,
    pub issuer_url: String,
    pub client_id: String,
    /// `None` keeps the saved secret and an empty text removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
    pub role_claim: String,
    pub admin_role_values: Vec<String>,
    pub operator_role_values: Vec<String>,
    pub default_role: String,
    pub auto_provision: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_cert_pem: Option<String>,
}

impl fmt::Debug for SaveSso {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaveSso")
            .field("issuer_url", &self.issuer_url)
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

/// What the test of a provider found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SsoTest {
    pub ok: bool,
    pub error: Option<String>,
}

impl HubClient {
    pub async fn sign_in_ways(&self) -> Result<SignInWays, ClientError> {
        self.send_json_with_token(
            Method::GET,
            "api/v2/auth/providers",
            Option::<&()>::None,
            None,
        )
        .await
    }

    /// Asks for the page to open in the browser.
    pub async fn start_sso(
        &self,
        redirect_uri: &str,
        proof: &Proof,
    ) -> Result<SsoStarted, ClientError> {
        let start = SsoStart {
            redirect_uri: redirect_uri.to_owned(),
            code_challenge: proof.challenge(),
            code_challenge_method: "S256".to_owned(),
        };
        let path = "api/v2/auth/oidc/start";
        self.send_json_with_token(Method::POST, path, Some(&start), None)
            .await
    }

    /// Exchanges the code from the browser for a session.
    pub async fn finish_sso(
        &self,
        started: &SsoStarted,
        redirect_uri: &str,
        code: &str,
        proof: &Proof,
    ) -> Result<SignedIn, ClientError> {
        let finish = SsoFinish {
            code: code.to_owned(),
            state: started.state.clone(),
            redirect_uri: redirect_uri.to_owned(),
            code_verifier: proof.0.clone(),
        };
        let path = "api/v2/auth/oidc/callback";
        self.send_json_with_token(Method::POST, path, Some(&finish), None)
            .await
    }

    pub async fn sso_settings(&self) -> Result<SsoSettings, ClientError> {
        self.send_json(Method::GET, SETTINGS, Option::<&()>::None)
            .await
    }

    pub async fn save_sso_settings(&self, settings: &SaveSso) -> Result<SsoSettings, ClientError> {
        self.send_json(Method::PUT, SETTINGS, Some(settings)).await
    }

    /// Asks the provider without saving anything.
    pub async fn test_sso_settings(&self, settings: &SaveSso) -> Result<SsoTest, ClientError> {
        let path = format!("{SETTINGS}/test");
        self.send_json(Method::POST, &path, Some(settings)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a proof that a provider refuses, so nobody can sign in. The values are the
    /// example of RFC 7636, appendix B.
    #[test]
    fn the_challenge_matches_the_rfc() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(challenge_of(verifier), expected);
        let proof = Proof::new().expect("random numbers");
        assert_eq!(proof.0.len(), 43);
        assert!(!format!("{proof:?}").contains(&proof.0));
        let address = format!("http://127.0.0.1:{DESKTOP_REDIRECT_PORT}{DESKTOP_REDIRECT_PATH}");
        assert_eq!(address, DESKTOP_REDIRECT_URI);
    }

    /// Risk: a Hub that somebody took over makes the system open a program or a file, or the
    /// person types their password into a page that anybody on the network can change.
    #[test]
    fn only_an_encrypted_page_opens() {
        for page in [
            "https://auth.example.test/authorize?x=1",
            "http://127.0.0.1:9000/a",
        ] {
            assert!(is_safe_page(page), "{page}");
        }
        for page in [
            "http://auth.example.test/authorize",
            "file:///etc/passwd",
            "ssh://user@nas01",
            "javascript:alert(1)",
            "-h",
        ] {
            assert!(!is_safe_page(page), "{page}");
        }
    }
}
