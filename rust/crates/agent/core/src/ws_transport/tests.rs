//! Tests for PQ WebSocket agent transport.

use labtether_pq_crypto::pq_server_config;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::ProtocolVersion;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use super::{AgentCommandReply as R, AgentWsFrame as F, WsTransportError as E, *};

const TOK: &str = "tok-secret-example-value";

fn cfg(url: &str, ca_pem: Option<String>, strict_pq: bool) -> WsTransportConfig {
    WsTransportConfig {
        url: url.into(),
        agent_token: TOK.into(),
        asset_id: "node-1".into(),
        hostname: "lab-host-01".into(),
        platform: "linux".into(),
        capabilities: vec!["power".into()],
        ca_pem,
        strict_pq,
        connect_timeout: Duration::from_secs(5),
    }
}

fn ok_reply(exit_code: Option<i64>) -> R {
    R {
        status: "ok".into(),
        output: "up".into(),
        exit_code,
    }
}

fn test_pki() -> (String, TlsAcceptor) {
    let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(p, KeyPair::generate().unwrap()).unwrap();
    let sk = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["localhost".into(), "127.0.0.1".into()]).unwrap();
    let cert = leaf.signed_by(&sk, &ca).unwrap();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(sk.serialize_der()));
    let srv = pq_server_config(vec![cert.der().clone()], key, true).unwrap();
    (ca.pem(), TlsAcceptor::from(Arc::new(srv)))
}

async fn mock_hub<S: AsyncRead + AsyncWrite + Unpin>(stream: S, want_hb: bool) {
    let cb = |r: &Request, resp: Response| {
        let auth = r
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok());
        assert_eq!(auth, Some("Bearer tok-secret-example-value"));
        Ok(resp)
    };
    let mut ws = tokio_tungstenite::accept_hdr_async(stream, cb)
        .await
        .unwrap();
    let reg = recv_ws(&mut ws).await.unwrap();
    let Some(F::Register {
        asset_id,
        platform,
        capabilities,
    }) = reg
    else {
        panic!("no reg")
    };
    // Risk: the Hub offers restart only to a device that registers "power".
    assert_eq!(capabilities, ["power"]);
    assert_eq!((asset_id.as_str(), platform.as_str()), ("node-1", "linux"));
    let ok_reg = F::Registered {
        asset_id,
        session_id: 42,
        features: Vec::new(),
    };
    send_ws(&mut ws, &ok_reg).await.unwrap();
    let cmd = F::Command {
        request_id: "r7".into(),
        command: CommandRequestData {
            command: "uptime".into(),
            ..Default::default()
        },
    };
    send_ws(&mut ws, &cmd).await.unwrap();
    let want = F::Reply {
        request_id: "r7".into(),
        reply: ok_reply(Some(0)),
    };
    assert_eq!(recv_ws(&mut ws).await.unwrap(), Some(want));
    if want_hb {
        let hb = recv_ws(&mut ws).await.unwrap();
        assert!(matches!(hb, Some(F::Heartbeat { data }) if data.asset_id == "node-1"));
    }
}

async fn run_case(secure: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (ca_pem, acceptor) = secure.then(test_pki).unzip();
    let srv = tokio::spawn(async move {
        let tcp = listener.accept().await.unwrap().0;
        let Some(acc) = acceptor else {
            return mock_hub(tcp, true).await;
        };
        let tls = acc.accept(tcp).await.unwrap();
        let c = tls.get_ref().1;
        let kx = c.negotiated_key_exchange_group().map(|g| g.name());
        assert_eq!(c.protocol_version(), Some(ProtocolVersion::TLSv1_3));
        assert_eq!(kx, Some(NamedGroup::X25519MLKEM768));
        mock_hub(tls, false).await;
    });
    let url = format!("{}://{addr}/ws", if secure { "wss" } else { "ws" });
    let expect_kx = secure.then_some(NamedGroup::X25519MLKEM768);
    let mut s = connect_and_register(&cfg(&url, ca_pem, secure))
        .await
        .unwrap();
    assert_eq!(
        (s.asset_id(), s.session_id(), s.negotiated_kx()),
        ("node-1", 42, expect_kx)
    );
    let Some(F::Command {
        request_id,
        command,
    }) = s.recv_frame().await.unwrap()
    else {
        panic!("expected command")
    };
    assert_eq!(command.command, "uptime");
    s.send_reply(request_id, ok_reply(Some(0))).await.unwrap();
    if !secure {
        let hb = HeartbeatData {
            asset_id: "node-1".into(),
            ..Default::default()
        };
        s.send_heartbeat(hb).await.unwrap();
    }
    s.close().await.unwrap();
    srv.await.unwrap();
}

/// Risk: logging `WsTransportConfig` with `{:?}` could leak the bearer token.
#[test]
fn debug_redacts_agent_token() {
    let out = format!("{:?}", cfg("wss://hub.example.com/ws", None, true));
    assert!(!out.contains(TOK) && out.contains("[redacted]"));
}

/// Risk: broken backoff could hammer an offline Hub or exceed the 30 s cap.
#[test]
fn backoff_caps_at_thirty_seconds_and_resets() {
    let mut b = ReconnectBackoff::new();
    let got: Vec<_> = (0..7).map(|_| b.next_delay().as_secs()).collect();
    assert_eq!(got, [1, 2, 4, 8, 16, 30, 30]);
    b.reset();
    assert_eq!(b.next_delay(), Duration::from_secs(1));
}

/// Risk: non-WebSocket schemes or URL-embedded credentials could misroute or leak tokens.
#[tokio::test]
async fn rejects_invalid_and_non_ws_schemes() {
    for bad in ["http://h/ws", "https://h/ws", "ftp://h/ws"] {
        let err = connect_and_register(&cfg(bad, None, true)).await.err();
        assert!(matches!(err, Some(E::InvalidScheme(_))), "{bad}: {err:?}");
    }
    for bad in ["h/ws", "ws://u:p@127.0.0.1/ws"] {
        let err = connect_and_register(&cfg(bad, None, true)).await.err();
        assert!(matches!(err, Some(E::InvalidUrl(_))), "{bad}: {err:?}");
    }
}

/// Risk: frame tag or field drift breaks interop with `hub-server`'s `BrokerFrame`.
#[test]
fn wire_format_matches_broker_frame_tags() {
    let f = F::Reply {
        request_id: "r1".into(),
        reply: ok_reply(None),
    };
    let v = serde_json::to_value(&f).unwrap();
    assert_eq!(v["kind"], "reply");
    assert!(v["reply"].get("exit_code").is_none());
    assert_eq!(serde_json::from_value::<F>(v).unwrap(), f);
}

/// Risk: plain loopback registration, bearer auth, command/reply, or heartbeat could drift.
#[tokio::test]
async fn loopback_ws_register_command_and_reply_roundtrip() {
    run_case(false).await;
}

/// Risk: `wss://` strict PQ mode could downgrade below TLS 1.3 or away from `X25519MLKEM768`.
#[tokio::test]
async fn loopback_wss_strict_pq_register_command_and_reply_roundtrip() {
    run_case(true).await;
}
