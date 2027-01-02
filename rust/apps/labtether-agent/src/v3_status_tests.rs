use std::path::Path;

use labtether_agent_platform::own_status::{
    FILE_SETTING, Liveness, STALE_SECONDS, ScreenSetting, liveness, lock_path, read,
};

use super::clock::LocalClock;
use super::command::{describe, is_live, refusal};
use super::*;

const WS_URL: &str = "wss://hub.example.test:8443/api/v2/agents/ws";

fn at(unix: i64) -> LocalClock {
    LocalClock::utc(unix)
}

fn env_of(path: &Path) -> Environment {
    Environment::from_pairs([(FILE_SETTING, path.display().to_string())])
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lt-status-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Risk: `status` and the installer say "connected" for an agent that
/// lost its Hub, was killed, or never got through.
#[test]
fn only_a_live_connection_counts_as_connected() {
    let start = 1_797_948_300; // 14:05 UTC
    let mut status = StatusFile::new(PathBuf::new(), "nas01", WS_URL, "3.0.0").status;
    status.updated_unix = start;
    let failed = V3LinkEvent::Failed("No answer from hub.example.test:8443.".to_owned());
    apply(&mut status, failed.clone(), start);
    let before = status.clone();
    apply(&mut status, failed, start + 30);
    assert_eq!(
        status, before,
        "the same failure again is not worth a write"
    );
    assert!(!is_live(&status, start, Liveness::Unknown));
    assert_eq!(
        describe(&status, &at(start), Liveness::Unknown),
        "Device  nas01\nHub     https://hub.example.test:8443\nStatus  Not connected\n\
         Error   No answer from hub.example.test:8443.\n"
    );

    apply(&mut status, V3LinkEvent::Connected, start);
    assert!(is_live(&status, start + 30, Liveness::Unknown));
    let text = describe(&status, &at(start + 30), Liveness::Unknown);
    assert!(text.ends_with("Status  Connected since 14:05\n"));
    // The lock proves that the agent lives, even hours after the last write.
    assert!(is_live(&status, start + 86_400, Liveness::Running));
    // A free lock shows a crash at once.
    assert!(!is_live(&status, start + 1, Liveness::Gone));
    assert!(!is_live(
        &status,
        start + STALE_SECONDS + 1,
        Liveness::Unknown
    ));
    let text = describe(&status, &at(start + 86_400), Liveness::Unknown);
    assert!(text.contains("The agent stopped at 2026-"), "{text}");

    let refused = V3LinkEvent::Refused {
        message: "nas01 is already connected to this hub. Revoke it there first.".to_owned(),
        known_device: true,
    };
    apply(&mut status, refused, start + 30);
    assert_eq!(
        refusal(&status),
        "nas01 is already connected to this hub. Revoke it there first, then run this again.\n"
    );

    apply(&mut status, V3LinkEvent::Disconnected, start + 60);
    assert!(!is_live(&status, start + 60, Liveness::Running));
    let text = describe(&status, &at(start + 60), Liveness::Running);
    assert!(text.contains("Offline since 14:06"));
}

/// Risk: the app opens an address that is not the Hub.
#[test]
fn the_hub_has_the_address_that_a_browser_opens() {
    assert_eq!(hub_address(WS_URL), "https://hub.example.test:8443");
    assert_eq!(
        hub_address("wss://example.test/lab/api/v2/agents/ws?x=1"),
        "https://example.test/lab"
    );
    assert_eq!(hub_address("ws://127.0.0.1:8080"), "http://127.0.0.1:8080");
}

async fn until(path: &Path, is_done: impl Fn(&OwnStatus) -> bool) -> OwnStatus {
    for _ in 0..200 {
        if let Ok(Some((status, _))) = read(path)
            && is_done(&status)
        {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the file did not change as it should");
}

/// Risk: the app shows an idle agent as gone or a killed one as running; or nobody at the
/// device sees that somebody looks at the screen.
#[tokio::test]
async fn the_file_follows_the_agent_and_its_lock_shows_that_it_lives() {
    let dir = folder("follow");
    let path = dir.join("agent-status.json");
    let env = env_of(&path);
    let (events, link) = tokio::sync::mpsc::unbounded_channel();
    let (look, screen) = watch::channel(Screen::default());
    let file = StatusFile::new(path.clone(), "nas01", WS_URL, "3.0.0");
    let task = tokio::spawn(file.follow(link, screen));

    events.send(V3LinkEvent::Connected).unwrap();
    until(&path, |status| status.link == Link::Connected).await;
    assert_eq!(is_connected(&env), Ok(()));
    assert_eq!(liveness(&path), Liveness::Running);
    look.send_modify(|screen| {
        screen.setting = ScreenSetting::Ask;
        screen.viewers = 1;
    });
    let mut saved = until(&path, |status| status.screen.viewers == 1).await;
    saved.updated_unix -= 86_400;
    assert!(is_live(&saved, now_unix(), Liveness::Running));

    drop(events);
    task.await.unwrap();
    assert!(is_connected(&env).is_err());
    assert_eq!(liveness(&path), Liveness::Gone);

    // Killed: the file still says connected.
    saved.link = Link::Connected;
    saved.updated_unix = now_unix();
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    assert!(is_connected(&env).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Risk: every account can open the lock. One that keeps it open would make the next agent look
/// gone, or a second agent would take the place of the one that runs.
#[tokio::test]
async fn a_reader_cannot_keep_the_lock_from_the_next_agent() {
    let dir = folder("lock");
    let path = dir.join("agent-status.json");
    drop(place::lock(&path).await.expect("the first agent"));
    let reader = std::fs::File::open(lock_path(&path)).unwrap();
    reader.try_lock_shared().unwrap();

    let held = place::lock(&path).await.expect("the next agent");
    assert_eq!(liveness(&path), Liveness::Running);
    assert!(place::lock(&path).await.is_none(), "one agent is enough");
    drop(held);
    assert_eq!(liveness(&path), Liveness::Gone);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Risk: somebody without rights puts a link or a folder of their own where the agent, which
/// runs as root, writes.
#[cfg(unix)]
#[test]
fn a_folder_that_others_can_change_is_refused() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    let dir = folder("place");
    let mode = |path: &Path| std::fs::symlink_metadata(path).unwrap().mode() & 0o777;
    let set = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    std::fs::create_dir_all(&dir).unwrap();
    let own = dir.join("own");
    place::open_to_readers(&own).unwrap();
    set(&own, 0o700);
    place::open_to_readers(&own).unwrap();
    assert_eq!(mode(&own), 0o755);

    set(&own, 0o777);
    assert!(place::open_to_readers(&own).is_err());
    set(&own, 0o755);
    let link = dir.join("link");
    symlink(&own, &link).unwrap();
    assert!(place::open_to_readers(&link).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
