use std::fs;
use std::path::PathBuf;

use data_encoding::HEXLOWER;
use labtether_release_trust::signing::ReleaseKey;
use labtether_release_trust::{
    AgentFile, AgentManifest, Kind, SignatureFile, System, TrustError, TrustedKeys, this_arch,
};
use sha2::{Digest, Sha256};

use crate::guard::{Decision, MAX_STARTS, decide};
use crate::stage::make_ready;
use crate::trial::{Start, confirm, give_up, look};
use crate::*;

mod all_programs;

const OLD: &str = "3.0.0";
const NEW: &str = "3.0.1";
#[cfg(unix)]
const PROGRAM_NAME: &str = "agent";
#[cfg(windows)]
const PROGRAM_NAME: &str = "agent.exe";

/// A device in a folder of its own.
struct Device {
    root: PathBuf,
    layout: Layout,
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[cfg(unix)]
fn program(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho 'labtether-agent-rs {version}'\n").into_bytes()
}

#[cfg(unix)]
fn dead_program() -> Vec<u8> {
    b"#!/bin/sh\nexit 1\n".to_vec()
}

#[cfg(windows)]
fn base_stub() -> &'static [u8] {
    static STUB: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    STUB.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("lt-update-stub-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create stub dir");
        let src = dir.join("stub.rs");
        let exe = dir.join("stub.exe");
        fs::write(
            &src,
            r#"use std::io::{Read, Seek, SeekFrom};
fn main() {
    let exe = std::env::current_exe().unwrap();
    let mut file = std::fs::File::open(exe).unwrap();
    let len = file.metadata().unwrap().len();
    file.seek(SeekFrom::Start(len - 32)).unwrap();
    let mut buf = [0_u8; 32];
    file.read_exact(&mut buf).unwrap();
    let tag = std::str::from_utf8(&buf).unwrap().trim_end_matches('\0');
    let Some(version) = tag.strip_prefix("LTVER:") else {
        std::process::exit(2);
    };
    if version == "EXIT1" {
        std::process::exit(1);
    }
    println!("labtether-agent-rs {version}");
}
"#,
        )
        .expect("write stub source");
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        #[allow(clippy::disallowed_methods)]
        let mut cmd = std::process::Command::new(rustc);
        cmd.args(["--edition=2024", "-C", "opt-level=0", "-o"])
            .arg(&exe)
            .arg(&src);
        for key in [
            "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER",
            "CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_LINKER",
        ] {
            if let Some(linker) = std::env::var_os(key) {
                let mut arg = std::ffi::OsString::from("linker=");
                arg.push(linker);
                cmd.arg("-C").arg(arg);
                break;
            }
        }
        let status = cmd.status().expect("compile windows test stub");
        assert!(status.success(), "rustc stub build failed: {status}");
        let bytes = fs::read(&exe).expect("read compiled stub");
        let _ = fs::remove_dir_all(&dir);
        bytes
    })
}

#[cfg(windows)]
fn program(version: &str) -> Vec<u8> {
    const TRAILER_LEN: usize = 32;
    let mut bytes = base_stub().to_vec();
    let mut trailer = [0_u8; TRAILER_LEN];
    let label = format!("LTVER:{version}");
    assert!(label.len() <= TRAILER_LEN);
    trailer[..label.len()].copy_from_slice(label.as_bytes());
    bytes.extend_from_slice(&trailer);
    bytes
}

#[cfg(windows)]
fn dead_program() -> Vec<u8> {
    program("EXIT1")
}

impl Device {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("lt-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".labtether-update")).unwrap();
        // Never the app of the Mac that runs the tests.
        let layout = Layout::of_program(root.join(PROGRAM_NAME)).unwrap();
        let layout = layout.with_bundle(None);
        fs::write(layout.program(), program(OLD)).unwrap();
        Self { root, layout }
    }

    async fn download(
        &self,
        offer: &Offer,
        parts: Vec<Result<Vec<u8>, String>>,
    ) -> Result<(), String> {
        let mut release = Served(vec![parts]);
        make_ready(&self.layout, offer, OLD, "a1", &mut release).await
    }

    /// With the new program ready, as the agent leaves it when it stops.
    async fn ready(name: &str) -> Self {
        let device = Self::new(name);
        let whole = vec![Ok(program(NEW))];
        device.download(&offer(&program(NEW)), whole).await.unwrap();
        assert_eq!(device.runs(), OLD, "nothing changes before the restart");
        device
    }

    /// The version that the service would start now.
    fn runs(&self) -> &'static str {
        version_at(self.layout.program()).expect("the device has no agent")
    }

    /// What the service does before each start.
    fn guard(&self) -> Decision {
        match Record::read(&self.layout) {
            Some(record) if self.layout.previous().exists() => decide(&self.layout, record),
            _ => Decision::Nothing,
        }
    }

    fn on_trial(&self) -> Record {
        match look(&self.layout) {
            Start::OnTrial(record) => *record,
            other => panic!("not on trial: {other:?}"),
        }
    }

    fn settled(&self) -> Outcome {
        match look(&self.layout) {
            Start::Settled(Some(outcome)) => outcome,
            other => panic!("not settled: {other:?}"),
        }
    }

    fn leftovers(&self) -> Vec<PathBuf> {
        let layout = &self.layout;
        let paths = [
            layout.part(),
            layout.new_program(),
            layout.previous(),
            layout.new_helper(),
            layout.previous_helper(),
            layout.new_app(),
            layout.previous_app(),
            layout.other_app(),
            layout.back(),
        ];
        paths.into_iter().filter(|path| path.exists()).collect()
    }
}

fn version_at(path: &std::path::Path) -> Option<&'static str> {
    let installed = fs::read(path).ok()?;
    let version = [OLD, NEW].into_iter().find(|v| installed == program(v));
    Some(version.expect("the program is damaged"))
}

type Part = Result<Vec<u8>, String>;

/// The downloads in the order in which the agent asks for them.
struct Served(Vec<Vec<Part>>);

impl Release for Served {
    type Download = Parts;

    async fn open(&mut self, _file: &AgentFile) -> Result<Parts, String> {
        Ok(Parts(self.0.remove(0).into_iter()))
    }
}

struct Parts(std::vec::IntoIter<Part>);

impl Chunks for Parts {
    async fn next(&mut self) -> Result<Option<impl AsRef<[u8]>>, String> {
        self.0.next().transpose()
    }
}

fn file(kind: Kind, content: &[u8]) -> AgentFile {
    AgentFile {
        kind,
        system: System::this().unwrap(),
        arch: this_arch().to_owned(),
        name: format!("{kind:?}"),
        size: content.len() as u64,
        sha256: HEXLOWER.encode(&Sha256::digest(content)),
    }
}

fn offer(content: &[u8]) -> Offer {
    Offer {
        version: NEW.to_owned(),
        file: file(Kind::Agent, content),
        helper: None,
        app: None,
    }
}

fn wanted(version: Option<&str>, allow_older: bool) -> Wanted {
    Wanted {
        version: version.map(str::to_owned),
        attempt: "a1".to_owned(),
        allow_older,
    }
}

/// Risk: a Hub that was taken over sends an older release with known holes, or another version
/// than the one a person chose.
#[test]
fn only_a_person_on_the_device_can_go_back() {
    let key = ReleaseKey::generate().unwrap();
    let keys = TrustedKeys::parse(&key.public().line()).unwrap();
    let list = AgentManifest::new(NEW, vec![offer(b"x").file])
        .unwrap()
        .to_json();
    let signatures = vec![key.sign(&list).unwrap()];
    let signature = serde_json::to_vec(&SignatureFile { signatures }).unwrap();
    let decide = |running, wanted: &Wanted| {
        accept_offer(&list, &signature, &keys, running, wanted).map(|offer| offer.version)
    };

    let from_hub = wanted(Some(NEW), false);
    assert_eq!(decide(OLD, &from_hub).as_deref(), Ok(NEW));
    assert!(decide("3.0.2", &from_hub).unwrap_err().contains("older"));
    assert!(decide("dev", &from_hub).is_err());
    assert!(decide(NEW, &from_hub).unwrap_err().contains("already has"));
    let other = decide(OLD, &wanted(Some("3.0.2"), false)).unwrap_err();
    assert_eq!(other, "The Hub offers 3.0.1, not 3.0.2.");
    assert_eq!(decide("3.0.2", &wanted(None, true)).as_deref(), Ok(NEW));

    let unsigned = accept_offer(&list, b"{\"signatures\":[]}", &keys, OLD, &from_hub);
    assert_eq!(unsigned, Err(TrustError::NotSigned.to_string()));
}

/// Risk: a download that stopped, was changed or is too long replaces the agent, or leaves
/// files behind that fill the disk.
#[tokio::test]
async fn a_bad_download_changes_nothing() {
    let good = program(NEW);
    let (start, end) = good.split_at(10);
    let mut changed = good.clone();
    changed[12] ^= 1;
    let cases = [
        ("cut", vec![Ok(start.to_vec())], "stopped halfway"),
        (
            "broken",
            vec![Ok(start.to_vec()), Err("The connection broke.".to_owned())],
            "broke",
        ),
        ("changed", vec![Ok(changed)], "not the signed one"),
        ("long", vec![Ok(good.clone()), Ok(end.to_vec())], "larger"),
    ];
    for (name, parts, reason) in cases {
        let device = Device::new(name);
        let err = device.download(&offer(&good), parts).await.unwrap_err();
        assert!(err.contains(reason), "{name}: {err}");
        assert_eq!(device.runs(), OLD, "{name}");
        assert!(Record::read(&device.layout).is_none(), "{name}");
        // The next start of the agent clears what is left.
        assert_eq!(look(&device.layout), Start::Settled(None), "{name}");
        assert_eq!(device.leftovers(), Vec::<PathBuf>::new(), "{name}");
    }

    // Signed, but it does not start on this device, or it is another version.
    for (name, content) in [("dead", dead_program()), ("liar", program("3.0.7"))] {
        let device = Device::new(name);
        let whole = vec![Ok(content.clone())];
        assert!(
            device.download(&offer(&content), whole).await.is_err(),
            "{name}"
        );
        assert_eq!(device.runs(), OLD, "{name}");
        assert_eq!(device.guard(), Decision::Nothing, "{name}");
    }
}

/// Risk: an update that worked is undone at the next start, or its files stay for ever.
#[tokio::test]
async fn a_new_agent_that_connects_stays() {
    let device = Device::ready("good").await;
    assert_eq!(device.guard(), Decision::StartNew(1));
    assert_eq!(device.runs(), NEW);
    let outcome = confirm(&device.layout, &device.on_trial());
    assert!(outcome.ok, "{outcome:?}");
    assert_eq!((outcome.from.as_str(), outcome.to.as_str()), (OLD, NEW));

    assert_eq!(device.guard(), Decision::Nothing);
    assert_eq!(device.runs(), NEW);
    assert_eq!(device.settled(), outcome);
    assert_eq!(device.leftovers(), Vec::<PathBuf>::new());
}

/// Risk: a new agent that stops before it can say anything takes the device away for good.
#[tokio::test]
async fn an_agent_that_keeps_stopping_is_replaced_by_the_earlier_one() {
    let device = Device::ready("crash").await;
    for start in 1..=MAX_STARTS {
        assert_eq!(device.guard(), Decision::StartNew(start));
        assert_eq!(device.runs(), NEW);
    }
    assert!(matches!(device.guard(), Decision::WentBack(_)));
    assert_eq!(device.runs(), OLD);
    let outcome = device.settled();
    assert!(!outcome.ok);
    assert_eq!(
        outcome.message,
        "It stopped 3 times before it connected to the Hub."
    );
    assert_eq!(device.guard(), Decision::Nothing);
    assert_eq!(device.leftovers(), Vec::<PathBuf>::new());
}

/// Risk: a new agent that runs but never reaches the Hub stays, and nobody hears why.
#[tokio::test]
async fn an_agent_without_a_connection_goes_back_and_says_why() {
    let device = Device::ready("offline").await;
    device.guard();
    let record = device.on_trial();
    give_up(&device.layout, &record, "No answer from hub.example.test.");
    assert!(matches!(device.guard(), Decision::WentBack(_)));
    assert_eq!(device.runs(), OLD);
    assert_eq!(device.settled().message, "No answer from hub.example.test.");
}

/// Risk: the power fails between two steps and the device has no agent, a half one, or an
/// update that never ends. Each case is the disk as one step leaves it.
#[tokio::test]
async fn a_power_loss_after_any_step_leaves_a_working_agent() {
    // Counted, but not swapped yet.
    let device = Device::ready("counted").await;
    let mut record = Record::read(&device.layout).unwrap();
    record.starts = 1;
    record.write(&device.layout).unwrap();
    assert_eq!(device.guard(), Decision::StartNew(2));
    assert_eq!(device.runs(), NEW);

    // Swapped, and the new agent wrote that it gives up, but going back did not start.
    give_up(&device.layout, &device.on_trial(), "No answer.");
    // Back in place, but the record is the one from before.
    fs::rename(device.layout.previous(), device.layout.program()).unwrap();
    assert_eq!(device.guard(), Decision::Nothing);
    assert_eq!(device.runs(), OLD);
    assert_eq!(device.settled().message, "No answer.");

    // Confirmed: the earlier agent is gone, but the record could not be written.
    let device = Device::ready("confirmed").await;
    device.guard();
    fs::remove_file(device.layout.previous()).unwrap();
    assert!(device.settled().ok);
    assert_eq!(device.runs(), NEW);

    // The new program is damaged on the disk before it was used.
    let device = Device::ready("damaged").await;
    fs::write(device.layout.new_program(), b"half").unwrap();
    assert!(matches!(device.guard(), Decision::WentBack(_)));
    assert_eq!(device.runs(), OLD);
    assert!(!device.settled().ok);

    // Stopped while it was downloading or trying.
    let device = Device::new("early");
    fs::write(device.layout.part(), b"half").unwrap();
    fs::write(device.layout.new_program(), program(NEW)).unwrap();
    assert_eq!(device.guard(), Decision::Nothing);
    assert_eq!(look(&device.layout), Start::Settled(None));
    assert_eq!(device.leftovers(), Vec::<PathBuf>::new());
}

/// Risk: a person installs another agent during an update, and the update puts an older one
/// back over it.
#[tokio::test]
async fn an_agent_installed_meanwhile_is_left_alone() {
    let device = Device::ready("installed").await;
    device.guard();
    let other = b"installed by a person";
    fs::write(device.root.join("agent.new"), other).unwrap();
    fs::rename(device.root.join("agent.new"), device.layout.program()).unwrap();
    assert_eq!(device.guard(), Decision::LeftAlone);
    assert_eq!(fs::read(device.layout.program()).unwrap(), other);
    assert!(!device.settled().ok);
}

/// Risk: the service was installed before it had the update step, so an update that is ready
/// waits for ever and every later one is refused.
#[tokio::test]
async fn a_service_without_the_update_step_is_reported() {
    let device = Device::ready("no-step").await;
    let outcome = device.settled();
    assert!(outcome.message.contains("installer"), "{outcome:?}");
    assert_eq!(device.runs(), OLD);
}

/// Risk: another account on the device swaps the program that runs with all rights.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_others_can_change_is_refused() {
    use std::os::unix::fs::PermissionsExt;

    use crate::folder::is_closed_for;
    const ROOT: u32 = 0;
    assert!(is_closed_for((ROOT, ROOT, 0o755), ROOT));
    assert!(is_closed_for((ROOT, ROOT, 0o775), ROOT));
    assert!(
        !is_closed_for((ROOT, 1000, 0o775), ROOT),
        "a group that is not root"
    );
    assert!(!is_closed_for((ROOT, ROOT, 0o1777), ROOT), "/tmp");
    assert!(!is_closed_for((1000, ROOT, 0o755), ROOT), "another owner");

    let device = Device::new("open");
    fs::set_permissions(&device.root, fs::Permissions::from_mode(0o777)).unwrap();
    let mut parts = Served(vec![vec![Ok(program(NEW))]]);
    let wanted = offer(&program(NEW));
    let err = stage(&device.layout, &wanted, OLD, "a1", &mut parts)
        .await
        .unwrap_err();
    assert!(err.starts_with("Other accounts can change"), "{err}");
    assert_eq!(device.leftovers(), Vec::<PathBuf>::new());
}

/// Risk: a person turned updates off on the device, with a typing error or in the words of
/// LabTether 2, and the Hub updates it anyway.
#[test]
fn the_settings_of_the_device_win() {
    let mode = |name: &'static str, value: &'static str| {
        Mode::from_settings(|key| (key == name).then_some(value))
    };
    assert_eq!(Mode::from_settings(|_| None), Mode::On);
    assert_eq!(mode(MODE_VARIABLE, "Off"), Mode::Off);
    assert_eq!(mode(MODE_VARIABLE, "of"), Mode::Off);
    assert_eq!(mode(MODE_VARIABLE, "manual"), Mode::Manual);
    assert_eq!(mode(OLD_VARIABLE, "false"), Mode::Manual);
    let both = |key: &str| Some(if key == MODE_VARIABLE { "off" } else { "true" });
    assert_eq!(Mode::from_settings(both), Mode::Off);

    let key = ReleaseKey::generate().unwrap();
    let keys = TrustedKeys::parse(&key.public().line()).unwrap();
    let service = Some(Service::Systemd);
    let place = std::path::Path::new("/usr/local/bin/agent");
    let standing = |mode| Standing::of_this_agent(mode, service, place, Ok(&keys));
    assert!(standing(Mode::Off).refusal(false).is_some());
    assert!(standing(Mode::Manual).refusal(true).is_some());
    assert!(standing(Mode::Manual).refusal(false).is_none());
    assert!(standing(Mode::On).refusal(true).is_none());
    let without_key = Standing::of_this_agent(Mode::On, service, place, Err(&TrustError::NoKey));
    assert_eq!(without_key.word(), "no_key");
    assert!(without_key.refusal(false).is_some());
}
