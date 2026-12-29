use std::net::SocketAddr;

use axum::Router;
use labtether_client_core::{HubClient, RawHttpHeader, RawHttpResponse};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::{ClientRequestBuilder, Error as WsError};

use super::{WebApp, WebFile, known_as};
use crate::TestHub;

const HUB_TOKEN: &str = "hub-token";
const PASSWORD: &str = "a long demo password";

async fn send(
    address: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> RawHttpResponse {
    let mut all = vec![RawHttpHeader {
        name: "content-type".to_owned(),
        value: "application/json".to_owned(),
    }];
    all.extend(headers.iter().map(|(name, value)| RawHttpHeader {
        name: (*name).to_owned(),
        value: (*value).to_owned(),
    }));
    let body = body.map(|body| body.to_string());
    HubClient::new(&format!("http://{address}"), None)
        .unwrap()
        .send_raw_request(
            method,
            path,
            &all,
            body.as_deref().map(str::as_bytes),
            1 << 20,
        )
        .await
        .unwrap()
}

fn header<'a>(answer: &'a RawHttpResponse, name: &str) -> &'a str {
    let mut headers = answer.headers.iter();
    headers
        .find(|header| header.name == name)
        .map_or("", |header| header.value.as_str())
}

async fn hub_with_admin() -> TestHub {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    hub.state.auth().seed_admin_user("demo", PASSWORD).unwrap();
    hub
}

/// Signs in as the page does, and returns the cookie as the browser sends it back.
async fn sign_in(hub: &TestHub) -> String {
    let own = format!("http://{}", hub.addr);
    let from_page = [
        ("x-labtether-browser", "1"),
        ("origin", own.as_str()),
        ("sec-fetch-site", "same-origin"),
    ];
    let who = json!({"username": "demo", "password": PASSWORD});
    let answer = send(
        hub.addr,
        "POST",
        "/api/v2/auth/login",
        &from_page,
        Some(who),
    )
    .await;
    assert_eq!(answer.status, 200);
    let body: Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(body["username"], "demo");
    assert!(body.get("token").is_none(), "a script could read the token");
    let cookie = header(&answer, "set-cookie");
    for needed in ["__Host-", "Secure", "HttpOnly", "SameSite=Strict", "Path=/"] {
        assert!(cookie.contains(needed), "{needed} is missing");
    }
    cookie.split(';').next().unwrap().to_owned()
}

/// Risk: a script in the page reads the session, a program that signs in stops getting its
/// token, a reload asks for the password again, or a cookie still works after the person signed
/// out.
#[tokio::test]
async fn a_browser_gets_a_cookie_and_a_program_gets_a_token() {
    let hub = hub_with_admin().await;
    let cookie = sign_in(&hub).await;
    let own = format!("http://{}", hub.addr);
    let page = [
        ("cookie", cookie.as_str()),
        ("origin", own.as_str()),
        ("sec-fetch-site", "same-origin"),
    ];
    assert_eq!(
        send(hub.addr, "GET", "/api/v2/nodes", &page, None)
            .await
            .status,
        200
    );

    let who_is_here = || async {
        let answer = send(hub.addr, "GET", "/api/v2/auth/start", &page, None).await;
        serde_json::from_slice::<Value>(&answer.body).unwrap()
    };
    let signed_in = json!({"account_exists": true, "username": "demo"});
    assert_eq!(who_is_here().await, signed_in);

    let out = send(hub.addr, "POST", "/api/v2/auth/logout", &page, None).await;
    assert_eq!(out.status, 200);
    assert!(header(&out, "set-cookie").contains("Max-Age=0"));
    assert_eq!(
        send(hub.addr, "GET", "/api/v2/nodes", &page, None)
            .await
            .status,
        401
    );
    assert_eq!(who_is_here().await, json!({"account_exists": true}));

    let who = json!({"username": "demo", "password": PASSWORD});
    let program = send(hub.addr, "POST", "/api/v2/auth/login", &[], Some(who)).await;
    let body: Value = serde_json::from_slice(&program.body).unwrap();
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty())
    );
    assert_eq!(header(&program, "set-cookie"), "");
}

/// Risk: another website that a signed-in person visits changes something on the Hub, or signs
/// the person in to a foreign account.
#[tokio::test]
async fn another_website_cannot_use_the_session() {
    let hub = hub_with_admin().await;
    let cookie = sign_in(&hub).await;
    let own = format!("http://{}", hub.addr);
    let group = |headers: Vec<(&'static str, String)>, name: &'static str| {
        let (address, cookie) = (hub.addr, cookie.clone());
        async move {
            let mut all = vec![("cookie", cookie.as_str())];
            all.extend(headers.iter().map(|(name, value)| (*name, value.as_str())));
            let body = json!({"name": name, "description": "", "asset_ids": []});
            send(address, "POST", "/api/v2/groups", &all, Some(body))
                .await
                .status
        }
    };
    for elsewhere in [
        vec![("sec-fetch-site", "cross-site".to_owned())],
        vec![("sec-fetch-site", "same-site".to_owned())],
        vec![("sec-fetch-site", "none".to_owned())],
        vec![("origin", "https://example.com".to_owned())],
        vec![("origin", "null".to_owned())],
        vec![("origin", format!("https://{}", hub.addr))],
        vec![
            ("origin", own.clone()),
            ("sec-fetch-site", "cross-site".to_owned()),
        ],
        vec![("sec-fetch-site", "same-origin".to_owned())],
        vec![],
    ] {
        assert_eq!(group(elsewhere, "Refused").await, 403);
    }
    let from_page = vec![("origin", own.clone())];
    assert!((200..300).contains(&group(from_page, "Storage").await));

    let read = [
        ("cookie", cookie.as_str()),
        ("sec-fetch-site", "cross-site"),
    ];
    assert_eq!(
        send(hub.addr, "GET", "/api/v2/nodes", &read, None)
            .await
            .status,
        403
    );
    let forced = [
        ("x-labtether-browser", "1"),
        ("origin", "https://example.com"),
    ];
    let who = json!({"username": "demo", "password": PASSWORD});
    let answer = send(hub.addr, "POST", "/api/v2/auth/login", &forced, Some(who)).await;
    assert_eq!(answer.status, 403);
}

/// Risk: a page of another website opens a WebSocket with the session and reads the events or
/// types into a terminal. Browsers do not stop that by themselves.
#[tokio::test]
async fn a_websocket_with_the_cookie_needs_the_origin_of_the_hub() {
    let hub = hub_with_admin().await;
    let cookie = sign_in(&hub).await;
    let open = |origin: Option<String>| {
        let (address, cookie) = (hub.addr, cookie.clone());
        async move {
            let uri = format!("ws://{address}/api/v2/events/ws").parse().unwrap();
            let mut request = ClientRequestBuilder::new(uri).with_header("Cookie", cookie);
            if let Some(origin) = origin {
                request = request.with_header("Origin", origin);
            }
            let stream = TcpStream::connect(address).await.unwrap();
            match tokio_tungstenite::client_async(request, stream).await {
                Ok(_) => 101,
                Err(WsError::Http(answer)) => answer.status().as_u16(),
                Err(error) => panic!("{error}"),
            }
        }
    };
    assert_eq!(open(Some("https://example.com".to_owned())).await, 403);
    assert_eq!(open(None).await, 403);
    assert_eq!(open(Some(format!("http://{}", hub.addr))).await, 101);
}

/// Risk: a browser sends the password without encryption, because the Hub runs without TLS and
/// a person opened it by its name. A header that anybody can write must not hide that, and a
/// proxy that handles HTTPS must still work.
#[tokio::test]
async fn without_tls_only_this_computer_or_the_known_proxy_signs_in() {
    let hub = hub_with_admin().await;
    let proxied = known_as(
        crate::router(hub.state.clone()),
        Some("https://Hub.example.test:443/"),
    );
    let behind_proxy = serve(proxied).await;
    let sign_in = |address: SocketAddr, host: &'static str, origin: &'static str| async move {
        let headers = [
            ("host", host),
            ("origin", origin),
            ("x-labtether-browser", "1"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "hub.example.test"),
        ];
        let who = json!({"username": "demo", "password": PASSWORD});
        send(address, "POST", "/api/v2/auth/login", &headers, Some(who))
            .await
            .status
    };
    let (name, plain) = ("hub.example.test", "http://hub.example.test");
    let encrypted = "https://hub.example.test";
    assert_eq!(sign_in(hub.addr, name, plain).await, 400);
    assert_eq!(sign_in(hub.addr, name, encrypted).await, 403);
    let own_name = "localhost:8080";
    assert_eq!(
        sign_in(hub.addr, own_name, "http://localhost:8080").await,
        200
    );

    assert_eq!(sign_in(behind_proxy, own_name, encrypted).await, 200);
    assert_eq!(sign_in(behind_proxy, name, plain).await, 400);
    assert_eq!(
        sign_in(behind_proxy, name, "https://example.com").await,
        403
    );
}

async fn serve(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    address
}

/// Risk: programs that ask what runs at the address get HTML instead of the answer they know,
/// a reload on a page gives an error, or the page may run foreign scripts or sit in a frame.
#[tokio::test]
async fn a_browser_gets_the_pages_and_a_program_the_api() {
    // Pre-compressed Brotli payloads for `"small page"` and `"small script"`.
    const BR_PAGE: &[u8] = &[
        0x1f, 0x09, 0x00, 0xf8, 0x25, 0x40, 0x6a, 0x10, 0x45, 0x2a, 0x83, 0x1c, 0x18,
    ];
    const BR_SCRIPT: &[u8] = &[
        0x1f, 0x0b, 0x00, 0xf8, 0x25, 0x40, 0x6a, 0x90, 0x46, 0x2a, 0x03, 0x91, 0x18, 0x09,
    ];
    static FILES: [WebFile; 2] = [
        WebFile {
            path: "/index.html",
            brotli: BR_PAGE,
        },
        WebFile {
            path: "/assets/app-0123456789abcdef.js",
            brotli: BR_SCRIPT,
        },
    ];
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let pages = WebApp { files: &FILES };
    let address = serve(pages.in_front_of(crate::router(hub.state.clone()))).await;

    let browser = [
        ("accept", "text/html,*/*;q=0.8"),
        ("accept-encoding", "gzip, br"),
    ];
    for path in ["/", "/devices", "/devices/nas01"] {
        let page = send(address, "GET", path, &browser, None).await;
        assert_eq!((page.status, page.body.as_slice()), (200, BR_PAGE));
        assert_eq!(header(&page, "cache-control"), "no-cache");
        let policy = header(&page, "content-security-policy");
        assert!(policy.contains("frame-ancestors 'none'") && !policy.contains("unsafe-inline"));
    }
    // A client without Brotli receives the decompressed plain body on the fly.
    let plain_client = [("accept", "text/html"), ("accept-encoding", "gzip")];
    let plain = send(address, "GET", "/", &plain_client, None).await;
    assert_eq!(
        (plain.status, plain.body.as_slice()),
        (200, &b"small page"[..])
    );
    assert_eq!(header(&plain, "content-encoding"), "");
    let script = "/assets/app-0123456789abcdef.js";
    let script = send(address, "GET", script, &browser, None).await;
    assert_eq!(header(&script, "content-encoding"), "br");
    assert!(header(&script, "cache-control").contains("immutable"));
    let old = send(address, "GET", "/assets/app-old.js", &browser, None).await;
    assert_eq!(old.status, 404);

    let identity = send(address, "GET", "/", &[("accept", "*/*")], None).await;
    let identity: Value = serde_json::from_slice(&identity.body).unwrap();
    assert_eq!(identity["service"], "labtether-hub");
    let refused = send(address, "GET", "/api/v2/nodes", &browser, None).await;
    assert_eq!(refused.status, 401);
    assert_eq!(header(&refused, "x-content-type-options"), "nosniff");
}
