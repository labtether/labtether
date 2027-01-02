//! Updates of a device that also has the helper for Remote View and the app.

use std::io::Write;

use super::*;
use crate::bundle::program_in;
use crate::disk::power;

const ALL_OLD: [Option<&str>; 3] = [Some(OLD); 3];
const ALL_NEW: [Option<&str>; 3] = [Some(NEW); 3];

impl Device {
    /// `is_mac`: the app is a folder, as on macOS.
    fn with_all(name: &str, is_mac: bool) -> Self {
        let mut device = Self::new(name);
        if is_mac {
            let app = device.root.join("LabTether Agent.app");
            fs::create_dir_all(program_in(&app).parent().unwrap()).unwrap();
            device.layout = device.layout.clone().with_bundle(Some(app));
        }
        fs::write(device.layout.helper(), program(OLD)).unwrap();
        fs::write(device.app_program(), program(OLD)).unwrap();
        device
    }

    fn app_program(&self) -> PathBuf {
        let app = self.layout.app();
        if self.layout.app_is_bundle() {
            program_in(&app)
        } else {
            app
        }
    }

    async fn download_all(&self, helper: &[u8], app: &[u8]) -> Result<(), String> {
        let app = if self.layout.app_is_bundle() {
            archive(app)
        } else {
            app.to_vec()
        };
        let offer = Offer {
            helper: Some(file(Kind::ScreenHelper, helper)),
            app: Some(file(Kind::App, &app)),
            ..offer(&program(NEW))
        };
        // The agent asks only for what the device has.
        let mut parts = vec![vec![Ok(program(NEW))]];
        if self.layout.has_helper() {
            parts.push(vec![Ok(helper.to_vec())]);
        }
        if self.layout.has_app() {
            parts.push(vec![Ok(app)]);
        }
        make_ready(&self.layout, &offer, OLD, "a1", &mut Served(parts)).await
    }

    /// The versions of the agent, the helper and the app.
    fn versions(&self) -> [Option<&'static str>; 3] {
        let helper = version_at(&self.layout.helper());
        [Some(self.runs()), helper, version_at(&self.app_program())]
    }
}

/// An archive as the release makes it, with `program` in the app.
fn archive(program: &[u8]) -> Vec<u8> {
    let folder = "LabTether Agent.app/";
    let mut tar = Vec::new();
    for name in ["", "Contents/", "Contents/MacOS/"] {
        tar.extend(entry(&format!("{folder}{name}"), b'5', &[]));
    }
    let name = format!("{folder}Contents/MacOS/labtether-agent-app");
    tar.extend(entry(&name, b'0', program));
    packed(&tar)
}

fn entry(name: &str, kind: u8, content: &[u8]) -> Vec<u8> {
    let mut entry = vec![0; 512];
    entry[..name.len()].copy_from_slice(name.as_bytes());
    entry[100..107].copy_from_slice(b"0000755");
    entry[124..135].copy_from_slice(format!("{:011o}", content.len()).as_bytes());
    entry[156] = kind;
    entry[257..262].copy_from_slice(b"ustar");
    entry.extend_from_slice(content);
    entry.resize(entry.len().next_multiple_of(512), 0);
    entry
}

fn packed(tar: &[u8]) -> Vec<u8> {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(tar).unwrap();
    gzip.write_all(&[0; 1024]).unwrap();
    gzip.finish().unwrap()
}

/// Windows has no folder that changes places, and no Mac app.
const KINDS: &[bool] = if cfg!(unix) { &[false, true] } else { &[false] };

/// Risk: an update installs the helper, which can show the screen, or the app on a device where
/// nobody wanted it, or leaves the old one on a device that has it.
#[tokio::test]
async fn a_device_gets_only_what_it_has() {
    let device = Device::new("headless");
    let (new, dead) = (program(NEW), dead_program());
    device.download_all(&new, &new).await.unwrap();
    device.guard();
    assert_eq!(device.versions(), [Some(NEW), None, None]);
    confirm(&device.layout, &device.on_trial());
    assert_eq!(device.leftovers(), Vec::<PathBuf>::new());
    assert_eq!(device.versions(), [Some(NEW), None, None]);

    for is_mac in KINDS {
        let device = Device::with_all(&format!("without-{is_mac}"), *is_mac);
        for (helper, app, reason) in [
            (&dead, &new, "new screen helper does not run"),
            (&new, &dead, "new app does not run"),
        ] {
            let refused = device.download_all(helper, app).await.unwrap_err();
            assert!(refused.contains(reason), "{refused}");
        }
        let refused = device.download(&offer(&new), vec![Ok(new.clone())]).await;
        assert!(refused.unwrap_err().contains("no screen helper"));
        fs::remove_file(device.layout.helper()).unwrap();
        let refused = device.download(&offer(&new), vec![Ok(new.clone())]).await;
        assert!(refused.unwrap_err().contains("no LabTether Agent app"));
        assert_eq!(device.versions(), [Some(OLD), None, Some(OLD)]);
    }
}

/// Risk: the power fails at any change on the disk, and after that the device has no agent, a
/// helper or an app of another version, or an update that never ends.
#[tokio::test]
async fn a_power_loss_at_any_change_leaves_all_programs_with_one_version() {
    for is_mac in KINDS {
        for works in [true, false] {
            for steps in 0.. {
                let device = Device::with_all(&format!("power-{is_mac}-{works}-{steps}"), *is_mac);
                power::lasts(Some(steps));
                let _ = device.download_all(&program(NEW), &program(NEW)).await;
                device.live(works);
                let was_out = power::is_out();
                power::lasts(None);

                // The computer starts again, and nothing fails any more.
                let at = format!("{is_mac} {works} {steps}");
                let end = device.live(works);
                let now = device.versions();
                assert!(now == ALL_OLD || now == ALL_NEW, "{at}: {now:?}");
                assert_eq!(device.guard(), Decision::Nothing, "{at}: {end:?}");
                assert_eq!(device.leftovers(), Vec::<PathBuf>::new(), "{at}");
                if !works {
                    assert_eq!(now, ALL_OLD, "{at}");
                }
                if !was_out {
                    assert_eq!(now, if works { ALL_NEW } else { ALL_OLD }, "{at}");
                    assert!(steps > 10, "the power never failed");
                    break;
                }
            }
        }
    }
}

/// Risk: a person moves the app to the Trash or installs another one while an update runs. Then
/// the agent cannot go back, or the app of the person is gone.
#[cfg(unix)]
#[tokio::test]
async fn a_mac_app_that_a_person_changed_is_theirs() {
    for works in [true, false] {
        for is_removed in [true, false] {
            let device = Device::with_all(&format!("theirs-{works}-{is_removed}"), true);
            let new = program(NEW);
            device.download_all(&new, &new).await.unwrap();
            let app = device.layout.app();
            if is_removed {
                fs::remove_dir_all(&app).unwrap();
            } else {
                fs::write(device.app_program(), b"theirs").unwrap();
            }
            for _ in 0..=MAX_STARTS {
                device.guard();
                match look(&device.layout) {
                    Start::OnTrial(record) if works => drop(confirm(&device.layout, &record)),
                    _ => {}
                }
            }
            assert_eq!(device.runs(), if works { NEW } else { OLD });
            assert_eq!(app.exists(), !is_removed);
            if !is_removed {
                assert_eq!(fs::read(device.app_program()).unwrap(), b"theirs");
            }
            assert_eq!(device.leftovers(), Vec::<PathBuf>::new());
        }
    }
}

/// Risk: an archive writes a file outside the app with the rights of the agent, or puts a link
/// there that a later step follows.
#[cfg(unix)]
#[test]
fn an_archive_stays_in_its_folder() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    let device = Device::new("archive");
    let (archive, app) = (device.root.join("archive"), device.root.join("app"));
    let unpack_file = |packed: &[u8]| {
        fs::write(&archive, packed).unwrap();
        crate::unpack::app(&archive, &app)
    };
    let unpack = |tar: &[u8]| unpack_file(&packed(tar));
    let inside = "LabTether Agent.app/Info.plist";
    for (name, kind) in [
        ("LabTether Agent.app/../outside", b'0'),
        ("/etc/outside", b'0'),
        ("outside", b'0'),
        (inside, b'2'),
        (inside, b'1'),
        ("LabTether Agent.app", b'0'),
    ] {
        assert!(unpack(&entry(name, kind, b"x")).is_err(), "{name} {kind}");
        assert!(!device.root.join("outside").exists());
    }
    let whole = entry(inside, b'0', b"text");
    let half = packed(&whole);
    assert!(unpack_file(&half[..half.len() / 2]).is_err(), "half a file");
    unpack(&whole).unwrap();
    assert_eq!(fs::read(app.join("Info.plist")).unwrap(), b"text");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&app), 0o755, "everybody at the Mac opens it");
}

impl Device {
    /// The service starts the agent until its update ended, or the power is out.
    fn live(&self, works: bool) -> Option<Outcome> {
        for _ in 0..=MAX_STARTS + 1 {
            self.guard();
            if power::is_out() {
                return None;
            }
            let now = self.versions();
            assert!(now == ALL_OLD || now == ALL_NEW, "at a start: {now:?}");
            match look(&self.layout) {
                Start::Settled(outcome) => return outcome,
                Start::OnTrial(record) if works => return Some(confirm(&self.layout, &record)),
                // It stops, and the service starts it again.
                Start::OnTrial(_) => {}
            }
        }
        panic!("the update does not end");
    }
}
