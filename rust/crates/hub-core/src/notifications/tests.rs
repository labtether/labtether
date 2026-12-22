use std::cell::Cell;

use super::*;

const LATER: i64 = 1_000_000;

/// A channel with a clock and the alerts of a few devices.
struct Channel {
    progress: Progress,
    alerts: Vec<Alert>,
    now: i64,
    ids: Cell<u32>,
}

impl Channel {
    fn new() -> Self {
        Self {
            progress: Progress::starting(LATER),
            alerts: Vec::new(),
            now: LATER,
            ids: Cell::new(0),
        }
    }

    fn goes_offline(&mut self, name: &str) {
        self.alerts.retain(|alert| alert.asset_id != name);
        self.alerts.push(Alert {
            asset_id: name.to_owned(),
            name: name.to_owned(),
            summary: "Offline, no heartbeat for 2 minutes".to_owned(),
            severity: Severity::Critical,
            started_unix: self.now,
            since_unix: Some(self.now - 90),
            ended_unix: None,
            acknowledged: false,
            suppressed: false,
        });
        self.sweep();
    }

    fn change(&mut self, name: &str, change: impl FnOnce(&mut Alert)) {
        let mut alerts = self.alerts.iter_mut();
        change(alerts.find(|alert| alert.asset_id == name).expect("alert"));
        self.sweep();
    }

    fn comes_back(&mut self, name: &str) {
        let now = self.now;
        self.change(name, |alert| alert.ended_unix = Some(now));
    }

    fn sweep(&mut self) {
        let ids = &self.ids;
        let new_id = || {
            ids.set(ids.get() + 1);
            format!("m{}", ids.get())
        };
        self.progress.sweep(&self.alerts, self.now, &new_id);
    }

    fn finish(&mut self, outcome: Outcome) -> Finished {
        let new_id = || "rest".to_owned();
        let finished = self.progress.finish(outcome, self.now, &new_id);
        finished.expect("was being sent")
    }

    /// Lets time pass, sends what is due to a server that works, and returns the titles.
    fn pass(&mut self, seconds: i64) -> Vec<String> {
        let mut titles = Vec::new();
        for _ in 0..seconds / 5 {
            self.now += 5;
            self.sweep();
            if let Some(message) = self.progress.begin(self.now) {
                titles.push(title(&message));
                self.finish(Outcome::Sent);
            }
        }
        titles
    }
}

fn title(message: &Message) -> String {
    compose(&message.items, message.left_out, &|unix| {
        format!("t{}", unix - LATER)
    })
    .title
}

fn no_answer() -> Outcome {
    Outcome::Failed(Failure {
        error: "No answer.".to_owned(),
        ..Failure::default()
    })
}

/// Risk: a power cut sends twenty messages, a device that reconnects at once sends two, or the
/// return of a device is never told.
#[test]
fn a_burst_is_one_message_and_a_short_gap_is_none() {
    let mut channel = Channel::new();
    for index in 1..=20 {
        channel.goes_offline(&format!("node{index:02}"));
        channel.now += 1;
    }
    assert_eq!(channel.pass(120), ["20 devices are offline"]);
    channel.comes_back("node01");
    assert_eq!(channel.pass(120), ["node01 is back online"]);

    channel.goes_offline("node01");
    channel.now += 10;
    channel.comes_back("node01");
    assert!(channel.pass(300).is_empty());

    channel.goes_offline("nas01");
    let since = channel.now - 90 - LATER;
    assert_eq!(
        channel.pass(60),
        [format!("nas01 is offline since t{since}")]
    );
}

/// Risk: a person who silenced a device or acknowledged its alert still gets a message, or a
/// device that is still offline after the silence is never mentioned.
#[test]
fn silences_and_acknowledgements_hold_a_message_back() {
    let mut channel = Channel::new();
    channel.goes_offline("nas01");
    channel.change("nas01", |alert| alert.suppressed = true);
    assert!(channel.pass(600).is_empty());
    channel.change("nas01", |alert| alert.suppressed = false);
    assert_eq!(channel.pass(60).len(), 1);
    // Told before the acknowledgement, so the end is told as well.
    channel.change("nas01", |alert| alert.acknowledged = true);
    channel.comes_back("nas01");
    assert_eq!(channel.pass(60), ["nas01 is back online"]);

    channel.goes_offline("pve01");
    channel.change("pve01", |alert| alert.acknowledged = true);
    channel.comes_back("pve01");
    assert!(channel.pass(600).is_empty());

    channel.goes_offline("pve01");
    assert_eq!(channel.pass(60).len(), 1);
    channel.change("pve01", |alert| alert.suppressed = true);
    channel.comes_back("pve01");
    assert!(channel.pass(600).is_empty());
}

/// Risk: a device with a loose cable fills the inbox, or its last state is never told.
#[test]
fn a_device_that_comes_and_goes_is_told_once_and_then_when_it_is_calm() {
    let mut channel = Channel::new();
    let mut titles = Vec::new();
    for _ in 0..12 {
        channel.goes_offline("nas01");
        titles.extend(channel.pass(120));
        channel.comes_back("nas01");
        titles.extend(channel.pass(120));
    }
    assert_eq!(titles.len(), 7, "{titles:?}");
    assert_eq!(titles[6], "nas01 keeps going offline and coming back");
    assert_eq!(channel.pass(1_200), ["nas01 is back online"]);
}

/// Risk: many separate alerts pass the limit of the channel, or those above it are lost.
#[test]
fn a_channel_has_a_limit_and_joins_what_is_above_it() {
    let mut channel = Channel::new();
    let mut titles = Vec::new();
    for index in 0..20 {
        channel.goes_offline(&format!("node{index:02}"));
        titles.extend(channel.pass(25));
    }
    assert_eq!(titles.len(), MOST_IN_TEN_MINUTES);
    let rest = channel.pass(600);
    assert_eq!(
        rest.first().map(String::as_str),
        Some("10 devices are offline")
    );
    assert_eq!(rest.len(), 1);
}

/// Risk: an outage of the mail server or a restart of the Hub loses a message, sends it twice,
/// or hides that a device was gone in the meantime.
#[test]
fn a_message_waits_for_the_server_and_survives_a_restart() {
    let mut channel = Channel::new();
    channel.goes_offline("nas01");
    channel.now += 30;
    let first = channel.progress.begin(channel.now).expect("due");
    assert!(channel.progress.begin(channel.now).is_none());
    // The Hub stops here. Nobody knows whether it arrived, so it goes out with the same ID.
    let saved = serde_json::to_string(&channel.progress).expect("json");
    let loaded: Progress = serde_json::from_str(&saved).expect("json");
    channel.progress = loaded.after_restart(channel.now);
    let again = channel.progress.begin(channel.now).expect("due");
    assert_eq!((&again.id, again.revision), (&first.id, first.revision));

    let Finished::Waiting(waiting) = channel.finish(no_answer()) else {
        panic!("waits");
    };
    assert_eq!(waiting.due_unix, channel.now + 30);
    channel.now += 600;
    channel.comes_back("nas01");
    channel.now += 60;
    let told = channel.progress.begin(channel.now).expect("due");
    assert_eq!(title(&told), "nas01 was offline from t-90 to t630");
    assert!(told.revision > first.revision);
    channel.finish(Outcome::Sent);
    assert!(channel.pass(600).is_empty());
}

/// Risk: a wrong password locks the mail account, a corrected one does not help until much
/// later, or a server that never answers keeps old news forever.
#[test]
fn a_refused_message_waits_longer_and_old_news_is_dropped() {
    let mut channel = Channel::new();
    channel.goes_offline("nas01");
    channel.now += 30;
    channel.progress.begin(channel.now).expect("due");
    channel.finish(Outcome::Failed(Failure {
        error: "Wrong password.".to_owned(),
        refused: true,
        ..Failure::default()
    }));
    channel.goes_offline("pve01");
    assert!(channel.pass(600).is_empty());
    channel.progress.try_now(channel.now);
    channel.progress.begin(channel.now).expect("due at once");
    channel.finish(no_answer());

    let mut gave_up = 0;
    for _ in 0..30 {
        channel.now += 3_600;
        if channel.progress.begin(channel.now).is_some() {
            let finished = channel.finish(no_answer());
            gave_up += usize::from(matches!(finished, Finished::GaveUp(_)));
        }
    }
    assert_eq!(gave_up, 1);
    assert_eq!(channel.progress.due_unix(channel.now), None);
}
