//! Talks to a sign-in provider: what it publishes, and the exchange of a code.

use std::error::Error;
use std::net::IpAddr;
use std::time::Duration;

use axum::http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use axum::http::request::Builder;
use axum::http::{Method, Request, StatusCode, Uri};
use data_encoding::BASE64;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use labtether_client_core::tls_error;
use labtether_hub_core::auth::sso::{Expected, KeySet, TokenProblem, checked_url, verify_id_token};
use labtether_hub_core::automation::validate_resolved_ip;
use labtether_hub_db::pg_sign_in::PgSsoSettings;
use labtether_hub_db::unix_now;
use serde::Deserialize;
use serde_json::{Map, Value};
use url::Url;
use url::form_urlencoded::{Serializer, byte_serialize};

use crate::http_util::{ApiError, PqHttpClient, build_pq_https_client};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ANSWER_BYTES: usize = 512 * 1024;
/// A code that no provider ever gave out. Its refusal shows that the client was accepted.
const TEST_CODE: &str = "labtether-connection-test";

/// Why the provider could not be used, as a sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Problem {
    pub(super) kind: Kind,
    pub(super) sentence: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// No answer, or none that makes sense.
    Provider,
    /// The provider does not know the client ID, or the secret is wrong.
    Client,
    /// The provider refused this one sign-in.
    SignIn,
}

impl Problem {
    fn new(kind: Kind, sentence: impl Into<String>) -> Self {
        Self {
            kind,
            sentence: sentence.into(),
        }
    }

    fn provider(sentence: impl Into<String>) -> Self {
        Self::new(Kind::Provider, sentence)
    }
}

impl From<Problem> for ApiError {
    fn from(problem: Problem) -> Self {
        match problem.kind {
            Kind::Provider => Self::bad_gateway(problem.sentence).with_code("sso_provider"),
            Kind::Client => Self::bad_gateway(problem.sentence).with_code("sso_client"),
            Kind::SignIn => Self::forbidden(problem.sentence).with_code("sso_refused"),
        }
    }
}

#[derive(Deserialize)]
struct Metadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Vec<String>,
}

pub(super) struct Provider {
    http: PqHttpClient,
    metadata: Metadata,
    keys: KeySet,
}

/// The parts of a sign-in that only the person's app and the provider know.
pub(super) struct Exchange<'a> {
    pub(super) code: &'a str,
    pub(super) redirect_uri: &'a str,
    pub(super) code_verifier: &'a str,
}

impl Provider {
    /// Reads the provider's addresses and signing keys.
    pub(super) async fn read(settings: &PgSsoSettings) -> Result<Self, Problem> {
        // Like the Hub's other connections to servers of others: post-quantum key exchange
        // when the provider has it, and X25519 or TLS 1.2 when it does not.
        let http = build_pq_https_client(false, true, settings.ca_cert_pem.as_deref());
        let http = http.map_err(|_| Problem::provider("The CA certificate is not a PEM file."))?;
        let page = format!(
            "{}/.well-known/openid-configuration",
            settings.issuer.trim_end_matches('/')
        );
        let answer = get(&http, &page).await?;
        let host = host_of(&page);
        let metadata: Metadata = serde_json::from_slice(&answer).map_err(|_| {
            Problem::provider(format!("{host} does not answer like an OpenID provider."))
        })?;
        if metadata.issuer != settings.issuer {
            let named: String = metadata.issuer.chars().take(200).collect();
            return Err(Problem::provider(format!(
                "The provider calls itself {named}. Enter exactly that as the issuer."
            )));
        }
        for address in [
            &metadata.authorization_endpoint,
            &metadata.token_endpoint,
            &metadata.jwks_uri,
        ] {
            checked_url(address, "provider's address").map_err(|_| {
                Problem::provider(format!("{host} names an address without https."))
            })?;
        }
        let keys = get(&http, &metadata.jwks_uri).await?;
        let keys = KeySet::parse(&keys).filter(|keys| !keys.is_empty());
        let keys =
            keys.ok_or_else(|| Problem::provider(format!("{host} publishes no signing keys.")))?;
        Ok(Self {
            http,
            metadata,
            keys,
        })
    }

    /// The page where a person signs in.
    pub(super) fn sign_in_page(
        &self,
        settings: &PgSsoSettings,
        redirect_uri: &str,
        state: &str,
        nonce: &str,
        code_challenge: &str,
    ) -> Result<String, Problem> {
        let page = Url::parse(&self.metadata.authorization_endpoint);
        let mut page =
            page.map_err(|_| Problem::provider("The provider's address cannot be read."))?;
        page.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &settings.client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", &settings.scopes.0.join(" "))
            .append_pair("state", state)
            .append_pair("nonce", nonce)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(page.into())
    }

    /// Exchanges a code for the ID token, which is not checked yet.
    pub(super) async fn exchange(
        &self,
        settings: &PgSsoSettings,
        secret: Option<&str>,
        exchange: Exchange<'_>,
    ) -> Result<String, Problem> {
        #[derive(Deserialize)]
        struct Tokens {
            id_token: Option<String>,
        }
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Refusal {
            error: String,
        }
        let (request, form) = self.exchange_request(settings, secret, &exchange)?;
        let page = &self.metadata.token_endpoint;
        let (code, answer) = send(&self.http, page, request, form).await?;
        if !code.is_success() {
            let refusal: Refusal = serde_json::from_slice(&answer).unwrap_or_default();
            return Err(match refusal.error.as_str() {
                "invalid_client" | "unauthorized_client" => client_refused(),
                "invalid_grant" => refused_sign_in(),
                _ if code == StatusCode::UNAUTHORIZED => client_refused(),
                _ if code.is_client_error() => refused_sign_in(),
                _ => Problem::provider(format!("{} reports an error.", host_of(page))),
            });
        }
        let tokens: Option<Tokens> = serde_json::from_slice(&answer).ok();
        tokens
            .and_then(|tokens| tokens.id_token)
            .ok_or_else(|| Problem::provider(format!("{} sent no ID token.", host_of(page))))
    }

    /// The request that exchanges a code, and the form in it.
    fn exchange_request(
        &self,
        settings: &PgSsoSettings,
        secret: Option<&str>,
        exchange: &Exchange<'_>,
    ) -> Result<(Builder, String), Problem> {
        let mut form = Serializer::new(String::new());
        form.append_pair("grant_type", "authorization_code")
            .append_pair("code", exchange.code)
            .append_pair("redirect_uri", exchange.redirect_uri)
            .append_pair("code_verifier", exchange.code_verifier);
        let mut request = Request::builder()
            .method(Method::POST)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded");
        match secret {
            Some(secret) if self.takes_basic() => {
                request = request.header(AUTHORIZATION, basic(&settings.client_id, secret)?);
            }
            Some(secret) => {
                form.append_pair("client_id", &settings.client_id)
                    .append_pair("client_secret", secret);
            }
            None => {
                form.append_pair("client_id", &settings.client_id);
            }
        }
        Ok((request, form.finish()))
    }

    /// Checks an ID token with the keys that were read, and returns its claims.
    pub(super) fn claims(
        &self,
        settings: &PgSsoSettings,
        token: &str,
        nonce: &str,
    ) -> Result<Map<String, Value>, TokenProblem> {
        let expected = Expected {
            issuer: &settings.issuer,
            client_id: &settings.client_id,
            nonce,
            now_unix: unix_now(),
        };
        verify_id_token(token, &self.keys, expected)
    }

    /// Checks the client ID and secret without a person: the provider must refuse the code
    /// and not the client.
    pub(super) async fn check_client(
        &self,
        settings: &PgSsoSettings,
        secret: Option<&str>,
        redirect_uri: &str,
    ) -> Result<(), Problem> {
        let test = Exchange {
            code: TEST_CODE,
            redirect_uri,
            code_verifier: "labtether-connection-test-labtether-connection",
        };
        match self.exchange(settings, secret, test).await {
            Err(problem) if problem.kind != Kind::SignIn => Err(problem),
            _ => Ok(()),
        }
    }

    /// Basic is what a provider takes that does not say anything else.
    fn takes_basic(&self) -> bool {
        let ways = &self.metadata.token_endpoint_auth_methods_supported;
        ways.is_empty() || ways.iter().any(|way| way == "client_secret_basic")
    }
}

fn client_refused() -> Problem {
    Problem::new(
        Kind::Client,
        "The provider refused the client ID or the client secret.",
    )
}

fn refused_sign_in() -> Problem {
    Problem::new(
        Kind::SignIn,
        "The provider refused this sign-in. Start again.",
    )
}

fn basic(id: &str, secret: &str) -> Result<HeaderValue, Problem> {
    let part = |text: &str| byte_serialize(text.as_bytes()).collect::<String>();
    let pair = BASE64.encode(format!("{}:{}", part(id), part(secret)).as_bytes());
    let mut value =
        HeaderValue::from_str(&format!("Basic {pair}")).map_err(|_| client_refused())?;
    value.set_sensitive(true);
    Ok(value)
}

fn host_of(page: &str) -> String {
    let url = Url::parse(page).ok();
    let host = url.as_ref().and_then(Url::host_str);
    host.unwrap_or("The provider").to_owned()
}

async fn get(http: &PqHttpClient, page: &str) -> Result<Bytes, Problem> {
    let (code, answer) = send(http, page, Request::builder(), String::new()).await?;
    if code != StatusCode::OK {
        return Err(Problem::provider(format!(
            "{} answered {} for {page}.",
            host_of(page),
            code.as_u16()
        )));
    }
    Ok(answer)
}

/// Sends one request. Redirects are not followed.
async fn send(
    http: &PqHttpClient,
    page: &str,
    request: Builder,
    body: String,
) -> Result<(StatusCode, Bytes), Problem> {
    let host = host_of(page);
    let silent = || Problem::provider(format!("The sign-in provider at {host} does not answer."));
    let work = async {
        let uri: Uri = page.parse().map_err(|_| silent())?;
        check_address(&uri, &host).await?;
        let request = request
            .uri(uri)
            .header(ACCEPT, "application/json")
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| silent())?;
        let answer = http.request(request).await;
        let answer = answer.map_err(|err| match certificate_problem(&err) {
            Some(why) => Problem::provider(format!("The certificate of {host} {why}")),
            None => silent(),
        })?;
        let code = answer.status();
        let body = Limited::new(answer.into_body(), MAX_ANSWER_BYTES);
        let body = body.collect().await.map_err(|_| silent())?;
        Ok((code, body.to_bytes()))
    };
    tokio::time::timeout(ANSWER_TIMEOUT, work)
        .await
        .unwrap_or_else(|_| Err(silent()))
}

/// Refuses addresses such as cloud metadata services. A provider may be in the person's own
/// network, as for webhooks.
async fn check_address(uri: &Uri, host: &str) -> Result<(), Problem> {
    let name = uri.host().unwrap_or_default();
    let name = name.trim_start_matches('[').trim_end_matches(']');
    let port = uri.port_u16().unwrap_or(443);
    let found: Vec<IpAddr> = tokio::net::lookup_host((name, port))
        .await
        .map_err(|_| Problem::provider(format!("The address {host} was not found.")))?
        .map(|address| address.ip())
        .collect();
    let refused = found
        .iter()
        .any(|ip| validate_resolved_ip(*ip, true).is_err());
    if refused || found.is_empty() {
        return Err(Problem::provider(format!(
            "The address {host} cannot be used for a provider."
        )));
    }
    Ok(())
}

/// Says what is wrong with the provider's certificate, when that is why it did not work.
fn certificate_problem(err: &(dyn Error + 'static)) -> Option<&'static str> {
    match tls_error(err)? {
        rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer) => {
            Some("is not trusted. Add its CA certificate.")
        }
        rustls::Error::InvalidCertificate(_) => Some("has expired or is for another address."),
        _ => None,
    }
}
