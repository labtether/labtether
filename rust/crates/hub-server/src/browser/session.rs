//! The session cookie, and the check that a request comes from a page of this Hub.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::uri::Scheme;
use axum::http::{Extensions, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use labtether_hub_db::unix_now;
use serde_json::Value;

use crate::http_util::ApiError;

/// With this prefix a browser takes the cookie only over HTTPS and only from this very host.
const COOKIE: &str = "__Host-labtether-session";
const ATTRIBUTES: &str = "Path=/; Secure; HttpOnly; SameSite=Strict";
/// The app in the browser sends this header. Then the answer to a sign-in sets the cookie and
/// does not hold the token.
pub(crate) const FROM_BROWSER: HeaderName = HeaderName::from_static("x-labtether-browser");
const FETCH_SITE: HeaderName = HeaderName::from_static("sec-fetch-site");
const SIGN_IN_ROUTES: &str = "/api/v2/auth/";
const SIGN_OUT: &str = "/api/v2/auth/logout";
const MAX_SIGN_IN_ANSWER: usize = 64 * 1024;

/// Marks a request that came over the Hub's own TLS. Only the server puts it there.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OverTls;

/// The address in the browser when a proxy handles HTTPS, such as `https://hub.example.com`.
#[derive(Debug, Clone)]
struct ExternalOrigin(String);

/// The page of this Hub that sent a change, such as `https://hub01:8443`. Only this check puts it
/// there.
#[derive(Debug, Clone)]
pub(crate) struct PageOrigin(pub(crate) String);

/// Tells the Hub the address that `LABTETHER_EXTERNAL_URL` gives it. Behind a proxy that handles
/// HTTPS this is how the Hub knows its own pages: headers such as `X-Forwarded-Proto` are not
/// read, because anybody can write them.
pub fn known_as(app: Router, external_url: Option<&str>) -> Router {
    match external_url.and_then(https_origin) {
        Some(origin) => app.layer(axum::Extension(ExternalOrigin(origin))),
        None => app,
    }
}

/// The origin of an `https` address, written as a browser writes it.
fn https_origin(url: &str) -> Option<String> {
    let url: Uri = url.trim().parse().ok()?;
    if url.scheme() != Some(&Scheme::HTTPS) {
        return None;
    }
    let host = url.host()?.to_ascii_lowercase();
    Some(match url.port_u16() {
        None | Some(443) => format!("https://{host}"),
        Some(port) => format!("https://{host}:{port}"),
    })
}

/// Lets a browser use every route with its session cookie.
pub(crate) fn with_cookie_sessions(routes: Router) -> Router {
    routes.layer(axum::middleware::from_fn(answer))
}

async fn answer(mut request: Request, next: Next) -> Response {
    let headers = request.headers();
    let from_browser = headers.contains_key(&FROM_BROWSER);
    let session = if headers.contains_key(header::AUTHORIZATION) {
        None
    } else {
        session_of(headers)
    };
    if session.is_none() && !from_browser {
        return next.run(request).await;
    }
    let changes = !matches!(*request.method(), Method::GET | Method::HEAD)
        || headers.contains_key(header::UPGRADE);
    let refused = match sender(headers, request.extensions(), changes) {
        Sender::ThisHub => None,
        Sender::NotEncrypted => Some(ApiError::bad_request(
            "Open the Hub with https:// to sign in with a browser.",
        )),
        Sender::Unknown => Some(
            ApiError::forbidden(
                "This request did not come from a page of this Hub. Behind a proxy, set \
                 LABTETHER_EXTERNAL_URL to the address in the browser.",
            )
            .with_code("cross_site"),
        ),
    };
    if let Some(refused) = refused {
        return refused.with_no_store().into_response();
    }
    let page = headers.get(header::ORIGIN).filter(|_| changes);
    let page = page.and_then(|page| page.to_str().ok()).map(str::to_owned);
    if let Some(page) = page {
        request.extensions_mut().insert(PageOrigin(page));
    }
    let path = request.uri().path().to_owned();
    let signs_in = from_browser && changes && path.starts_with(SIGN_IN_ROUTES);
    let ends = session.is_some() && path == SIGN_OUT;
    if let Some(bearer) = session {
        request.headers_mut().insert(header::AUTHORIZATION, bearer);
    }
    let response = next.run(request).await;
    if ends && (response.status().is_success() || response.status() == StatusCode::UNAUTHORIZED) {
        return with_cookie(response, &clear_session_cookie_value());
    }
    if signs_in && response.status().is_success() {
        return token_to_cookie(response).await;
    }
    response
}

/// The session cookie as a bearer token.
fn session_of(headers: &HeaderMap) -> Option<HeaderValue> {
    let token = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|cookies| cookies.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find_map(|(name, value)| (name == COOKIE).then_some(value))
        .filter(|token| !token.is_empty())?;
    let mut bearer = HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
    bearer.set_sensitive(true);
    Some(bearer)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sender {
    ThisHub,
    /// A page of this Hub that the browser got without encryption from another computer.
    NotEncrypted,
    /// Another website, or a page that the Hub cannot tell from one.
    Unknown,
}

/// Who sent a request with the session cookie, or one that asks for it.
///
/// `Sec-Fetch-Site` and `Origin` come from the browser, and no page can change them. A browser
/// sends `Origin` with every change and every WebSocket, so those need the right one.
fn sender(headers: &HeaderMap, extensions: &Extensions, changes: bool) -> Sender {
    let site = headers.get(&FETCH_SITE).map(HeaderValue::as_bytes);
    let allowed = match site {
        None | Some(b"same-origin") => true,
        // A person typed the address, which only ever reads.
        Some(b"none") => !changes,
        Some(_) => false,
    };
    if !allowed {
        return Sender::Unknown;
    }
    let external = extensions.get::<ExternalOrigin>();
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .unwrap_or_default();
    let over_tls = extensions.get::<OverTls>().is_some();
    let encrypted = over_tls || is_this_computer(host);
    match headers.get(header::ORIGIN) {
        Some(origin) => {
            let origin = origin.as_bytes();
            let scheme = if over_tls { "https" } else { "http" };
            let own = format!("{scheme}://{host}");
            if external.is_some_and(|external| origin == external.0.as_bytes()) {
                Sender::ThisHub
            } else if host.is_empty() || !origin.eq_ignore_ascii_case(own.as_bytes()) {
                Sender::Unknown
            } else if encrypted {
                Sender::ThisHub
            } else {
                Sender::NotEncrypted
            }
        }
        None if changes => Sender::Unknown,
        // A read has no `Origin`. The proxy may have changed the name of the host.
        None if encrypted || external.is_some() => Sender::ThisHub,
        None => Sender::NotEncrypted,
    }
}

/// Whether the browser runs on the computer of the Hub, going by the name that it asked for. The
/// address of the sender does not say so: a proxy on the same computer has a local one, too.
fn is_this_computer(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|digit| digit.is_ascii_digit()) => name,
        _ => host,
    };
    matches!(name, "localhost" | "127.0.0.1" | "[::1]")
}

/// Moves the token of a new session out of the answer and into the cookie.
async fn token_to_cookie(response: Response) -> Response {
    let (mut parts, body) = response.into_parts();
    let unreadable = || ApiError::internal("The Hub could not sign you in.").into_response();
    let Ok(bytes) = to_bytes(body, MAX_SIGN_IN_ANSWER).await else {
        return unreadable();
    };
    let Ok(mut answer) = serde_json::from_slice::<Value>(&bytes) else {
        // An answer without a body has no token either.
        return Response::from_parts(parts, Body::from(bytes));
    };
    let token = answer
        .as_object_mut()
        .and_then(|answer| answer.remove("token"));
    let Some(Value::String(token)) = token else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    let Ok(rest) = serde_json::to_vec(&answer) else {
        return unreadable();
    };
    let ends = answer.get("expires_unix").and_then(Value::as_i64);
    let lasts = ends.map_or(0, |ends| (ends - unix_now()).max(0));
    parts.headers.remove(header::CONTENT_LENGTH);
    let response = Response::from_parts(parts, Body::from(rest));
    with_cookie(response, &set_session_cookie_value(&token, lasts))
}

pub(crate) fn set_session_cookie_value(token: &str, max_age_secs: i64) -> String {
    let lasts = max_age_secs.max(0);
    format!("{COOKIE}={token}; Max-Age={lasts}; {ATTRIBUTES}")
}

pub(crate) fn clear_session_cookie_value() -> String {
    format!("{COOKIE}=; Max-Age=0; {ATTRIBUTES}")
}

pub(crate) fn with_cookie(mut response: Response, cookie: &str) -> Response {
    match HeaderValue::from_str(cookie) {
        Ok(mut cookie) => {
            cookie.set_sensitive(true);
            response.headers_mut().append(header::SET_COOKIE, cookie);
            response
        }
        Err(_) => ApiError::internal("The Hub could not sign you in.").into_response(),
    }
}
