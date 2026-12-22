//! The files that are on their way, and what ends each of them.
//!
//! A transfer ends once: finished, stopped, failed, or left alone for too long. Whoever ends it
//! writes the one entry in the audit log.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use labtether_protocol::{FileRequest, MAX_FILE_TRANSFER_IDLE_SECS, MAX_FILE_TRANSFERS};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard as AsyncMutexGuard};

use super::FilesApiState;
use super::ask::Device;
use crate::access::{self, Caller};
use crate::http_util::{ApiError, random_id};

const MAX_OPEN: usize = 32;
const IDLE: Duration = Duration::from_secs(MAX_FILE_TRANSFER_IDLE_SECS);
const CLOSE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// From the device.
    Download,
    /// To the device.
    Upload,
}

impl Way {
    const fn action(self) -> &'static str {
        match self {
            Self::Download => "file.download",
            Self::Upload => "file.upload",
        }
    }
}

/// One file on its way.
pub(super) struct Transfer {
    pub(super) id: String,
    pub(super) device: Device,
    pub(super) path: String,
    way: Way,
    /// Person and key. Nobody else can go on with it.
    owner: (String, Option<String>),
    actor: String,
    /// Held while a part is on its way.
    progress: AsyncMutex<Progress>,
    /// Counts requests, so that the watcher sees whether any came.
    seen: AtomicU64,
}

#[derive(Debug, Default)]
pub(super) struct Progress {
    pub(super) size: u64,
    pub(super) position: u64,
}

impl Transfer {
    /// Takes the transfer for one part.
    pub(super) fn begin(&self) -> Result<AsyncMutexGuard<'_, Progress>, ApiError> {
        self.seen.fetch_add(1, Ordering::Relaxed);
        self.progress.try_lock().map_err(|_| {
            ApiError::conflict("Another part of this file is on its way.").with_code("busy")
        })
    }
}

#[derive(Clone, Default)]
pub(super) struct Transfers(Arc<Mutex<HashMap<String, Arc<Transfer>>>>);

impl Transfers {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<Transfer>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn owner() -> (String, Option<String>) {
    let caller = access::current().unwrap_or_else(Caller::hub_token);
    (caller.id, caller.key_id)
}

fn gone() -> ApiError {
    ApiError::not_found("This transfer has ended.").with_code("changed")
}

impl FilesApiState {
    /// Takes a place for a transfer. It ends by itself when nothing comes for it.
    pub(super) fn begin_transfer(
        &self,
        way: Way,
        device: Device,
        path: String,
    ) -> Result<Arc<Transfer>, ApiError> {
        let transfer = Arc::new(Transfer {
            id: random_id("file"),
            device,
            path,
            way,
            owner: owner(),
            actor: access::actor(),
            progress: AsyncMutex::default(),
            seen: AtomicU64::new(0),
        });
        {
            let mut open = self.transfers.lock();
            let to_device = open
                .values()
                .filter(|it| it.device.id == transfer.device.id);
            if open.len() >= MAX_OPEN || to_device.count() >= MAX_FILE_TRANSFERS {
                let message = "Too many files are on their way. Wait until one is done.";
                return Err(ApiError::too_many_requests(message).with_code("busy"));
            }
            open.insert(transfer.id.clone(), Arc::clone(&transfer));
        }
        tokio::spawn(self.clone().end_when_left(Arc::clone(&transfer)));
        Ok(transfer)
    }

    /// Finds the transfer that this caller began.
    pub(super) fn transfer(
        &self,
        way: Way,
        asset_id: &str,
        id: &str,
    ) -> Result<Arc<Transfer>, ApiError> {
        let open = self.transfers.lock();
        let transfer = open.get(id).filter(|it| {
            it.way == way
                && it.owner == owner()
                && it.device.id == labtether_protocol::canonical_enrollment_asset_id(asset_id)
        });
        transfer.cloned().ok_or_else(gone)
    }

    /// Ends a transfer and records how. Does nothing when it has ended already.
    pub(super) async fn end(&self, transfer: &Transfer, done: Result<u64, &ApiError>) {
        if self.transfers.lock().remove(&transfer.id).is_none() {
            return;
        }
        if done.is_err() {
            let close = FileRequest::Close {
                transfer: transfer.id.clone(),
            };
            // A device that is gone has closed it by itself.
            let _ = self.ask(&transfer.device, close, CLOSE).await;
        }
        let what = match done {
            Ok(size) => format!("{} ({size} bytes)", transfer.path),
            Err(_) => transfer.path.clone(),
        };
        self.record(
            &transfer.actor,
            transfer.way.action(),
            &transfer.device,
            &what,
            done.as_ref().map_err(|err| *err),
        )
        .await;
    }

    /// Ends a transfer after an error, also when the client is gone by then.
    pub(super) fn fail(&self, transfer: &Arc<Transfer>, err: ApiError) -> ApiError {
        let (state, transfer, why) = (self.clone(), Arc::clone(transfer), err.clone());
        tokio::spawn(async move { state.end(&transfer, Err(&why)).await });
        err
    }

    async fn end_when_left(self, transfer: Arc<Transfer>) {
        let mut seen = 0;
        loop {
            tokio::time::sleep(IDLE).await;
            if !self.transfers.lock().contains_key(&transfer.id) {
                return;
            }
            let now = transfer.seen.load(Ordering::Relaxed);
            // A part that is still on its way holds the progress.
            if now == seen && transfer.progress.try_lock().is_ok() {
                break;
            }
            seen = now;
        }
        let why = ApiError::gateway_timeout("Nothing came for two minutes.");
        self.end(&transfer, Err(&why)).await;
    }
}
