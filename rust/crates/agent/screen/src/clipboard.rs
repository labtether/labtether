//! The clipboard of the session. It is read only while somebody may control the device.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use tokio::sync::broadcast;

#[cfg(target_os = "macos")]
use crate::macos::clipboard as system;
#[cfg(target_os = "windows")]
use crate::windows::clipboard as system;
#[cfg(target_os = "linux")]
use crate::x11::clipboard as system;

const LOOK_EVERY: Duration = Duration::from_millis(500);
/// Somebody who copies again and again wants the last text.
const WAITING_TEXTS: usize = 4;

pub struct Board(Arc<Inner>);

struct Inner {
    /// It stays, because on Linux the program that copied has to give the text to others.
    clipboard: Mutex<Option<arboard::Clipboard>>,
    copied: broadcast::Sender<String>,
    /// The text that a viewer sent last. It does not go back.
    from_viewer: Mutex<String>,
    is_watching: AtomicBool,
}

impl Default for Board {
    fn default() -> Self {
        Self(Arc::new(Inner {
            clipboard: Mutex::default(),
            copied: broadcast::Sender::new(WAITING_TEXTS),
            from_viewer: Mutex::default(),
            is_watching: AtomicBool::new(false),
        }))
    }
}

impl Board {
    /// Gets each text that somebody copies on the device from now on.
    pub fn watch(&self) -> broadcast::Receiver<String> {
        let texts = self.0.copied.subscribe();
        if !self.0.is_watching.swap(true, Ordering::AcqRel) {
            let inner = Arc::clone(&self.0);
            let thread = thread::Builder::new().name("labtether-copied".to_owned());
            if thread.spawn(move || inner.watch()).is_err() {
                self.0.is_watching.store(false, Ordering::Release);
            }
        }
        texts
    }

    pub fn set(&self, text: String) {
        let inner = Arc::clone(&self.0);
        // The system may take its time.
        tokio::task::spawn_blocking(move || {
            text.clone_into(&mut lock(&inner.from_viewer));
            inner.with(|clipboard| clipboard.set_text(text));
        });
    }
}

impl Inner {
    fn watch(&self) {
        let mut changes = match system::Changes::new() {
            Ok(changes) => changes,
            Err(error) => {
                log::warn!("copied text stays on this device: {error}");
                self.is_watching.store(false, Ordering::Release);
                return;
            }
        };
        loop {
            while self.copied.receiver_count() > 0 {
                if changes.wait(LOOK_EVERY) {
                    self.pass_on();
                }
            }
            self.is_watching.store(false, Ordering::Release);
            // Somebody may have come in just now and found a watch that was about to end.
            let is_needed = self.copied.receiver_count() > 0;
            if !is_needed || self.is_watching.swap(true, Ordering::AcqRel) {
                return;
            }
        }
    }

    fn pass_on(&self) {
        let Some(text) = self.with(arboard::Clipboard::get_text) else {
            return;
        };
        if !text.is_empty() && text != *lock(&self.from_viewer) {
            let _ = self.copied.send(text);
        }
    }

    fn with<T>(
        &self,
        work: impl FnOnce(&mut arboard::Clipboard) -> Result<T, arboard::Error>,
    ) -> Option<T> {
        let mut clipboard = lock(&self.clipboard);
        if clipboard.is_none() {
            *clipboard = arboard::Clipboard::new()
                .inspect_err(|error| log::warn!("no clipboard: {error}"))
                .ok();
        }
        // A picture or an empty clipboard is no text, and no news.
        work(clipboard.as_mut()?).ok()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
