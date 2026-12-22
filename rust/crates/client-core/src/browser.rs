//! How the app sends requests when it runs in a browser: with `fetch`, to the Hub that the page
//! came from.
//!
//! The browser does the TLS and keeps the session cookie, which no code of the page can read.

use http::{HeaderName, HeaderValue, Request, Response};
use js_sys::{Array, ArrayBuffer, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AbortController, Headers, RequestCache, RequestCredentials, RequestInit, RequestMode,
    RequestRedirect,
};

use crate::people::SignIn;
use crate::{ClientError, HubClient, checked_base_url};

/// Tells the Hub to answer a sign-in with a cookie and to leave the token out.
const FROM_BROWSER: &str = "x-labtether-browser";

#[derive(Debug, Clone)]
pub(crate) struct Transport;

/// Ends a request that nobody waits for any more.
struct EndOnDrop(AbortController);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn no_answer(error: JsValue) -> ClientError {
    let words = error.dyn_ref::<js_sys::Error>().map(|e| e.message());
    ClientError::Transport(words.map_or_else(|| "no answer".to_owned(), String::from))
}

impl Transport {
    /// Sends `request` and refuses an answer of more than `max_response_bytes`.
    pub(crate) async fn send(
        &self,
        request: Request<Vec<u8>>,
        max_response_bytes: usize,
    ) -> Result<Response<Vec<u8>>, ClientError> {
        let (parts, body) = request.into_parts();
        let abort = AbortController::new().map_err(no_answer)?;
        let headers = Headers::new().map_err(no_answer)?;
        headers.set(FROM_BROWSER, "1").map_err(no_answer)?;
        for (name, value) in &parts.headers {
            let value = value
                .to_str()
                .map_err(|e| ClientError::InvalidUrl(format!("invalid header value: {e}")))?;
            headers.set(name.as_str(), value).map_err(no_answer)?;
        }
        let options = RequestInit::new();
        options.set_method(parts.method.as_str());
        options.set_headers(headers.as_ref());
        options.set_mode(RequestMode::SameOrigin);
        options.set_credentials(RequestCredentials::SameOrigin);
        // The app asks with the tag of what it has, so the browser keeps no second copy.
        options.set_cache(RequestCache::NoStore);
        options.set_redirect(RequestRedirect::Error);
        options.set_signal(Some(&abort.signal()));
        if !body.is_empty() {
            options.set_body(Uint8Array::from(body.as_slice()).as_ref());
        }
        let window = web_sys::window()
            .ok_or_else(|| ClientError::Transport("there is no browser window".to_owned()))?;
        let sent = window.fetch_with_str_and_init(&parts.uri.to_string(), &options);
        let abort = EndOnDrop(abort);
        let answer: web_sys::Response = JsFuture::from(sent)
            .await
            .map_err(no_answer)?
            .unchecked_into();

        let too_large = |length: usize| length > max_response_bytes;
        let mut response = Response::new(Vec::new());
        *response.status_mut() = http::StatusCode::from_u16(answer.status())
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        copy_headers(&answer.headers(), response.headers_mut());
        let named = response.headers().get(http::header::CONTENT_LENGTH);
        let named = named.and_then(|length| length.to_str().ok()?.parse().ok());
        if named.is_some_and(too_large) {
            return Err(ClientError::ResponseTooLarge);
        }
        let content = answer.array_buffer().map_err(no_answer)?;
        let content: ArrayBuffer = JsFuture::from(content)
            .await
            .map_err(no_answer)?
            .unchecked_into();
        drop(abort);
        let content = Uint8Array::new(&content);
        if too_large(content.length() as usize) {
            return Err(ClientError::ResponseTooLarge);
        }
        *response.body_mut() = content.to_vec();
        Ok(response)
    }
}

fn copy_headers(from: &Headers, to: &mut http::HeaderMap) {
    for pair in from.entries().into_iter().flatten() {
        let pair: Array = pair.unchecked_into();
        let text = |index| pair.get(index).as_string().unwrap_or_default();
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(text(0).as_bytes()),
            HeaderValue::from_str(&text(1)),
        ) {
            to.append(name, value);
        }
    }
}

/// What the Hub says about the person in front of the browser, before a sign-in.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct BeforeSignIn {
    /// `false` on a new Hub that has no account yet.
    pub account_exists: bool,
    /// Who the session cookie belongs to. `None` without a valid one.
    #[serde(default)]
    pub username: Option<String>,
}

impl HubClient {
    /// The Hub at `address`, which must be the one that sent this page. Requests carry the
    /// session cookie.
    pub fn in_browser(address: &str) -> Result<Self, ClientError> {
        Ok(Self {
            base_url: checked_base_url(address)?,
            token: None,
            http: Transport,
        })
    }

    /// Whether somebody is signed in here, and whether the Hub has an account at all.
    pub async fn before_sign_in(&self) -> Result<BeforeSignIn, ClientError> {
        self.send_json(http::Method::GET, "api/v2/auth/start", None::<&()>)
            .await
    }

    /// Signs in. The browser keeps the session in its cookie. Returns the name of the person.
    pub async fn sign_in_here(&self, who: &SignIn) -> Result<String, ClientError> {
        #[derive(serde::Deserialize)]
        struct Here {
            username: String,
        }
        let here: Here = self
            .send_json(http::Method::POST, "api/v2/auth/login", Some(who))
            .await?;
        Ok(here.username)
    }
}
