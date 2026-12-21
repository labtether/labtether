//! Tests verifying SPKI pin length validation and shared Tokio runtime concurrency.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use labtether_mobile_ffi::{
    MobileError, MobileHubClient, MobilePqTransport, MobileV3Client, MobileV3Ops,
};

/// Risk: accepting truncated or oversized SPKI digests would silently fail TLS
/// or panic instead of returning an explicit error at construction time.
#[test]
fn with_spki_pin_rejects_wrong_lengths_and_accepts_32_bytes() {
    for bad in [vec![], vec![0u8; 31], vec![0u8; 33]] {
        assert!(matches!(
            MobileHubClient::with_spki_pin(
                "https://hub.example.test".into(),
                None,
                bad.clone(),
                true
            ),
            Err(MobileError::Network(_))
        ));
        assert!(matches!(
            MobileV3Client::with_spki_pin(
                "https://hub.example.test".into(),
                None,
                bad.clone(),
                true
            ),
            Err(MobileError::Network(_))
        ));
        assert!(matches!(
            MobileV3Ops::with_spki_pin("https://hub.example.test".into(), None, bad.clone(), true),
            Err(MobileError::Network(_))
        ));
        assert!(matches!(
            MobilePqTransport::with_spki_pin("https://hub.example.test".into(), None, bad, true),
            Err(MobileError::Network(_))
        ));
    }

    let valid_pin = vec![0xABu8; 32];
    assert!(
        MobileHubClient::with_spki_pin(
            "https://hub.example.test".into(),
            None,
            valid_pin.clone(),
            true
        )
        .is_ok()
    );
    assert!(
        MobileV3Client::with_spki_pin(
            "https://hub.example.test".into(),
            None,
            valid_pin.clone(),
            true
        )
        .is_ok()
    );
    assert!(
        MobileV3Ops::with_spki_pin(
            "https://hub.example.test".into(),
            None,
            valid_pin.clone(),
            true
        )
        .is_ok()
    );
    assert!(
        MobilePqTransport::with_spki_pin("https://hub.example.test".into(), None, valid_pin, true)
            .is_ok()
    );
}

/// Risk: a single-threaded or incorrectly shared runtime would deadlock or panic
/// when Swift dispatches concurrent FFI calls on `DispatchQueue.concurrent`.
#[test]
fn concurrent_calls_share_runtime_without_deadlock() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let server = thread::spawn(move || {
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            thread::spawn(move || {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = r#"{"status":"ok","version":"3.0.0"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            });
        }
    });

    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let hub = std::sync::Arc::new(
        MobileHubClient::new_with_strict_pq(base_url.clone(), None, true).expect("hub client"),
    );
    let raw =
        std::sync::Arc::new(MobilePqTransport::new(base_url, None, true).expect("raw transport"));

    let mut handles = Vec::new();
    for _ in 0..2 {
        let h = std::sync::Arc::clone(&hub);
        handles.push(thread::spawn(move || {
            let health = h.health_status().expect("health ok");
            assert_eq!(health.status, "ok");
        }));
        let r = std::sync::Arc::clone(&raw);
        handles.push(thread::spawn(move || {
            let resp = r
                .execute_raw("GET".into(), "/healthz".into(), Vec::new(), None, 4096)
                .expect("raw ok");
            assert_eq!(resp.status, 200);
        }));
    }
    for handle in handles {
        handle.join().expect("thread finished");
    }
    server.join().expect("server joined");
}
