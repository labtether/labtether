//! Recordings of terminals and remote screens.
//!
//! What opens a session asks [`Recordings::start`] once and gives the [`Recorder`] everything
//! that goes to the screen of the person. The recording ends when the recorder is dropped.
//! Typed input never comes here. Everything is encrypted with the key of the Hub.

mod keeper;
mod recorder;
mod routes;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use labtether_client_core::recordings::{RecordingRecord, RecordingSettings};
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::operations::{RuntimeSettingsStore, SettingKey, SettingValue};
use labtether_hub_core::secrets::secret_aad;
use labtether_hub_db::pg_recordings::{PgRecording, PgRecordings};
use labtether_hub_db::unix_now;

use crate::audit_log::AuditLog;
use crate::data_key::{DataKey, KeySlot};
use crate::devices::Devices;
use crate::http_util::{ApiError, random_id};
use crate::pg_backing::PgHubRepos;

pub use recorder::Recorder;
pub(crate) use routes::router;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingKind {
    Terminal,
    RemoteView,
}

impl RecordingKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::RemoteView => "remote_view",
        }
    }
}

/// Shared handle on all recordings.
#[derive(Clone)]
pub struct Recordings {
    inner: Arc<Inner>,
}

struct Inner {
    /// Without a database nothing is recorded.
    pg: Option<PgRecordings>,
    key: KeySlot,
    settings: Arc<RwLock<RuntimeSettingsStore>>,
    devices: Devices,
    audit: AuditLog,
    tokens: Arc<TokenRegistry>,
    /// Who looked at which recording when, so that the audit log gets one line for it.
    watched: Mutex<HashMap<(String, String), i64>>,
    /// Sample recording metadata shown in read-only demo mode.
    demo: RwLock<Vec<RecordingRecord>>,
}

impl fmt::Debug for Recordings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Recordings")
    }
}

impl Recordings {
    pub(crate) fn new(
        pg: Option<&Arc<PgHubRepos>>,
        key: KeySlot,
        settings: Arc<RwLock<RuntimeSettingsStore>>,
        devices: Devices,
        audit: AuditLog,
        tokens: Arc<TokenRegistry>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                pg: pg.map(|pg| PgRecordings::new(pg.pool().clone())),
                key,
                settings,
                devices,
                audit,
                tokens,
                watched: Mutex::default(),
                demo: RwLock::default(),
            }),
        }
    }

    pub(crate) fn set_demo_records(&self, records: Vec<RecordingRecord>) {
        *self
            .inner
            .demo
            .write()
            .unwrap_or_else(PoisonError::into_inner) = records;
    }

    pub(super) fn demo_records(&self) -> Vec<RecordingRecord> {
        self.inner
            .demo
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn settings(&self) -> RecordingSettings {
        let settings = self.inner.settings.read();
        let settings = settings.unwrap_or_else(PoisonError::into_inner);
        let number = |key| match settings.get(key).value {
            SettingValue::Integer(number) => number,
            SettingValue::Boolean(_) => 0,
        };
        RecordingSettings {
            enabled: settings.get(SettingKey::RecordSessions).value == SettingValue::Boolean(true),
            keep_days: number(SettingKey::KeepRecordingsDays),
            max_size_mb: number(SettingKey::MaxRecordingsMb),
        }
    }

    /// Whether a session that starts now is recorded.
    pub fn are_on(&self) -> bool {
        self.inner.pg.is_some()
            && self.settings().enabled
            && matches!(self.inner.key.get(), DataKey::Ready(_))
    }

    /// Starts to record a session of `actor` on a device. `None` when it is not recorded: an
    /// admin has not turned it on, or the database refused, which does not stop the session.
    /// The person must see that it is recorded when there is a recorder.
    pub async fn start(
        &self,
        kind: RecordingKind,
        asset_id: &str,
        actor: &str,
    ) -> Option<Recorder> {
        if !self.are_on() {
            return None;
        }
        let device = self.inner.devices.find(asset_id).await;
        let name = device.map(|device| device.name);
        let name = name.filter(|name| !name.trim().is_empty());
        let recording = PgRecording {
            id: random_id("rec"),
            kind: kind.as_str().to_owned(),
            asset_id: asset_id.to_owned(),
            asset_name: name.unwrap_or_else(|| asset_id.to_owned()),
            actor: actor.to_owned(),
            started_unix: unix_now(),
            duration_ms: 0,
            bytes: 0,
            parts: 0,
            end_reason: String::new(),
        };
        let inserted = self.inner.pg.as_ref()?.insert(&recording).await;
        if let Err(err) = inserted {
            eprintln!("labtether-hub: a session is not recorded: {err}");
            return None;
        }
        Some(Recorder::start(self.clone(), recording.id))
    }

    /// Closes the recordings that a stopped Hub left open.
    pub(crate) async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.inner.pg else {
            return Ok(());
        };
        let ended = pg.end_all("hub_stopped").await;
        ended.map_err(|err| format!("close recordings: {err}"))
    }

    /// Whether the database holds something that only the Hub's own key opens.
    pub(crate) async fn exist(&self) -> Result<bool, String> {
        let Some(pg) = &self.inner.pg else {
            return Ok(false);
        };
        let any = pg.list(1).await.map_err(|err| err.to_string())?;
        Ok(!any.is_empty())
    }

    fn pg(&self) -> Result<&PgRecordings, ApiError> {
        let pg = self.inner.pg.as_ref();
        pg.ok_or_else(|| ApiError::not_found("This recording does not exist."))
    }
}

/// Ties what is encrypted to its place, so that parts cannot be swapped in the database.
fn place(id: &str, part: i32) -> Option<String> {
    secret_aad("session-recording", &format!("{id}/{part}"), 1).ok()
}

fn failed(err: &impl fmt::Display) -> ApiError {
    eprintln!("labtether-hub: recordings: {err}");
    ApiError::internal("The Hub could not read its database.")
}
