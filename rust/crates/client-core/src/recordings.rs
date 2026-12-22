//! Recordings of terminals and remote screens: their list, and what was on the screen when.
//!
//! The Hub writes and the player reads [`RecordingEvent`]. Typed input is never one of them.

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

pub const RECORDINGS_PATH: &str = "api/v2/recordings";

/// A recording from `GET /api/v2/recordings`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingRecord {
    pub id: String,
    /// `terminal` or `remote_view`.
    pub kind: String,
    pub asset_id: String,
    /// The name of the device at that time.
    pub asset_name: String,
    /// Who had the session.
    pub actor: String,
    pub started_unix: i64,
    pub duration_ms: u64,
    /// What it takes in the database.
    pub bytes: u64,
    /// Empty while it goes on. `finished` with the session, or before it: `size_limit`,
    /// `space_limit`, `too_fast`, `unknown_picture`, `failed` or `hub_stopped`.
    pub end: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingSettings {
    /// Whether new sessions are recorded.
    pub enabled: bool,
    /// Older recordings are deleted.
    pub keep_days: i64,
    /// The oldest recordings are deleted when all of them need more.
    pub max_size_mb: i64,
}

/// The answer of `GET /api/v2/recordings`, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingList {
    pub recordings: Vec<RecordingRecord>,
    pub settings: RecordingSettings,
    /// What all recordings take in the database.
    pub used_bytes: u64,
}

/// One change of the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingEvent {
    /// Milliseconds since the start of the session.
    pub at_ms: u32,
    pub what: Recorded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// Bytes that the session sent to the screen of the person.
    Output(Vec<u8>),
    /// The window of a terminal, in characters.
    Size { columns: u16, rows: u16 },
}

const OUTPUT: u8 = 0;
const SIZE: u8 = 1;
/// Kind, time and length.
const HEAD: usize = 9;

impl RecordingEvent {
    /// Adds this event to the end of `bytes`.
    pub fn write(&self, bytes: &mut Vec<u8>) {
        let mut size = [0; 4];
        let (kind, body): (u8, &[u8]) = match &self.what {
            Recorded::Output(output) => (OUTPUT, output),
            Recorded::Size { columns, rows } => {
                size[..2].copy_from_slice(&columns.to_le_bytes());
                size[2..].copy_from_slice(&rows.to_le_bytes());
                (SIZE, &size)
            }
        };
        bytes.push(kind);
        bytes.extend_from_slice(&self.at_ms.to_le_bytes());
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(body);
    }

    /// Reads whole events. `None` when `bytes` is something else.
    pub fn read_all(mut bytes: &[u8]) -> Option<Vec<Self>> {
        let mut events = Vec::new();
        while !bytes.is_empty() {
            let (head, rest) = bytes.split_at_checked(HEAD)?;
            let number = |at: usize| head[at..at + 4].try_into().map(u32::from_le_bytes).ok();
            let (at_ms, length) = (number(1)?, number(5)? as usize);
            let (body, rest) = rest.split_at_checked(length)?;
            let what = match (head[0], body) {
                (OUTPUT, output) => Recorded::Output(output.to_vec()),
                (SIZE, &[a, b, c, d]) => Recorded::Size {
                    columns: u16::from_le_bytes([a, b]),
                    rows: u16::from_le_bytes([c, d]),
                },
                _ => return None,
            };
            events.push(Self { at_ms, what });
            bytes = rest;
        }
        Some(events)
    }
}

/// Some of the events of a recording.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordingPart {
    pub events: Vec<RecordingEvent>,
    /// Where the rest begins. `None` at the end.
    pub next: Option<u32>,
}

/// Stands for no next part.
const NO_MORE: u32 = u32::MAX;

/// The start of an answer of the Hub, before the events: which part to ask for next.
pub const fn recording_answer_head(next: Option<u32>) -> [u8; 4] {
    match next {
        Some(next) => next.to_le_bytes(),
        None => NO_MORE.to_le_bytes(),
    }
}

#[derive(Serialize)]
struct NewValue {
    value: SettingValue,
}

#[derive(Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
enum SettingValue {
    Integer(i64),
    Boolean(bool),
}

impl HubClient {
    /// Reads events from part `from` on, 0 for the start.
    pub async fn read_recording(&self, id: &str, from: u32) -> Result<RecordingPart, ClientError> {
        let path = format!("{}/events?from={from}", recording_path(id)?);
        let answer = self.read_bytes(&path).await?;
        let unreadable = || ClientError::Transport("the recording cannot be read".to_owned());
        let (next, events) = answer.split_first_chunk::<4>().ok_or_else(unreadable)?;
        let next = u32::from_le_bytes(*next);
        Ok(RecordingPart {
            events: RecordingEvent::read_all(events).ok_or_else(unreadable)?,
            next: (next != NO_MORE).then_some(next),
        })
    }

    pub async fn delete_recording(&self, id: &str) -> Result<(), ClientError> {
        self.send_json(Method::DELETE, &recording_path(id)?, None::<&()>)
            .await
    }

    /// Saves what differs from `now`. Recording itself is turned on last and off first.
    pub async fn change_recording_settings(
        &self,
        now: RecordingSettings,
        wanted: RecordingSettings,
    ) -> Result<(), ClientError> {
        let switch = ("enabled", SettingValue::Boolean(wanted.enabled));
        let days = ("keep_days", SettingValue::Integer(wanted.keep_days));
        let size = ("max_size_mb", SettingValue::Integer(wanted.max_size_mb));
        let switched = now.enabled != wanted.enabled;
        let mut changes = vec![
            (now.keep_days != wanted.keep_days, days),
            (now.max_size_mb != wanted.max_size_mb, size),
        ];
        let place = if wanted.enabled { changes.len() } else { 0 };
        changes.insert(place, (switched, switch));
        for (changed, (name, value)) in changes {
            if changed {
                let path = format!("api/v2/settings/recordings.{name}");
                let body = NewValue { value };
                let _: serde_json::Value =
                    self.send_json(Method::PATCH, &path, Some(&body)).await?;
            }
        }
        Ok(())
    }
}

fn recording_path(id: &str) -> Result<String, ClientError> {
    let id = validate_path_segment(id, "recording id")?;
    Ok(format!("{RECORDINGS_PATH}/{id}"))
}

#[cfg(test)]
mod tests {
    use super::{Recorded, RecordingEvent};

    /// Risk: a recording plays back something else than what was on the screen, or a damaged
    /// one crashes the player.
    #[test]
    fn events_come_back_as_they_were_and_damaged_ones_do_not() {
        let output = |at_ms, bytes: &[u8]| RecordingEvent {
            at_ms,
            what: Recorded::Output(bytes.to_vec()),
        };
        let size = Recorded::Size {
            columns: 132,
            rows: 43,
        };
        let events = vec![
            RecordingEvent {
                at_ms: 0,
                what: size,
            },
            output(12, b"\x1b[31m\0\xff"),
            output(u32::MAX, b""),
        ];
        let mut bytes = Vec::new();
        for event in &events {
            event.write(&mut bytes);
        }
        assert_eq!(RecordingEvent::read_all(&bytes), Some(events));
        for damaged in [
            &bytes[..bytes.len() - 1],
            &[7; 9],
            b"\x00\0\0\0\0\xff\xff\xff\xff",
        ] {
            assert_eq!(RecordingEvent::read_all(damaged), None);
        }
    }
}
