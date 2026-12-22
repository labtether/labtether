//! Which sessions are recorded, and how long the recordings stay.

use labtether_client_core::recordings::RecordingSettings;

const DAYS: [i64; 4] = [7, 30, 90, 365];
/// 1, 5, 20 and 100 GB.
const SIZES_MB: [i64; 4] = [1_024, 5_120, 20_480, 102_400];
const MB_PER_GB: i64 = 1_024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecordingForm {
    /// What the Hub has now.
    pub saved: RecordingSettings,
    pub wanted: RecordingSettings,
}

impl RecordingForm {
    pub const fn new(saved: RecordingSettings) -> Self {
        Self {
            saved,
            wanted: saved,
        }
    }

    /// How many days a person can choose. Another number that is saved stays a choice.
    pub fn days(&self) -> Vec<i64> {
        with(&DAYS, self.saved.keep_days)
    }

    pub fn sizes_mb(&self) -> Vec<i64> {
        with(&SIZES_MB, self.saved.max_size_mb)
    }
}

fn with(choices: &[i64], saved: i64) -> Vec<i64> {
    let mut choices = choices.to_vec();
    if saved > 0 && !choices.contains(&saved) {
        choices.push(saved);
        choices.sort_unstable();
    }
    choices
}

/// "5 GB", or "700 MB" for anything that is not a whole number of them.
pub fn size_label(megabytes: i64) -> String {
    if megabytes % MB_PER_GB == 0 {
        format!("{} GB", megabytes / MB_PER_GB)
    } else {
        format!("{megabytes} MB")
    }
}
