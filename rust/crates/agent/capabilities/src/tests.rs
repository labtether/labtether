//! Page replies: request in, reply out, error reply, Go's sort and limit.
//! Each test names the fault it catches. Values are made up.

use std::io;

use labtether_agent_config::{Environment, HostFacts, Settings, load};
use labtether_agent_platform::interfaces::InterfaceRow;
#[cfg(target_os = "linux")]
use labtether_agent_platform::mounts::MountListError;
use labtether_agent_platform::mounts::{MountList, MountUsage};
#[cfg(target_os = "linux")]
use labtether_agent_platform::processes::ProcessRow;
#[cfg(target_os = "linux")]
use labtether_protocol::ProcessListData;
use labtether_protocol::{DiskListData, Message, NetworkListData};
use serde_json::{Value, json};

#[cfg(target_os = "linux")]
use crate::processes;
use crate::{Commands, disks, network};

#[cfg(target_os = "linux")]
mod connectors;
#[cfg(target_os = "linux")]
pub(crate) mod fakebin;
#[cfg(target_os = "linux")]
mod log_stream;
#[cfg(target_os = "linux")]
mod logs;
#[cfg(target_os = "linux")]
mod power;
#[cfg(target_os = "linux")]
mod process_kill;
#[cfg(target_os = "linux")]
mod process_stop;
#[cfg(target_os = "linux")]
mod remote_command;
#[cfg(target_os = "linux")]
mod services;
#[cfg(target_os = "linux")]
mod tailscale;
#[cfg(target_os = "linux")]
mod wol;

/// The command rules over the test machine's usual `PATH`.
#[cfg(target_os = "linux")]
pub(crate) fn commands() -> Commands {
    let env = Environment::from_pairs([("PATH", "/usr/local/bin:/usr/bin:/bin")]);
    let policy = labtether_agent_security::CommandPolicy::new(&settings().command_security, &env);
    Commands::new(policy)
}

/// Returns a short writable base directory for tests that bind Unix sockets
/// (`sun_path` max 107 bytes), falling back from `/tmp` to `/var/tmp` when
/// `/tmp` is full on a shared host.
#[cfg(target_os = "linux")]
pub(crate) fn short_temp_base() -> std::path::PathBuf {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static PROBE_SEQ: AtomicU64 = AtomicU64::new(0);
    let env_tmp = std::env::temp_dir();
    if env_tmp.as_os_str().len() <= 60 {
        return env_tmp;
    }
    let seq = PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
    for candidate in ["/tmp", "/var/tmp"] {
        let dir = Path::new(candidate);
        if !dir.is_dir() {
            continue;
        }
        let probe = dir.join(format!(".lt-probe-{}-{seq}", std::process::id()));
        let ok = std::fs::write(&probe, b"ok").is_ok();
        let _ = std::fs::remove_file(&probe);
        if ok {
            return PathBuf::from(candidate);
        }
    }
    env_tmp
}

/// Non-Linux builds start no program through `Commands`.
#[cfg(not(target_os = "linux"))]
pub(crate) fn commands() -> Commands {
    Commands::none()
}

pub(crate) fn settings() -> Settings {
    let dir = std::env::temp_dir().join("lt-capabilities-unused");
    let path = |name: &str| dir.join(name).display().to_string();
    let env = Environment::from_pairs([
        ("LABTETHER_TOKEN_FILE", path("agent-token")),
        ("LABTETHER_AGENT_SETTINGS_FILE", path("agent-config.json")),
        // Not the test host's Docker: `docker/tests` covers that page.
        ("LABTETHER_DOCKER_ENABLED", "false".to_owned()),
    ]);
    let host = HostFacts {
        hostname: "nas01".into(),
        version: "0.1.0".into(),
    };
    load(&env, &host).unwrap().settings
}

#[cfg(target_os = "linux")]
fn row(pid: i64, cpu: f64, mem: f64) -> ProcessRow {
    ProcessRow {
        pid,
        name: format!("p{pid}"),
        user: "root".into(),
        cpu_pct: cpu,
        mem_pct: mem,
        mem_rss: 1,
        command: format!("/usr/bin/p{pid}"),
    }
}

#[cfg(target_os = "linux")]
fn pids(reply: &labtether_protocol::ProcessListedData) -> Vec<i64> {
    reply.processes.iter().map(|p| p.pid).collect()
}

#[cfg(target_os = "linux")]
fn process_request(sort_by: &str, limit: i64) -> ProcessListData {
    ProcessListData {
        request_id: "r1".into(),
        sort_by: sort_by.into(),
        limit,
    }
}

// Fault: the default sort is not CPU, the sort is ascending, `memory` sorts
// by CPU, the default limit is not 25, a limit of 0 or below is used as
// given, or equal values are reordered (this port keeps PID order).
#[cfg(target_os = "linux")]
#[test]
fn process_reply_sorts_and_cuts_like_go() {
    let rows: Vec<ProcessRow> = (1..=30)
        .map(|pid| row(pid, f64::from(pid as i32 % 7), f64::from(30 - pid as i32)))
        .collect();
    let by_cpu = processes::answer(process_request("", 0), Ok(rows.clone()));
    assert_eq!(by_cpu.processes.len(), 25);
    assert_eq!(&pids(&by_cpu)[..6], [6, 13, 20, 27, 5, 12]);
    let by_memory = processes::answer(process_request("memory", 3), Ok(rows.clone()));
    assert_eq!(pids(&by_memory), [1, 2, 3]);
    let negative = processes::answer(process_request("name", -4), Ok(rows.clone()));
    assert_eq!(negative.processes.len(), 25);
    let all = processes::answer(process_request("cpu", 200), Ok(rows));
    assert_eq!(all.processes.len(), 30);
    assert_eq!(all.request_id, "r1");
    assert!(all.error.is_empty());
}

// Fault: a failed read gives no reply or a reply without the error text
// (the Hub shows it), or keeps partial rows.
#[test]
fn error_replies_carry_the_reason() {
    #[cfg(target_os = "linux")]
    {
        let failed = processes::answer(process_request("", 0), Err(io::Error::other("no /proc")));
        assert_eq!(
            (failed.processes.len(), failed.error.as_str()),
            (0, "no /proc")
        );
    }
    let request = NetworkListData {
        request_id: "n1".into(),
    };
    let failed = network::answer(request, Err(io::Error::other("netlink refused")));
    assert_eq!(
        (failed.interfaces.len(), failed.error.as_str()),
        (0, "netlink refused")
    );
    let request = DiskListData {
        request_id: "d1".into(),
    };
    #[cfg(target_os = "linux")]
    {
        let missing = MountListError::NoDfFallback(io::Error::from(io::ErrorKind::NotFound));
        let failed = disks::answer(request, Err(missing));
        assert!(failed.mounts.is_empty());
        assert!(failed.error.contains("no df fallback"), "{}", failed.error);
    }
    #[cfg(target_os = "macos")]
    {
        let missing = labtether_agent_platform::mounts::MountListError::MountTable(
            io::Error::from(io::ErrorKind::PermissionDenied),
        );
        let failed = disks::answer(request, Err(missing));
        assert!(failed.mounts.is_empty());
        assert!(failed.error.contains("mount table"), "{}", failed.error);
    }
}

// Fault: a field lands in the wrong reply field or unit (bytes, percent),
// or a mount whose `statfs` failed is listed.
#[test]
fn list_replies_carry_every_field() {
    let mount = MountUsage {
        device: "/dev/sda1".into(),
        mount_point: "/".into(),
        fs_type: "ext4".into(),
        total: 4_096_000,
        used: 2_662_400,
        available: 1_228_800,
        use_pct: 65.0,
    };
    let list = MountList {
        mounts: vec![mount],
        skipped: vec![("/gone".into(), io::Error::other("x"))],
    };
    let reply = disks::answer(
        DiskListData {
            request_id: "d1".into(),
        },
        Ok(list),
    );
    let json = serde_json::to_value(&reply).unwrap();
    assert_eq!(
        json,
        json!({"request_id": "d1", "mounts": [{"device": "/dev/sda1", "mount_point": "/", "fs_type": "ext4",
            "total": 4_096_000, "used": 2_662_400, "available": 1_228_800, "use_pct": 65.0}]})
    );
    let interface = InterfaceRow {
        name: "ens18".into(),
        state: "up",
        mac: "00:00:5e:00:53:0a".into(),
        mtu: 1500,
        ips: vec!["192.0.2.10/24".into()],
        rx_bytes: 1,
        tx_bytes: 2,
        rx_packets: 3,
        tx_packets: 4,
    };
    let reply = network::answer(
        NetworkListData {
            request_id: "n1".into(),
        },
        Ok(vec![interface]),
    );
    assert_eq!(
        serde_json::to_value(&reply).unwrap(),
        json!({"request_id": "n1", "interfaces": [{"name": "ens18", "state": "up", "mac": "00:00:5e:00:53:0a",
            "mtu": 1500, "ips": ["192.0.2.10/24"], "rx_bytes": 1, "tx_bytes": 2, "rx_packets": 3, "tx_packets": 4}]})
    );
}

// Fault: a page is wired to the wrong reply type, replies with the envelope
// ID, or answers a request that does not decode. Runs the real readers of
// the test machine.
#[test]
fn registered_handlers_reply_with_their_types() {
    // It starts the real tools; no fake script may be open for writing then.
    #[cfg(target_os = "linux")]
    let _serial = fakebin::serial();
    let features = crate::all(&settings(), &commands());
    for (request, reply) in [
        ("disk.list", "disk.listed"),
        ("network.list", "network.listed"),
        #[cfg(target_os = "linux")]
        ("process.list", "process.listed"),
        #[cfg(target_os = "linux")]
        ("service.list", "service.listed"),
        #[cfg(target_os = "linux")]
        ("users.list", "users.listed"),
        #[cfg(target_os = "linux")]
        ("cron.list", "cron.listed"),
    ] {
        let handler = features
            .handler(request)
            .unwrap_or_else(|| panic!("{request} has no handler"));
        let message: Message = serde_json::from_value(
            json!({"type": request, "id": "envelope", "data": {"request_id": "q7"}}),
        )
        .unwrap();
        let answer = handler(&message).unwrap_or_else(|| panic!("{request} gave no reply"));
        assert_eq!((answer.r#type.as_str(), answer.id.as_str()), (reply, "q7"));
        let data: Value = answer.decode().unwrap();
        assert_eq!(data["request_id"], "q7");
        // A user who is not root may not read /var/spool/cron/crontabs, so
        // cron.list can carry an error on a test machine; the others not.
        if request != "cron.list" {
            assert_eq!(data["error"], Value::Null, "{request}: {data}");
        }
        let bad: Message =
            serde_json::from_value(json!({"type": request, "data": {"request_id": 5}})).unwrap();
        assert!(handler(&bad).is_none(), "{request} answered a bad request");
    }
    // package.list answers every request (see packages/tests.rs); a good
    // one gets the real installed list of the test machine.
    #[cfg(target_os = "linux")]
    {
        let handler = features.handler("package.list").unwrap();
        let message: Message = serde_json::from_value(
            json!({"type": "package.list", "id": "q8", "data": {"request_id": "q8"}}),
        )
        .unwrap();
        let answer = handler(&message).unwrap();
        assert_eq!(
            (answer.r#type.as_str(), answer.id.as_str()),
            ("package.listed", "q8")
        );
        let data: Value = answer.decode().unwrap();
        assert_eq!(data["error"], Value::Null, "{data}");
        assert!(!data["packages"].as_array().unwrap().is_empty());
    }
}
