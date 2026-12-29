use super::*;

fn status() -> Status {
    StatusFile::new(
        PathBuf::new(),
        "nas01",
        "wss://hub.example.test:8443/api/v2/agents/ws",
    )
    .status
}

fn at(unix: i64) -> LocalClock {
    LocalClock::utc(unix)
}

/// Risk: `status` and the installer say "connected" for an agent that
/// lost its Hub, was killed, or never got through.
#[test]
fn only_a_live_connection_counts_as_connected() {
    let start = 1_797_948_300; // 14:05 UTC
    let mut status = status();
    status.updated_unix = start;
    assert!(status.apply(
        V3LinkEvent::Failed("No answer from hub.example.test:8443.".to_owned()),
        start,
    ));
    // Identical repeated failure does not need another disk write.
    assert!(!status.apply(
        V3LinkEvent::Failed("No answer from hub.example.test:8443.".to_owned()),
        start + 30,
    ));
    assert!(!status.is_connected(start, Liveness::Unknown));
    assert_eq!(
        status.describe(&at(start), Liveness::Unknown),
        "Device  nas01\nHub     https://hub.example.test:8443\nStatus  Not connected\n\
         Error   No answer from hub.example.test:8443.\n"
    );

    assert!(status.apply(V3LinkEvent::Connected, start));
    assert!(status.is_connected(start + 30, Liveness::Unknown));
    assert!(
        status
            .describe(&at(start + 30), Liveness::Unknown)
            .ends_with("Status  Connected since 14:05\n")
    );
    // Lock proves the agent is live even hours after the last write.
    assert!(status.is_connected(start + 86_400, Liveness::Locked));
    // Unlocked lock file detects an immediate crash without waiting for STALE_SECONDS.
    assert!(!status.is_connected(start + 1, Liveness::Unlocked));
    // Fallback without lock file: stale after STALE_SECONDS.
    assert!(!status.is_connected(start + STALE_SECONDS + 1, Liveness::Unknown));
    assert!(
        status
            .describe(&at(start + 86_400), Liveness::Unknown)
            .contains("The agent stopped at 2026-12-22 14:05")
    );

    let refused = V3LinkEvent::Refused {
        message: "nas01 is already connected to this hub. Revoke it there first.".to_owned(),
        known_device: true,
    };
    assert!(status.apply(refused, start + 30));
    assert_eq!(
        status.refusal(),
        "nas01 is already connected to this hub. Revoke it there first, then run this again.\n"
    );

    assert!(status.apply(V3LinkEvent::Disconnected, start + 60));
    assert!(!status.is_connected(start + 60, Liveness::Locked));
    assert!(
        status
            .describe(&at(start + 60), Liveness::Locked)
            .contains("Offline since 14:06")
    );
}

/// Risk: lock-based liveness either fails to recognize a live idle agent or
/// fails to detect an abrupt crash after dropping the lock file.
#[tokio::test]
async fn status_lock_tracks_liveness_without_periodic_writes() {
    let dir = std::env::temp_dir().join(format!("lt-v3-status-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("agent-status.json");

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let follower = StatusFile::new(
        path.clone(),
        "nas01",
        "wss://hub.example.test:8443/api/v2/agents/ws",
    );
    let task = tokio::spawn(follower.follow(rx));

    tx.send(V3LinkEvent::Connected).unwrap();
    // Wait briefly for the initial write + connected event to land on disk.
    for _ in 0..50 {
        if is_connected(&path).is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(is_connected(&path).is_ok());
    assert_eq!(probe_liveness(&path), Liveness::Locked);

    // Even if `updated_unix` is hours old, the held lock keeps status live.
    let (mut saved, liveness) = read(&path).unwrap().unwrap();
    assert_eq!(liveness, Liveness::Locked);
    saved.updated_unix -= 86_400;
    assert!(saved.is_connected(now_unix(), liveness));

    // Clean stop writes State::Stopped and releases the lock.
    drop(tx);
    task.await.unwrap();
    assert!(is_connected(&path).is_err());
    assert_eq!(probe_liveness(&path), Liveness::Unlocked);

    // Simulated SIGKILL: status file still says Connected, lock file exists unlocked.
    saved.state = State::Connected;
    saved.updated_unix = now_unix();
    let bytes = serde_json::to_vec(&saved).unwrap();
    std::fs::write(&path, bytes).unwrap();
    assert!(is_connected(&path).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}
