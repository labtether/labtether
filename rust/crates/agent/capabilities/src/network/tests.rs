//! `network.action` tests: netplan snapshot/apply/rollback, connectivity
//! verification rollback, `nmcli` active-connection snapshot/rollback, and
//! backup/restore file/symlink preservation and path traversal refusal.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;

use labtether_protocol::NetworkActionData;

use super::actions::{NetplanHooks, NetworkActionManager};
use super::backup::{backup_netplan_dir, restore_netplan_dir};
use super::runtime::parse_default_route_gateway;
use crate::tests::fakebin::{FakeBin, serial};

fn req(action: &str, method: &str, connection: &str, verify_target: &str) -> NetworkActionData {
    NetworkActionData {
        request_id: "net-1".into(),
        action: action.into(),
        method: method.into(),
        connection: connection.into(),
        verify_target: verify_target.into(),
    }
}

// Faults: backup drops symlinks or permissions, or restore allows a backup
// reference outside the temp directory.
#[test]
fn netplan_backup_and_restore_preserve_entries_and_reject_traversal() {
    let bin = FakeBin::new();
    let cfg_dir = bin.dir.join("etc-netplan");
    let tmp_root = bin.dir.join("tmp");
    fs::create_dir_all(cfg_dir.join("nested")).unwrap();
    fs::create_dir_all(&tmp_root).unwrap();
    let yaml = cfg_dir.join("50-test.yaml");
    fs::write(&yaml, "network: {version: 2}\n").unwrap();
    fs::set_permissions(&yaml, fs::Permissions::from_mode(0o600)).unwrap();
    symlink("50-test.yaml", cfg_dir.join("linked.yaml")).unwrap();

    let backup_ref = backup_netplan_dir(&cfg_dir, &tmp_root).unwrap();
    fs::write(&yaml, "broken\n").unwrap();
    fs::remove_file(cfg_dir.join("linked.yaml")).unwrap();

    // Outside temp root must fail closed.
    assert!(restore_netplan_dir("/etc", &tmp_root, &cfg_dir).is_err());
    assert!(
        restore_netplan_dir(
            &format!("{}/../escape", tmp_root.display()),
            &tmp_root,
            &cfg_dir
        )
        .is_err()
    );

    restore_netplan_dir(&backup_ref, &tmp_root, &cfg_dir).unwrap();
    assert_eq!(
        fs::read_to_string(&yaml).unwrap(),
        "network: {version: 2}\n"
    );
    assert_eq!(
        fs::metadata(&yaml).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::read_link(cfg_dir.join("linked.yaml"))
            .unwrap()
            .to_string_lossy(),
        "50-test.yaml"
    );
}

// Faults: `apply` succeeds without a prior snapshot, fails to roll back when
// connectivity verification fails, or omits rollback metadata.
#[test]
fn netplan_snapshot_apply_verify_and_automatic_rollback() {
    let _serial = serial();
    let bin = FakeBin::new();
    let cfg_dir = bin.dir.join("netplan-cfg");
    let tmp_root = bin.dir.join("tmp");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&tmp_root).unwrap();
    fs::write(cfg_dir.join("01.yaml"), "original\n").unwrap();

    bin.program("netplan", "echo \"netplan:$*\"");
    bin.program("ip", "echo 'default via 192.0.2.1 dev eth0'");
    bin.program("ping", "echo \"ping:$*\"");

    let cfg_b = cfg_dir.clone();
    let tmp_b = tmp_root.clone();
    let cfg_r = cfg_dir.clone();
    let tmp_r = tmp_root.clone();
    let hooks = NetplanHooks {
        backup: Box::new(move || backup_netplan_dir(&cfg_b, &tmp_b)),
        restore: Box::new(move |r| restore_netplan_dir(r, &tmp_r, &cfg_r)),
    };
    let manager = NetworkActionManager::new(Arc::new(bin.policy(&[])), hooks);

    // Apply without snapshot fails closed.
    let refused = manager.handle(req("apply", "netplan", "", ""));
    assert!(!refused.ok);
    assert!(refused.error.contains("no pre-change netplan snapshot"));

    // Snapshot, edit, apply, verify succeeds and pings default gateway.
    let snap = manager.handle(req("snapshot", "netplan", "", ""));
    assert!(snap.ok, "{}", snap.error);
    assert!(!snap.rollback_reference.is_empty());
    fs::write(cfg_dir.join("01.yaml"), "updated\n").unwrap();
    let applied = manager.handle(req("apply", "auto", "", ""));
    assert!(applied.ok, "{}", applied.error);
    assert_eq!(applied.rollback_reference, snap.rollback_reference);
    assert_eq!(bin.calls("ping").unwrap(), ["-c 1 -W 2 192.0.2.1"]);

    // Failing ping triggers automatic rollback restoring original config.
    let snap2 = manager.handle(req("snapshot", "netplan", "", ""));
    assert!(snap2.ok);
    fs::write(cfg_dir.join("01.yaml"), "bad-edit\n").unwrap();
    bin.program("ping", "echo 'unreachable'; exit 1");
    let failed = manager.handle(req("apply", "netplan", "", "192.0.2.55"));
    assert!(!failed.ok);
    assert!(failed.rollback_attempted);
    assert!(failed.rollback_succeeded);
    assert!(
        failed.error.contains("rollback applied"),
        "{}",
        failed.error
    );
    assert_eq!(
        fs::read_to_string(cfg_dir.join("01.yaml")).unwrap(),
        "updated\n"
    );
}

// Faults: `nmcli` does not snapshot active connections, passes wrong args, or
// fails to re-activate saved connections on rollback.
#[test]
fn nmcli_apply_and_rollback_follow_go() {
    let _serial = serial();
    let bin = FakeBin::new();
    bin.program(
        "nmcli",
        "if [ \"$1\" = \"-t\" ]; then printf 'eth0\\neth0\\nwg0\\n'; else echo \"nmcli:$*\"; fi",
    );
    bin.program("ip", "echo 'default via 192.0.2.1 dev eth0'");
    bin.program("ping", "echo 'down'; exit 1");

    let manager = NetworkActionManager::new(Arc::new(bin.policy(&[])), NetplanHooks::default());
    let failed = manager.handle(req("apply", "nmcli", "eth0", ""));
    assert!(!failed.ok);
    assert!(failed.rollback_attempted);
    assert!(failed.rollback_succeeded);
    assert_eq!(
        failed.rollback_output,
        "nmcli:connection up eth0\nnmcli:connection up wg0"
    );
    assert_eq!(
        parse_default_route_gateway("default via 192.0.2.1 dev eth0"),
        "192.0.2.1"
    );
}
