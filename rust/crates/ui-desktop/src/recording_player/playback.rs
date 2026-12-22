//! Where a recording is, and which of its events are due. Free of any clock and any screen.

use std::time::Duration;

use labtether_client_core::recordings::{Recorded, RecordingEvent};

#[derive(Default)]
pub(super) struct Playback {
    events: Vec<RecordingEvent>,
    /// Nothing more comes from the Hub.
    pub is_complete: bool,
    /// The first event that is not on the screen yet.
    next: usize,
    position: Duration,
    pub is_playing: bool,
    /// How many times faster than it was.
    pub speed: u32,
}

fn time_of(event: &RecordingEvent) -> Duration {
    Duration::from_millis(event.at_ms.into())
}

impl Playback {
    pub fn new() -> Self {
        Self {
            is_playing: true,
            speed: 1,
            ..Self::default()
        }
    }

    pub fn add(&mut self, mut events: Vec<RecordingEvent>) {
        self.events.append(&mut events);
    }

    pub const fn position(&self) -> Duration {
        self.position
    }

    /// The time of the last event that came from the Hub.
    pub fn end(&self) -> Duration {
        self.events.last().map_or(Duration::ZERO, time_of)
    }

    /// The person waits for the Hub, not for the recording.
    pub fn is_waiting(&self) -> bool {
        !self.is_complete && self.position >= self.end()
    }

    /// Lets `time` go by. Nothing moves while events are still due, so a slow computer plays
    /// slower and leaves nothing out.
    pub fn advance(&mut self, time: Duration) {
        if !self.is_playing || self.is_behind() {
            return;
        }
        let end = self.end();
        let there = self.position + time * self.speed;
        self.position = there.min(end).max(self.position);
        if self.is_complete && self.position >= end {
            self.is_playing = false;
        }
    }

    /// Plays or stops. At the end it plays from the start again, and then this is `true`: the
    /// screen has to be empty for that.
    pub fn play(&mut self, on: bool) -> bool {
        self.is_playing = on;
        let is_over = self.is_complete && self.position >= self.end();
        on && is_over && self.jump(Duration::ZERO)
    }

    /// Goes to another time. `true` when that is before what is on the screen, so everything
    /// from the start on has to be shown again on an empty screen.
    pub fn jump(&mut self, to: Duration) -> bool {
        self.position = if self.is_complete {
            to.min(self.end())
        } else {
            to
        };
        let shown = self.next.checked_sub(1).map(|last| &self.events[last]);
        let is_back = shown.is_some_and(|last| time_of(last) > self.position);
        if is_back {
            self.next = 0;
        }
        is_back
    }

    /// Whether [`Self::take_due`] has something.
    pub fn is_behind(&self) -> bool {
        self.wait() == Some(Duration::ZERO)
    }

    /// How long until the next event at this speed. `None` when none is known.
    pub fn wait(&self) -> Option<Duration> {
        let next = self.events.get(self.next)?;
        Some(time_of(next).saturating_sub(self.position) / self.speed)
    }

    /// The next events to show, up to about `most` bytes of them.
    pub fn take_due(&mut self, most: usize) -> &[RecordingEvent] {
        let start = self.next;
        let mut bytes = 0;
        while let Some(event) = self.events.get(self.next)
            && time_of(event) <= self.position
            && bytes < most
        {
            if let Recorded::Output(output) = &event.what {
                bytes += output.len();
            }
            self.next += 1;
        }
        &self.events[start..self.next]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(at_ms: u32) -> RecordingEvent {
        RecordingEvent {
            at_ms,
            what: Recorded::Output(vec![0; 10]),
        }
    }

    fn shown(playback: &mut Playback) -> Vec<u32> {
        let due = playback.take_due(usize::MAX).iter();
        due.map(|event| event.at_ms).collect()
    }

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// Risk: a jump leaves out what was on the screen before, or plays it twice, so the person
    /// sees something that never was there.
    #[test]
    fn a_jump_shows_every_event_before_it_once_and_in_order() {
        let mut playback = Playback::new();
        playback.add(vec![output(0), output(100), output(200), output(900)]);
        assert_eq!(shown(&mut playback), [0]);
        assert!(!playback.jump(ms(250)));
        assert_eq!(shown(&mut playback), [100, 200]);
        // Between two events nothing on the screen is newer, so it stays.
        assert!(!playback.jump(ms(210)));
        assert!(shown(&mut playback).is_empty());
        assert!(playback.jump(ms(150)));
        assert_eq!(shown(&mut playback), [0, 100]);

        // Beyond what the Hub sent so far: it stays there until that arrives.
        assert!(!playback.jump(ms(2_000)));
        assert_eq!(shown(&mut playback), [200, 900]);
        playback.advance(ms(500));
        assert!(playback.is_waiting() && playback.position() == ms(2_000));
        playback.add(vec![output(1_900), output(2_100)]);
        playback.is_complete = true;
        assert_eq!(shown(&mut playback), [1_900]);
    }

    /// Risk: at a high speed parts are left out, or the end is never reached.
    #[test]
    fn it_plays_everything_at_any_speed_and_stops_at_the_end() {
        let mut playback = Playback::new();
        playback.add(vec![output(0), output(800), output(1_600)]);
        playback.is_complete = true;
        playback.speed = 8;
        assert_eq!(shown(&mut playback), [0]);
        assert_eq!(playback.wait(), Some(ms(100)));
        playback.advance(ms(150));
        assert_eq!(playback.position(), ms(1_200));
        // The screen is not drawn yet, so the time stands still.
        playback.advance(ms(150));
        assert_eq!(playback.position(), ms(1_200));
        assert_eq!(shown(&mut playback), [800]);
        playback.advance(ms(150));
        assert_eq!(shown(&mut playback), [1_600]);
        assert!(!playback.is_playing);
        assert!(playback.play(true));
        assert_eq!(shown(&mut playback), [0]);
    }
}
