//! The files of devices, on the thread that talks to the Hub. Each request runs by itself, so a
//! large file does not hold up the pages.

use std::collections::HashMap;
use std::future::pending;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use labtether_client_core::ClientError;
use labtether_client_core::files::{FileList, LocalFile, TextPreview, TransferError};
use labtether_ui_state::HubFailure;
use labtether_ui_state::files::{FileChange, FolderQuestion, TransferWay};
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::live::{Hub, HubUpdate};
use crate::tasks::{spawn, time::Instant};

/// Files on their way at the same time. The others wait.
const AT_ONCE: usize = 2;
/// How often a transfer says how far it is.
const PROGRESS_PAUSE: Duration = Duration::from_millis(100);

/// What the Files page asks for. The number comes back with the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileCommand {
    Open {
        number: u64,
        device: String,
        question: FolderQuestion,
        show_hidden: bool,
    },
    Preview {
        number: u64,
        device: String,
        path: String,
    },
    Change {
        number: u64,
        device: String,
        change: FileChange,
    },
    Transfer {
        number: u64,
        device: String,
        way: TransferWay,
        /// On the device.
        path: String,
        /// On this computer.
        local: LocalFile,
        /// Replace a file on the device.
        overwrite: bool,
    },
    /// Stops a transfer.
    Stop(u64),
}

/// What the Hub answered to a [`FileCommand`].
#[derive(Debug)]
pub enum FileUpdate {
    Folder(u64, Result<FileList, HubFailure>),
    Preview(u64, Result<TextPreview, HubFailure>),
    Changed(u64, Result<(), HubFailure>),
    /// How many bytes of how many have arrived.
    Progress(u64, u64, u64),
    Transferred(u64, Result<(), NotTransferred>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotTransferred {
    Stopped,
    /// The device has a file with this name.
    Exists,
    Failed(HubFailure),
}

impl FileCommand {
    /// The answer while the Hub cannot be asked.
    pub(crate) fn refused(self, failure: HubFailure) -> Option<FileUpdate> {
        Some(match self {
            Self::Open { number, .. } => FileUpdate::Folder(number, Err(failure)),
            Self::Preview { number, .. } => FileUpdate::Preview(number, Err(failure)),
            Self::Change { number, .. } => FileUpdate::Changed(number, Err(failure)),
            Self::Transfer { number, .. } => {
                FileUpdate::Transferred(number, Err(NotTransferred::Failed(failure)))
            }
            Self::Stop(_) => return None,
        })
    }
}

pub(crate) struct LiveFiles {
    places: Arc<Semaphore>,
    /// Transfers that a person may still stop.
    stops: HashMap<u64, oneshot::Sender<()>>,
}

impl LiveFiles {
    pub(crate) fn new() -> Self {
        Self {
            places: Arc::new(Semaphore::new(AT_ONCE)),
            stops: HashMap::new(),
        }
    }

    pub(crate) fn take(
        &mut self,
        command: FileCommand,
        hub: &Hub,
        updates: &mpsc::UnboundedSender<HubUpdate>,
    ) {
        let mut stopped = None;
        match &command {
            FileCommand::Stop(number) => {
                if let Some(stop) = self.stops.remove(number) {
                    let _ = stop.send(());
                }
                return;
            }
            FileCommand::Transfer { number, .. } => {
                let (stop, stopping) = oneshot::channel();
                self.stops.retain(|_, stop| !stop.is_closed());
                self.stops.insert(*number, stop);
                stopped = Some(stopping);
            }
            _ => {}
        }
        let (hub, updates, places) = (hub.clone(), updates.clone(), Arc::clone(&self.places));
        spawn(async move {
            let update = run(command, &hub, &updates, &places, stopped).await;
            if let Some(update) = update {
                let _ = updates.send(HubUpdate::Files(update));
            }
        });
    }
}

async fn run(
    command: FileCommand,
    hub: &Hub,
    updates: &mpsc::UnboundedSender<HubUpdate>,
    places: &Semaphore,
    stopped: Option<oneshot::Receiver<()>>,
) -> Option<FileUpdate> {
    let client = &hub.client;
    Some(match command {
        FileCommand::Open {
            number,
            device,
            question: FolderQuestion { path, text },
            show_hidden,
        } => {
            let list = match text {
                Some(text) => {
                    client
                        .search_files(&device, &path, &text, show_hidden)
                        .await
                }
                None => client.list_files(&device, &path, show_hidden).await,
            };
            FileUpdate::Folder(number, explained(hub, list).await)
        }
        FileCommand::Preview {
            number,
            device,
            path,
        } => {
            let text = client.preview_file(&device, &path).await;
            FileUpdate::Preview(number, explained(hub, text).await)
        }
        FileCommand::Change {
            number,
            device,
            change,
        } => {
            let done = match &change {
                FileChange::NewFolder(path) => client.make_folder(&device, path).await,
                FileChange::Rename { from, to } => client.rename_file(&device, from, to).await,
                FileChange::Copy { from, to } => client.copy_file(&device, from, to).await,
                FileChange::Delete(path) => client.delete_file(&device, path).await,
            };
            FileUpdate::Changed(number, explained(hub, done).await)
        }
        FileCommand::Transfer {
            number,
            device,
            way,
            path,
            local,
            overwrite,
        } => {
            let mut stop = pin!(async {
                let asked = match stopped {
                    Some(stopped) => stopped.await.is_ok(),
                    None => false,
                };
                if !asked {
                    pending::<()>().await;
                }
            });
            let place = tokio::select! {
                place = places.acquire() => place.ok(),
                () = &mut stop => None,
            };
            let done = if place.is_none() {
                Err(TransferError::Stopped)
            } else {
                let said = Mutex::new(None::<Instant>);
                let progress = |done, size| {
                    let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
                    let is_due = said.is_none_or(|at| at.elapsed() >= PROGRESS_PAUSE);
                    if is_due || done == size {
                        *said = Some(Instant::now());
                        let update = FileUpdate::Progress(number, done, size);
                        let _ = updates.send(HubUpdate::Files(update));
                    }
                };
                match way {
                    TransferWay::Upload => {
                        client
                            .upload_file(&device, &local, &path, overwrite, progress, stop)
                            .await
                    }
                    TransferWay::Download => {
                        client
                            .download_file(&device, &path, &local, progress, stop)
                            .await
                    }
                }
            };
            let done = match done {
                Ok(()) => Ok(()),
                Err(TransferError::Stopped) => Err(NotTransferred::Stopped),
                Err(TransferError::Hub(error)) => {
                    if error.hub_code().as_deref() == Some("exists") {
                        Err(NotTransferred::Exists)
                    } else {
                        Err(NotTransferred::Failed(hub.explain(&error).await))
                    }
                }
                Err(error @ (TransferError::Local(_) | TransferError::Damaged(_))) => {
                    let sentence = HubFailure::Said(error.to_string());
                    Err(NotTransferred::Failed(sentence))
                }
            };
            FileUpdate::Transferred(number, done)
        }
        FileCommand::Stop(_) => return None,
    })
}

async fn explained<T>(hub: &Hub, answer: Result<T, ClientError>) -> Result<T, HubFailure> {
    match answer {
        Ok(answer) => Ok(answer),
        Err(error) => Err(hub.explain(&error).await),
    }
}
