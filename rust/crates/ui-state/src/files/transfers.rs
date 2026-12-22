//! Files on their way to a device or from it.

use labtether_client_core::files::LocalFile;

use super::{FilesState, size_words};
use crate::hub_action::Target;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferWay {
    Upload,
    Download,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferState {
    /// Others are on their way.
    Waiting,
    Running,
    /// A person stopped it, and the Hub has not said that it ended.
    Stopping,
    /// Since this Unix time.
    Done(i64),
    /// A file with this name is on the device already.
    Exists,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTransfer {
    pub id: u64,
    pub way: TransferWay,
    pub device: Target,
    pub name: String,
    /// On the device.
    pub path: String,
    /// On this computer.
    pub local: LocalFile,
    pub done: u64,
    pub size: u64,
    pub state: TransferState,
}

impl FileTransfer {
    pub const fn is_going_on(&self) -> bool {
        matches!(
            self.state,
            TransferState::Waiting | TransferState::Running | TransferState::Stopping
        )
    }

    /// How much has arrived, from 0 to 1.
    pub fn share(&self) -> f32 {
        if self.size == 0 {
            0.0
        } else {
            (self.done as f64 / self.size as f64) as f32
        }
    }

    /// "120.0 MB of 500.0 MB".
    pub fn progress_words(&self) -> String {
        format!("{} of {}", size_words(self.done), size_words(self.size))
    }
}

impl FilesState {
    pub fn transfer_mut(&mut self, id: u64) -> Option<&mut FileTransfer> {
        self.transfers.iter_mut().find(|it| it.id == id)
    }

    pub fn remove_transfer(&mut self, id: u64) -> Option<FileTransfer> {
        let place = self.transfers.iter().position(|it| it.id == id)?;
        Some(self.transfers.remove(place))
    }

    /// Clears the ones that a person has nothing left to do with.
    pub fn clear_done(&mut self) {
        self.transfers
            .retain(|it| !matches!(it.state, TransferState::Done(_)));
    }
}
