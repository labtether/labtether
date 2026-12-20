//! SSH key management tests: OpenSSH key validation, atomic install/remove,
//! symlink/mode preservation, concurrent rewrites, record validation, and
//! bounded host public key reading.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;
use std::thread;

use data_encoding::BASE64;
use labtether_protocol::{Message, SSHKeyInstalledData};
use serde_json::json;

use super::files::{MAX_SSH_HOST_KEYS, load_record, read_ssh_host_keys};
use super::parse::{
    is_hub_ssh_key_line, marshal_authorized_key, parse_authorized_key, validate_authorized_key,
};
use super::{SshKeyStore, SshKeyTarget};
use crate::tests::fakebin::FakeBin;

fn ed25519_key(seed: u8) -> String {
    let mut blob = Vec::new();
    let kt = b"ssh-ed25519";
    blob.extend_from_slice(&(kt.len() as u32).to_be_bytes());
    blob.extend_from_slice(kt);
    blob.extend_from_slice(&32u32.to_be_bytes());
    blob.extend_from_slice(&[seed; 32]);
    format!("ssh-ed25519 {}", BASE64.encode(&blob))
}

fn msg(kind: &str, key: &str) -> Message {
    serde_json::from_value(json!({"type": kind, "data": {"public_key": key}})).unwrap()
}

// Faults: invalid keys, embedded newlines, truncated blobs, or mismatched key
// types pass validation, or valid keys with options are rejected.
#[test]
fn authorized_key_parser_validates_wire_format_and_options() {
    let key = ed25519_key(7);
    let with_comment = format!("{key} labtether-hub");
    assert_eq!(
        validate_authorized_key(&format!("  {with_comment}  ")).unwrap(),
        with_comment
    );
    assert!(is_hub_ssh_key_line(&with_comment));
    assert!(!is_hub_ssh_key_line(&key));

    let with_opts = format!(r#"from="192.0.2.10",no-pty {key} labtether-hub"#);
    let parsed = parse_authorized_key(&with_opts).unwrap();
    assert_eq!(parsed.options, [r#"from="192.0.2.10""#, "no-pty"]);
    assert_eq!(marshal_authorized_key(&parsed), key);
    assert!(!is_hub_ssh_key_line(&with_opts));

    for bad in [
        "",
        "   ",
        &format!("{key}\n{key}"),
        "ssh-ed25519 not-valid-base64!!!",
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA",
        "ssh-rsa AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "unknown-type AAAA",
    ] {
        assert!(
            validate_authorized_key(bad).is_err(),
            "accepted bad key {bad:?}"
        );
    }
}

// Faults: install/remove loses existing keys, breaks symlinks, fails to record
// or clean up `hub-ssh-key.json`, or drops lines under concurrent rewrites.
#[test]
fn install_remove_record_symlink_and_concurrency_match_go() {
    let tmp = FakeBin::new();
    let home = tmp.dir.join("home");
    let ssh_dir = home.join(".ssh");
    let host_dir = tmp.dir.join("etc-ssh");
    fs::create_dir_all(&ssh_dir).unwrap();
    fs::create_dir_all(&host_dir).unwrap();

    let host_pub = ed25519_key(99);
    fs::write(
        host_dir.join("ssh_host_ed25519_key.pub"),
        format!("{host_pub} root@nas01\n"),
    )
    .unwrap();

    // Symlinked authorized_keys must keep the symlink intact.
    let real_file = tmp.dir.join("real_authorized_keys");
    let user_key = format!("{} user@example.com", ed25519_key(1));
    let rotated_key = format!("{} labtether-hub", ed25519_key(2));
    let opts_key = format!(r#"from="192.0.2.10" {} labtether-hub"#, ed25519_key(3));
    fs::write(
        &real_file,
        format!("{user_key}\n{rotated_key}\n{opts_key}\n"),
    )
    .unwrap();
    fs::set_permissions(&real_file, fs::Permissions::from_mode(0o640)).unwrap();
    let auth_link = ssh_dir.join("authorized_keys");
    symlink(&real_file, &auth_link).unwrap();

    let record_path = tmp.dir.join("state").join("hub-ssh-key.json");
    let store = Arc::new(SshKeyStore::for_test(
        "nas01",
        Some(record_path.clone()),
        host_dir,
        SshKeyTarget {
            path: auth_link.clone(),
            ssh_user: "demo".into(),
            home_dir: home.to_string_lossy().into_owned(),
        },
    ));

    let hub_key = format!("{} labtether-hub", ed25519_key(10));
    let reply = store
        .handle_install(&msg("ssh_key.install", &hub_key))
        .unwrap();
    assert_eq!(
        (reply.r#type.as_str(), reply.id.as_str()),
        ("ssh_key.installed", "")
    );
    let data: SSHKeyInstalledData = reply.decode().unwrap();
    assert_eq!(data.username, "demo");
    assert_eq!(data.hostname, "nas01");
    assert_eq!(data.host_keys, [host_pub]);
    assert!(
        fs::symlink_metadata(&auth_link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::metadata(&real_file).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(load_record(&record_path).is_some());

    // Uninstall removes hub_key and rotated_key, keeping user_key and opts_key.
    let changed = store.remove_recorded_keys().unwrap();
    assert_eq!(changed, [auth_link]);
    assert!(!record_path.exists());
    let after = fs::read_to_string(&real_file).unwrap();
    assert_eq!(after.trim(), format!("{user_key}\n{opts_key}"));

    // Concurrent installs keep every key.
    let concurrent_path = tmp.dir.join("concurrent").join("authorized_keys");
    let handles: Vec<_> = (20u8..36u8)
        .map(|seed| {
            let store = Arc::clone(&store);
            let path = concurrent_path.clone();
            let key = format!("{} labtether-hub", ed25519_key(seed));
            thread::spawn(move || {
                store.install_key(&path, &key).unwrap();
                key
            })
        })
        .collect();
    let keys: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let content = fs::read_to_string(&concurrent_path).unwrap();
    for key in keys {
        assert!(
            content.contains(&key),
            "missing key after concurrent install"
        );
    }
}

// Faults: host key reader opens symlinks (which could point at private keys),
// keeps comments, includes unparseable lines, or exceeds the 8-key cap.
#[test]
fn read_ssh_host_keys_skips_symlinks_strips_comments_and_caps_at_eight() {
    let tmp = FakeBin::new();
    let dir = tmp.dir.join("ssh");
    fs::create_dir_all(&dir).unwrap();
    let k1 = ed25519_key(41);
    fs::write(
        dir.join("ssh_host_ed25519_key.pub"),
        format!("{k1} root@nas01\n"),
    )
    .unwrap();
    fs::write(dir.join("ssh_host_rsa_key.pub"), "not a key\n").unwrap();
    let priv_file = dir.join("ssh_host_ecdsa_key");
    fs::write(&priv_file, format!("{}\n", ed25519_key(42))).unwrap();
    symlink(&priv_file, dir.join("ssh_host_dsa_key.pub")).unwrap();

    assert_eq!(read_ssh_host_keys(&dir), [k1]);
    assert!(read_ssh_host_keys(&dir.join("missing")).is_empty());

    for i in 0..(MAX_SSH_HOST_KEYS + 3) {
        fs::write(
            dir.join(format!("ssh_host_extra{i:02}_key.pub")),
            format!("{}\n", ed25519_key(50 + i as u8)),
        )
        .unwrap();
    }
    assert_eq!(read_ssh_host_keys(&dir).len(), MAX_SSH_HOST_KEYS);
}
