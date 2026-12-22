//! Signing in with a browser over the Hub's own TLS.

use std::sync::Arc;

use labtether_client_core::{HubClient, RawHttpHeader};
use labtether_hub_db::MemoryStore;
use labtether_hub_server::TestHub;
use serde_json::json;

use crate::pki::shared_test_pki;

/// Risk: the Hub does not notice that a request came over its own TLS. Then nobody signs in with
/// a browser from another computer, or a page without TLS passes for one of the Hub.
#[tokio::test]
async fn over_tls_only_the_https_page_signs_in() {
    let pki = shared_test_pki();
    let hub = TestHub::start_pq_tls_with_certs(
        Arc::new(MemoryStore::new()),
        "hub-token",
        "agent-token",
        pki.server_certs(),
        pki.server_key(),
        true,
    )
    .await;
    let password = "a long demo password";
    let auth = hub.state.auth();
    auth.seed_admin_user("demo", password).expect("account");
    let url = hub.base_url();
    let client = HubClient::with_root_certs(&url, None, pki.roots(), true).expect("client");
    let who = json!({"username": "demo", "password": password}).to_string();
    for (origin, expected) in [
        ("https://hub.example.test:8443", 200),
        ("http://hub.example.test:8443", 403),
        ("https://hub.example.test", 403),
    ] {
        let headers = [
            ("content-type", "application/json"),
            ("host", "hub.example.test:8443"),
            ("origin", origin),
            ("x-labtether-browser", "1"),
        ]
        .map(|(name, value)| RawHttpHeader {
            name: name.to_owned(),
            value: value.to_owned(),
        });
        let login = "/api/v2/auth/login";
        let answer = client
            .send_raw_request("POST", login, &headers, Some(who.as_bytes()), 1 << 16)
            .await
            .expect("answer");
        assert_eq!(answer.status, expected, "{origin}");
        let mut names = answer.headers.iter().map(|header| header.name.as_str());
        assert_eq!(names.any(|name| name == "set-cookie"), expected == 200);
    }
}
