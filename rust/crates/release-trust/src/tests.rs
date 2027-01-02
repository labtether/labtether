use std::fs;
use std::path::PathBuf;

use crate::release_files::{check_folder, make_manifest, program_name, sign_folder};
use crate::signing::ReleaseKey;
use crate::{
    AgentFile, AgentManifest, Kind, MANIFEST_NAME, SIGNATURE_NAME, SignatureFile, System,
    TrustError, TrustedKeys, is_newer, verify,
};

fn trust(keys: &[&ReleaseKey]) -> TrustedKeys {
    let lines: Vec<String> = keys.iter().map(|key| key.public().line()).collect();
    TrustedKeys::parse(&lines.join("\n")).unwrap()
}

fn manifest(version: &str) -> Vec<u8> {
    let file = AgentFile {
        kind: Kind::Agent,
        system: System::Linux,
        arch: "amd64".to_owned(),
        name: program_name(Kind::Agent, version, System::Linux, "amd64"),
        size: 5,
        sha256: "a".repeat(64),
    };
    AgentManifest::new(version, vec![file]).unwrap().to_json()
}

fn signed(manifest: &[u8], keys: &[&ReleaseKey]) -> Vec<u8> {
    let signatures = keys.iter().map(|key| key.sign(manifest).unwrap()).collect();
    serde_json::to_vec(&SignatureFile { signatures }).unwrap()
}

/// Risk: agents look for other names than the release and the installers have. The same names are
/// in scripts/ci/test_release_names.py.
#[test]
fn programs_have_the_names_of_the_release() {
    let name = |system, arch| program_name(Kind::Agent, "v3.0.1", system, arch);
    let helper = program_name(Kind::ScreenHelper, "v3.0.1", System::Windows, "amd64");
    assert_eq!(helper, "labtether-screen-helper-3.0.1-windows-amd64.exe");
    let app = |system, arch| program_name(Kind::App, "v3.0.1", system, arch);
    assert_eq!(
        [
            app(System::Linux, "arm64"),
            app(System::MacOs, "universal"),
            app(System::Windows, "amd64"),
        ],
        [
            "labtether-agent-app-3.0.1-linux-arm64",
            "labtether-agent-app-3.0.1-macos-universal.tar.gz",
            "labtether-agent-app-3.0.1-windows-amd64.exe",
        ]
    );
    assert_eq!(
        [
            name(System::Linux, "amd64"),
            name(System::Linux, "arm64"),
            name(System::MacOs, "universal"),
            name(System::Windows, "amd64"),
        ],
        [
            "labtether-agent-rs-3.0.1-linux-amd64",
            "labtether-agent-rs-3.0.1-linux-arm64",
            "labtether-agent-rs-3.0.1-macos-universal",
            "labtether-agent-rs-3.0.1-windows-amd64.exe",
        ]
    );
}

/// Risk: whoever controls the Hub or a proxy makes every device run their program.
#[test]
fn only_an_unchanged_release_signed_with_a_built_in_key_is_accepted() {
    let (key, other) = (
        ReleaseKey::generate().unwrap(),
        ReleaseKey::generate().unwrap(),
    );
    let trusted = trust(&[&key]);
    let list = manifest("3.0.1");
    let signature = signed(&list, &[&key]);
    let release = verify(&list, &signature, &trusted).unwrap();
    assert_eq!(release.manifest.version(), "3.0.1");

    let changed = manifest("9.9.9");
    let refused = |list: &[u8], signature: &[u8]| verify(list, signature, &trusted).unwrap_err();
    assert_eq!(refused(&changed, &signature), TrustError::BadSignature);
    let foreign = signed(&list, &[&other]);
    assert_eq!(refused(&list, &foreign), TrustError::NotSigned);
    assert_eq!(refused(&list, b"{}"), TrustError::BadSignature);

    // Another key's signature under the trusted key's name.
    let mut forged: SignatureFile = serde_json::from_slice(&foreign).unwrap();
    forged.signatures[0].key = key.public().id().to_owned();
    let forged_bytes = serde_json::to_vec(&forged).unwrap();
    assert_eq!(refused(&list, &forged_bytes), TrustError::BadSignature);

    // Breaking one of the two algorithms is not enough.
    let good: SignatureFile = serde_json::from_slice(&signature).unwrap();
    for keep_ed25519 in [true, false] {
        let mut half = good.clone();
        if keep_ed25519 {
            half.signatures[0].ml_dsa_65 = forged.signatures[0].ml_dsa_65.clone();
        } else {
            half.signatures[0].ed25519 = forged.signatures[0].ed25519.clone();
        }
        let half = serde_json::to_vec(&half).unwrap();
        assert_eq!(refused(&list, &half), TrustError::BadSignature);
    }
}

/// Risk: replacing a lost or stolen key locks every agent out, or the old key stays good.
#[test]
fn a_key_can_be_replaced_over_two_releases() {
    let (old, new) = (
        ReleaseKey::generate().unwrap(),
        ReleaseKey::generate().unwrap(),
    );
    let (first, second) = (manifest("3.1.0"), manifest("3.2.0"));
    let both = signed(&first, &[&old, &new]);
    assert!(verify(&first, &both, &trust(&[&old])).is_ok());
    assert!(verify(&first, &both, &trust(&[&old, &new])).is_ok());

    let only_new = signed(&second, &[&new]);
    assert!(verify(&second, &only_new, &trust(&[&old, &new])).is_ok());
    let stolen = signed(&second, &[&old]);
    assert!(verify(&second, &stolen, &trust(&[&new])).is_err());
}

/// Risk: a build without a key, or with a damaged one, accepts updates nobody checked.
#[test]
fn no_key_or_a_damaged_key_accepts_nothing() {
    let key = ReleaseKey::generate().unwrap();
    assert_eq!(TrustedKeys::parse("# none\n\n"), Err(TrustError::NoKey));
    let line = key.public().line();
    let half = &line[..line.len() - 8];
    assert_eq!(
        TrustedKeys::parse(&format!("{line}\n{half}")),
        Err(TrustError::DamagedKeys)
    );
    // The file in the repository is readable: it has no key yet, or good ones.
    let ours = TrustedKeys::parse(include_str!("../trusted-keys.txt"));
    assert_ne!(ours, Err(TrustError::DamagedKeys));
}

/// Risk: a device goes back to an old release with known holes, or an update never counts.
#[test]
fn versions_are_compared_as_releases() {
    for (offered, running) in [
        ("3.0.1", "3.0.0"),
        ("v3.0.10", "3.0.9"),
        ("3.0.0", "3.0.0-rc.1"),
        ("3.0.0-alpha.10", "v3.0.0-alpha.9"),
    ] {
        assert!(is_newer(offered, running), "{offered} {running}");
        assert!(!is_newer(running, offered), "{running} {offered}");
    }
    for (offered, running) in [("3.0.0", "3.0.0"), ("3.0.0+b", "3.0.0+a"), ("new", "3.0.0")] {
        assert!(!is_newer(offered, running), "{offered} {running}");
    }
}

/// Risk: a signed list with a path or a doubled entry writes or picks another file.
#[test]
fn a_list_with_wrong_entries_is_refused() {
    let good = AgentManifest::from_json(&manifest("3.0.1")).unwrap();
    let file = good.files()[0].clone();
    let with = |change: &dyn Fn(&mut AgentFile)| {
        let mut file = file.clone();
        change(&mut file);
        AgentManifest::new("3.0.1", vec![file])
    };
    assert!(with(&|_| {}).is_ok());
    assert!(with(&|file| file.name = "../agent".to_owned()).is_err());
    assert!(with(&|file| file.name = "a/b".to_owned()).is_err());
    assert!(with(&|file| file.size = 0).is_err());
    assert!(with(&|file| file.size = u64::MAX).is_err());
    assert!(with(&|file| file.sha256 = "A".repeat(64)).is_err());
    assert!(AgentManifest::new("3.0.1", vec![file.clone(), file]).is_err());
    assert!(good.agent_for(System::Linux, "x86_64").is_ok());
    assert!(good.agent_for(System::Linux, "aarch64").is_err());
    assert!(good.agent_for(System::Windows, "x86_64").is_err());
}

/// Risk: LabTether adds a program, a system or a field to its releases one day, and every agent
/// that is installed by then refuses them for ever.
#[test]
fn an_agent_leaves_out_what_it_does_not_know_yet() {
    let mut list: serde_json::Value = serde_json::from_slice(&manifest("3.0.1")).unwrap();
    let read = |list: &serde_json::Value| AgentManifest::from_json(list.to_string().as_bytes());
    let known = read(&list).unwrap();

    let entry = list["files"][0].clone();
    let with = |changes: &[(&str, serde_json::Value)]| {
        let mut entry = entry.clone();
        entry["name"] = "another-name".into();
        for (key, value) in changes {
            entry[*key] = value.clone();
        }
        let mut list = list.clone();
        list["files"].as_array_mut().unwrap().push(entry);
        list
    };
    let later = [
        with(&[("kind", "tray".into()), ("size", "many".into())]),
        with(&[("system", "haiku".into())]),
        with(&[("arch", "riscv64".into())]),
    ];
    for list in later {
        assert_eq!(read(&list).as_ref(), Ok(&known), "{list}");
    }
    // What it knows has to be right, and an entry without a kind says nothing.
    assert!(
        read(&with(&[
            ("kind", "screen-helper".into()),
            ("size", "many".into())
        ]))
        .is_err()
    );
    assert!(read(&with(&[("kind", 7.into()), ("arch", "arm64".into())])).is_err());

    list["files"][0]["compressed"] = true.into();
    list["notes"] = "new".into();
    assert_eq!(read(&list), Ok(known));
    list["schema"] = 2.into();
    assert!(read(&list).is_err());
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("lt-trust-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Risk: the release job signs a program that changed after it was built, or one whose own
/// key differs, so no installed agent could ever update again.
#[test]
fn signs_only_programs_that_match_the_list_and_carry_the_key() {
    let folder = Folder::new("sign");
    let key = ReleaseKey::generate().unwrap();
    let trusted = trust(&[&key]);
    let program = folder.0.join(program_name(
        Kind::Agent,
        "v3.0.1",
        System::Windows,
        "amd64",
    ));
    let content = format!("program {} end", key.public().line());
    fs::write(&program, &content).unwrap();
    // It checks nothing, so it has no key.
    let helper = program_name(Kind::ScreenHelper, "v3.0.1", System::Windows, "amd64");
    fs::write(folder.0.join(&helper), "helper").unwrap();
    fs::write(folder.0.join("other.txt"), "left alone").unwrap();
    let write_list = || {
        let list = make_manifest(&folder.0, "v3.0.1").unwrap();
        assert_eq!(list.files().len(), 2);
        fs::write(folder.0.join(MANIFEST_NAME), list.to_json()).unwrap();
    };
    write_list();
    let read_back = ReleaseKey::parse(&key.secret()).unwrap();
    let keys = [read_back];
    let file = sign_folder(&folder.0, "v3.0.1", &keys, &trusted).unwrap();
    let json = serde_json::to_vec(&file).unwrap();
    fs::write(folder.0.join(SIGNATURE_NAME), json).unwrap();
    assert!(check_folder(&folder.0, "v3.0.1", &trusted).is_ok());

    fs::write(folder.0.join(&helper), "another").unwrap();
    assert!(check_folder(&folder.0, "v3.0.1", &trusted).is_err());
    fs::write(folder.0.join(&helper), "helper").unwrap();

    let stranger = trust(&[&ReleaseKey::generate().unwrap()]);
    assert!(sign_folder(&folder.0, "v3.0.1", &keys, &stranger).is_err());
    fs::write(&program, "changed after the build").unwrap();
    assert!(check_folder(&folder.0, "v3.0.1", &trusted).is_err());
    assert!(sign_folder(&folder.0, "v3.0.1", &keys, &trusted).is_err());
    write_list();
    let err = sign_folder(&folder.0, "v3.0.1", &keys, &trusted).unwrap_err();
    assert!(err.contains("built without key"), "{err}");
}
