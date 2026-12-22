//! The change from an enrollment token to the device's own credential.

use std::path::PathBuf;

use super::*;

const CREDENTIAL: &str = "ltd_example-credential";

struct Files {
    dir: PathBuf,
    token: PathBuf,
    credential: PathBuf,
}

impl Files {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lt-access-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let token = dir.join("agent-token");
        std::fs::write(&token, format!("{TEST_TOKEN}\n")).unwrap();
        Self {
            credential: dir.join("device-credential.json"),
            dir,
            token,
        }
    }

    fn access(&self) -> DeviceAccess {
        let token = std::fs::read_to_string(&self.token).unwrap_or_default();
        DeviceAccess::load(
            token.trim(),
            Some(self.token.clone()),
            self.credential.clone(),
            None,
        )
        .unwrap()
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn credential_frame() -> AgentWsFrame {
    AgentWsFrame::DeviceCredential {
        asset_id: "node-1".to_owned(),
        credential: Secret::new(CREDENTIAL),
    }
}

/// Risk: a device that joined with a one-time token cannot come back: the
/// credential was not saved, or the token was deleted before the Hub had
/// accepted the credential.
#[tokio::test]
async fn the_token_is_deleted_only_after_the_hub_accepted_the_credential() {
    let files = Files::new("swap");
    let old = set_aside_path(&files.credential);
    std::fs::write(&old, "{}").unwrap();
    let (listener, url, ca_pem, acceptor) = pq_listener().await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut cfg = test_config(url, Some(ca_pem), true, None);
    cfg.access = files.access();
    let (link, mut events) = mpsc::unbounded_channel();
    cfg.link = Some(link);

    let (token, credential) = (files.token.clone(), files.credential.clone());
    let server = tokio::spawn(async move {
        let mut first = accept_pq(&listener, &acceptor).await;
        register_session(&mut first, 1).await;
        send_frame(&mut first, &credential_frame()).await;
        let mut second = accept_secret(&listener, &acceptor, CREDENTIAL).await;
        // Saved, and the token is still there: this connection could fail.
        assert!(token.exists() && old.exists() && credential.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&credential).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        register_session(&mut second, 2).await;
        expect_heartbeat(&mut second).await;
        assert!(!token.exists() && !old.exists());
        shutdown_tx.send(true).unwrap();
        assert!(recv_frame(&mut second).await.is_none());
    });
    let stats = run_loop(cfg, shutdown_rx).await;
    server.await.unwrap();
    assert_eq!((stats.connections, stats.reconnect_errors), (2, 0));
    // The change is not a lost connection.
    assert_eq!(events.recv().await, Some(V3LinkEvent::Connected));
    assert_eq!(events.recv().await, Some(V3LinkEvent::Connected));
    // The next start needs no token.
    let next = files.access();
    assert_eq!(
        (next.secret(), next.asset_id()),
        (CREDENTIAL, Some("node-1"))
    );
}

/// Risk: a revoked device that was given a new token stays locked out because
/// it keeps sending the old credential, or it floods the Hub.
#[tokio::test]
async fn a_refused_credential_falls_back_to_the_token_and_then_waits() {
    let files = Files::new("refused");
    std::fs::write(
        &files.credential,
        format!(r#"{{"asset_id":"node-1","credential":"{CREDENTIAL}"}}"#),
    )
    .unwrap();
    let (listener, url, ca_pem, acceptor) = pq_listener().await;
    let (_tx, rx) = watch::channel(false);
    let mut cfg = test_config(url, Some(ca_pem), true, Some(2));
    cfg.access = files.access();
    let (link, mut events) = mpsc::unbounded_channel();
    cfg.link = Some(link);

    let server = tokio::spawn(async move {
        for (secret, code, message) in [
            (
                CREDENTIAL,
                "device_revoked",
                "Access for this device was revoked.",
            ),
            (
                TEST_TOKEN,
                "device_exists",
                "node-1 is already connected to this hub. Revoke it there first.",
            ),
        ] {
            let mut ws = accept_secret(&listener, &acceptor, secret).await;
            recv_frame(&mut ws).await;
            let error = AgentWsFrame::Error {
                code: Some(code.to_owned()),
                message: message.to_owned(),
            };
            send_frame(&mut ws, &error).await;
        }
    });
    run_loop(cfg, rx).await;
    server.await.unwrap();
    assert!(matches!(events.recv().await, Some(V3LinkEvent::Failed(_))));
    assert_eq!(
        events.recv().await,
        Some(V3LinkEvent::Refused {
            message: "node-1 is already connected to this hub. Revoke it there first.".to_owned(),
            known_device: true,
        })
    );
    assert!(files.token.exists() && files.credential.exists());
}

/// Risk: when the credential cannot be saved the device drops its working
/// connection, or the credential shows up in a log.
#[tokio::test]
async fn an_unsaved_credential_keeps_the_token_and_the_connection() {
    assert!(!format!("{:?}", credential_frame()).contains(CREDENTIAL));
    let files = Files::new("unsaved");
    let (listener, url, ca_pem, acceptor) = pq_listener().await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut cfg = test_config(url, Some(ca_pem), true, None);
    // The folder of the credential is a file.
    cfg.access = DeviceAccess::load(
        TEST_TOKEN,
        Some(files.token.clone()),
        files.token.join("device-credential.json"),
        None,
    )
    .unwrap();

    let server = tokio::spawn(async move {
        let mut ws = accept_pq(&listener, &acceptor).await;
        register_session(&mut ws, 1).await;
        expect_heartbeat(&mut ws).await;
        send_frame(&mut ws, &credential_frame()).await;
        let ping = AgentWsFrame::Command {
            request_id: "c".to_owned(),
            command: CommandRequestData::default(),
        };
        send_frame(&mut ws, &ping).await;
        assert!(matches!(
            recv_frame(&mut ws).await,
            Some(AgentWsFrame::Reply { .. })
        ));
        shutdown_tx.send(true).unwrap();
    });
    let stats = run_loop(cfg, shutdown_rx).await;
    server.await.unwrap();
    assert_eq!(stats.connections, 1);
    assert!(files.token.exists());
}
