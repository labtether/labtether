//! The session cookie, and the check that a request comes from a page of this Hub.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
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
const FROM_BROWSER: HeaderName = HeaderName::from_static("x-labtether-browser");
const FETCH_SITE: HeaderName = HeaderName::from_static("sec-fetch-site");
const FORWARDED_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");
const FORWARDED_HOST: HeaderName = HeaderName::from_static("x-forwarded-host");
const SIGN_IN_ROUTES: &str = "/api/v2/auth/";
const SIGN_OUT: &str = "/api/v2/auth/logout";
const MAX_SIGN_IN_ANSWER: usize = 64 * 1024;

/// Lets a browser use every route with its session cookie. `tls` says whether the Hub itself
/// listens with HTTPS.
pub(crate) fn with_cookie_sessions(routes: Router, tls: bool) -> Router {
    routes.layer(axum::middleware::from_fn_with_state(tls, answer))
}

async fn answer(State(tls): State<bool>, mut request: Request, next: Next) -> Response {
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
    let secure = is_secure(headers, tls);
    let changes = !matches!(*request.method(), Method::GET | Method::HEAD)
        || headers.contains_key(header::UPGRADE);
    if !is_from_this_hub(headers, changes, secure) {
        return ApiError::forbidden(
            "Another website sent this request. The Hub did not carry it out.",
        )
        .with_code("cross_site")
        .with_no_store()
        .into_response();
    }
    let path = request.uri().path().to_owned();
    let signs_in = from_browser && changes && path.starts_with(SIGN_IN_ROUTES);
    if signs_in && !secure && !is_this_computer(headers) {
        return ApiError::bad_request("Open the Hub with https:// to sign in with a browser.")
            .with_no_store()
            .into_response();
    }
    let ends = session.is_some() && path == SIGN_OUT;
    if let Some(bearer) = session {
        request.headers_mut().insert(header::AUTHORIZATION, bearer);
    }
    let response = next.run(request).await;
    if ends && (response.status().is_success() || response.status() == StatusCode::UNAUTHORIZED) {
        return with_cookie(response, &format!("{COOKIE}=; Max-Age=0; {ATTRIBUTES}"));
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

/// Whether a page of this Hub sent the request.
///
/// `Sec-Fetch-Site` and `Origin` come from the browser, and no page can change them. A browser
/// that does not send the first one still sends `Origin` with every change and every WebSocket.
fn is_from_this_hub(headers: &HeaderMap, changes: bool, secure: bool) -> bool {
    match headers.get(&FETCH_SITE).map(HeaderValue::as_bytes) {
        Some(b"same-origin") => true,
        // A person typed the address, which only ever reads.
        Some(b"none") => !changes,
        Some(_) => false,
        None => match headers.get(header::ORIGIN) {
            Some(origin) => is_own_origin(origin, headers, secure),
            None => !changes,
        },
    }
}

/// A proxy may put its own name into `Host` and the one a person typed into `X-Forwarded-Host`.
/// A page of another website cannot send either.
fn is_own_origin(origin: &HeaderValue, headers: &HeaderMap, secure: bool) -> bool {
    let Some((scheme, address)) = origin.to_str().ok().and_then(|o| o.split_once("://")) else {
        return false;
    };
    if secure && scheme != "https" {
        return false;
    }
    [&header::HOST, &FORWARDED_HOST]
        .into_iter()
        .filter_map(|name| headers.get(name)?.to_str().ok())
        .any(|host| host.trim().eq_ignore_ascii_case(address))
}

fn is_secure(headers: &HeaderMap, tls: bool) -> bool {
    let forwarded = headers.get(&FORWARDED_PROTO).map(HeaderValue::as_bytes);
    tls || forwarded == Some(b"https")
}

/// Browsers treat the computer they run on like HTTPS.
fn is_this_computer(headers: &HeaderMap) -> bool {
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    let name = host.map(|host| host.rsplit_once(':').map_or(host, |(name, _)| name));
    matches!(name, Some("localhost" | "127.0.0.1" | "[::1]"))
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
    with_cookie(
        response,
        &format!("{COOKIE}={token}; Max-Age={lasts}; {ATTRIBUTES}"),
    )
}

fn with_cookie(mut response: Response, cookie: &str) -> Response {
    match HeaderValue::from_str(cookie) {
        Ok(mut cookie) => {
            cookie.set_sensitive(true);
            response.headers_mut().append(header::SET_COOKIE, cookie);
            response
        }
        Err(_) => ApiError::internal("The Hub could not sign you in.").into_response(),
    }
}
