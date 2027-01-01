//! Updates of a device that also has the helper for Remote View.

use super::*;
use crate::disk::power;

impl Device {
    fn with_helper(name: &str) -> Self {
        let device = Self::new(name);
        fs::write(device.layout.helper(), program(OLD)).unwrap();
        device
    }

    async fn download_both(&self, helper: &[u8]) -> Result<(), String> {
        let offer = Offer {
            helper: Some(file(Kind::ScreenHelper, helper)),
            ..offer(&program(NEW))
        };
        let mut release = Served(vec![vec![Ok(program(NEW))], vec![Ok(helper.to_vec())]]);
        make_ready(&self.layout, &offer, OLD, "a1", &mut release).await
    }

    fn helper_runs(&self) -> Option<&'static str> {
        version_at(&self.layout.helper())
    }
}

/// Risk: an update installs the helper, which can show the screen, on a device where nobody
/// wanted it, or leaves the old one on a device that has it.
#[tokio::test]
async fn only_a_device_with_the_helper_gets_the_new_one() {
    let device = Device::new("headless");
    device.download_both(&program(NEW)).await.unwrap();
    device.guard();
    assert_eq!((device.runs(), device.helper_runs()), (NEW, None));
    confirm(&device.layout, &device.on_trial());
    assert_eq!(device.leftovers(), Vec::<PathBuf>::new());
    assert_eq!(device.helper_runs(), None);

    let device = Device::with_helper("without");
    let whole = vec![Ok(program(NEW))];
    let refused = device.download(&offer(&program(NEW)), whole).await;
    assert!(refused.unwrap_err().contains("no screen helper"));
    let refused = device.download_both(&dead_program()).await;
    assert!(
        refused
            .unwrap_err()
            .contains("new screen helper does not run")
    );
    assert_eq!((device.runs(), device.helper_runs()), (OLD, Some(OLD)));
}

/// Risk: the power fails at any change on the disk, and after that the device has no agent, a
/// helper of another version, or an update that never ends.
#[tokio::test]
async fn a_power_loss_at_any_change_leaves_both_programs_with_one_version() {
    for works in [true, false] {
        for steps in 0.. {
            let device = Device::with_helper(&format!("power-{works}-{steps}"));
            power::lasts(Some(steps));
            let _ = device.download_both(&program(NEW)).await;
            device.live(works);
            let was_out = power::is_out();
            power::lasts(None);

            // The computer starts again, and nothing fails any more.
            let end = device.live(works);
            let both = (device.runs(), device.helper_runs());
            assert!(
                both == (OLD, Some(OLD)) || both == (NEW, Some(NEW)),
                "{both:?}"
            );
            assert_eq!(
                device.guard(),
                Decision::Nothing,
                "{works} {steps}: {end:?}"
            );
            assert_eq!(device.leftovers(), Vec::<PathBuf>::new(), "{works} {steps}");
            if !works {
                assert_eq!(both.0, OLD, "{steps}");
            }
            if !was_out {
                assert_eq!(both.0, if works { NEW } else { OLD }, "{steps}");
                assert!(steps > 10, "the power never failed");
                break;
            }
        }
    }
}

impl Device {
    /// The service starts the agent until its update ended, or the power is out.
    fn live(&self, works: bool) -> Option<Outcome> {
        for _ in 0..=MAX_STARTS + 1 {
            self.guard();
            if power::is_out() {
                return None;
            }
            assert_eq!(Some(self.runs()), self.helper_runs(), "at a start");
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
