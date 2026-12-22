//! Hands the picture of an open screen to its recording.

use std::sync::{Mutex, PoisonError};

use labtether_rfb::PictureOnly;

use super::session::Session;
use crate::recordings::{Recorder, RecordingKind, Recordings};

/// Empty until the person is signed in to the screen server, and without a recording.
#[derive(Default)]
pub(super) struct ScreenRecorder(Mutex<Option<(Recorder, PictureOnly)>>);

impl ScreenRecorder {
    pub async fn start(&self, session: &Session) {
        let recordings = session.state.recordings.as_ref();
        let Some(recordings) = recordings.filter(|_| session.is_recorded) else {
            return;
        };
        let recorder = Recordings::start(
            recordings,
            RecordingKind::RemoteView,
            &session.device,
            &session.actor,
        );
        let started = recorder.await.map(|new| (new, PictureOnly::default()));
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = started;
    }

    /// Bytes from the screen server.
    pub fn picture(&self, bytes: &[u8]) {
        let mut recording = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((recorder, picture)) = recording.as_mut() else {
            return;
        };
        match picture.pass(bytes) {
            Ok(picture) => recorder.output(&picture),
            Err(_) => {
                recorder.stop_at_unknown_picture();
                *recording = None;
            }
        }
    }
}
