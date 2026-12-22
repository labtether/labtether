//! The LabTether pages for a browser. The Hub program carries them; there is no second server.

use std::io::Read;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use flate2::read::GzDecoder;

const INDEX: &str = "/index.html";
const ASSETS: &str = "/assets/";
/// The first part of every address that is not a page.
const NOT_PAGES: [&str; 3] = ["api", "healthz", "live-activities"];

/// Only files of this Hub run or load, and no other website can put a page into a frame. GPUI
/// draws on a canvas and needs neither inline scripts nor inline styles.
const PAGE_POLICY: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; \
     style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; \
     frame-ancestors 'none'";
/// Nothing in an answer of the API may run, should a browser ever show it as a page.
const ANSWER_POLICY: &str = "default-src 'none'; frame-ancestors 'none'";
const PERMISSIONS: HeaderName = HeaderName::from_static("permissions-policy");
const OPENER: HeaderName = HeaderName::from_static("cross-origin-opener-policy");
const RESOURCE: HeaderName = HeaderName::from_static("cross-origin-resource-policy");

const NOT_BUILT_IN: &str = "<!doctype html><html lang=\"en\"><title>LabTether</title>\
     <p>This Hub was built without the pages for the browser. Use the LabTether app on your \
     computer.</p></html>";

/// One file of the pages, compressed when the Hub was built.
#[derive(Debug, Clone, Copy)]
pub struct WebFile {
    /// Such as `/assets/app-0123456789abcdef.js`.
    pub path: &'static str,
    pub brotli: &'static [u8],
    pub gzip: &'static [u8],
}

/// The files of the pages. Every file but `/index.html` has a hash of its content in its name.
#[derive(Debug, Clone, Copy)]
pub struct WebApp {
    pub files: &'static [WebFile],
}

impl WebApp {
    /// Answers a browser with the pages, and everything else with `routes`.
    pub fn in_front_of(self, routes: Router) -> Router {
        Router::new()
            .fallback_service(routes)
            .layer(axum::middleware::from_fn_with_state(self, answer))
    }

    fn file(&self, path: &str) -> Option<&'static WebFile> {
        self.files.iter().find(|file| file.path == path)
    }
}

async fn answer(State(app): State<WebApp>, request: Request, next: Next) -> Response {
    let reads = matches!(*request.method(), Method::GET | Method::HEAD);
    let path = request.uri().path();
    let mut response = if reads && path.starts_with(ASSETS) {
        match app.file(path) {
            Some(file) => send(
                file,
                request.headers(),
                "public, max-age=31536000, immutable",
            ),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    } else if reads && is_page(path, request.headers()) {
        let mut page = match app.file(INDEX) {
            // A new Hub has other files, so the browser asks every time.
            Some(file) => send(file, request.headers(), "no-cache"),
            None => (
                StatusCode::NOT_FOUND,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                NOT_BUILT_IN,
            )
                .into_response(),
        };
        for (name, value) in [
            (header::CONTENT_SECURITY_POLICY, PAGE_POLICY),
            (OPENER, "same-origin"),
            (PERMISSIONS, "camera=(), geolocation=(), microphone=()"),
        ] {
            page.headers_mut()
                .insert(name, HeaderValue::from_static(value));
        }
        page.headers_mut()
            .append(header::VARY, HeaderValue::from_static("accept"));
        page
    } else {
        let mut answer = next.run(request).await;
        protect(answer.headers_mut());
        return answer;
    };
    protect(response.headers_mut());
    if *request.method() == Method::HEAD {
        *response.body_mut() = Body::empty();
    }
    response
}

/// A person opened a page. Programs do not ask for HTML and get the same answer as ever.
fn is_page(path: &str, headers: &HeaderMap) -> bool {
    let first = path.split('/').nth(1).unwrap_or_default();
    let html = headers
        .get(header::ACCEPT)
        .and_then(|accept| accept.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"));
    html && !NOT_PAGES.contains(&first)
}

fn protect(headers: &mut HeaderMap) {
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, ANSWER_POLICY),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "same-origin"),
        (RESOURCE, "same-origin"),
    ] {
        headers
            .entry(name)
            .or_insert(HeaderValue::from_static(value));
    }
}

fn send(file: &'static WebFile, headers: &HeaderMap, keep: &'static str) -> Response {
    let (encoding, body) = if accepts(headers, "br") {
        (Some("br"), Body::from(file.brotli))
    } else if accepts(headers, "gzip") {
        (Some("gzip"), Body::from(file.gzip))
    } else {
        let mut plain = Vec::new();
        if GzDecoder::new(file.gzip).read_to_end(&mut plain).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        (None, Body::from(plain))
    };
    let mut response = Response::new(body);
    let answer = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, content_type(file.path)),
        (header::CACHE_CONTROL, keep),
        (header::VARY, "accept-encoding"),
    ] {
        answer.insert(name, HeaderValue::from_static(value));
    }
    if let Some(encoding) = encoding {
        answer.insert(header::CONTENT_ENCODING, HeaderValue::from_static(encoding));
    }
    response
}

/// Whether the browser takes this compression. `gzip;q=0` means that it does not.
fn accepts(headers: &HeaderMap, encoding: &str) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|one| {
            let (name, rest) = one.split_once(';').unwrap_or((one, ""));
            let refused = rest
                .trim()
                .strip_prefix("q=")
                .and_then(|q| q.trim().parse().ok());
            name.trim().eq_ignore_ascii_case(encoding) && refused != Some(0.0_f32)
        })
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("ttf") => "font/ttf",
        _ => "application/octet-stream",
    }
}
