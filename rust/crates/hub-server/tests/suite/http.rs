//! Small JSON-over-HTTP helper for the API suites.

use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use labtether_hub_server::TestHub;
use serde_json::Value;

/// Calls `path` with `token` and returns the status and the JSON answer.
pub async fn call(
    hub: &TestHub,
    token: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http();
    let mut request = Request::builder()
        .method(method)
        .uri(format!("{}{path}", hub.base_url()));
    if !token.is_empty() {
        request = request.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    let payload = body.map(|value| serde_json::to_vec(&value).expect("encode body"));
    let request = request
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(payload.unwrap_or_default())))
        .expect("build request");
    let response = client.request(request).await.expect("send request");
    let status = response.status();
    let body = response.into_body().collect().await.expect("read body");
    let answer = serde_json::from_slice(&body.to_bytes()).unwrap_or(Value::Null);
    (status, answer)
}
