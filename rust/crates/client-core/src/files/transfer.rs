//! Sends a file to a device, or fetches one, in parts.
//!
//! Both ways end with a checksum. A download is written beside its target and takes its name
//! only when the checksum is right.

use std::time::Duration;

use http::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use thiserror::Error;

use super::local::{LocalFile, Source, Target};
use super::{LONG, QUICK, files_path, within};
use crate::{ClientError, HubClient, RawHttpHeader, RawHttpResponse};

const PART: Duration = Duration::from_secs(90);
const GIVE_UP: Duration = Duration::from_secs(5);
/// What the Hub takes in one request, should it name something larger.
const MAX_PART_BYTES: usize = 2 * 1024 * 1024;

/// Why a file did not get to the other side. Nothing unfinished is left there.
#[derive(Debug, Error)]
pub enum TransferError {
    #[error(transparent)]
    Hub(#[from] ClientError),
    /// The file on this computer, in a sentence.
    #[error("{0}")]
    Local(String),
    /// The two checksums differ.
    #[error("{0} did not arrive whole.")]
    Damaged(String),
    /// The person stopped it.
    #[error("Stopped.")]
    Stopped,
}

#[derive(Debug, Deserialize)]
struct Opened {
    id: String,
    size: u64,
    part_bytes: usize,
}

#[derive(Debug, Deserialize)]
struct Finished {
    sha256: String,
}

/// Which transfer to give up when it does not finish.
struct Open<'a> {
    client: &'a HubClient,
    path: String,
}

impl Open<'_> {
    /// Tells the Hub at once instead of leaving the transfer until it is too old.
    async fn give_up(&self) {
        let call = self
            .client
            .send_json::<(), ()>(Method::DELETE, &self.path, None);
        let _ = within(GIVE_UP, call).await;
    }
}

pub(super) fn hex(hash: Sha256) -> String {
    let digest = hash.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl HubClient {
    /// Sends `source` to `path` on a device. `progress` hears how many bytes of how many
    /// arrived, and the transfer ends when `stop` does.
    pub async fn upload_file(
        &self,
        asset_id: &str,
        source: &LocalFile,
        path: &str,
        overwrite: bool,
        progress: impl Fn(u64, u64),
        stop: impl Future<Output = ()>,
    ) -> Result<(), TransferError> {
        let (mut source, size) = Source::open(source).await?;
        let uploads = files_path(asset_id, "uploads")?;
        let body = json!({ "path": path, "size": size, "overwrite": overwrite });
        let opened: Opened = self.open(&uploads, &body).await?;
        let open = Open {
            client: self,
            path: format!("{uploads}/{}", opened.id),
        };
        let part_bytes = opened.part_bytes.clamp(1, MAX_PART_BYTES);
        let send = async {
            let mut sent = 0;
            progress(sent, size);
            while sent < size {
                let left = usize::try_from(size - sent).unwrap_or(usize::MAX);
                let part;
                (source, part) = source.read(part_bytes.min(left)).await?;
                let target = format!("{}?offset={sent}", open.path);
                self.send_part("PUT", &target, Some(&part)).await?;
                sent += part.len() as u64;
                progress(sent, size);
            }
            let body = json!({ "sha256": source.checksum() });
            self.finish(&open.path, &body).await?;
            Ok(())
        };
        ends_with(&open, send, stop).await
    }

    /// Fetches `path` from a device into the file `target`, which it replaces.
    pub async fn download_file(
        &self,
        asset_id: &str,
        path: &str,
        target: &LocalFile,
        progress: impl Fn(u64, u64),
        stop: impl Future<Output = ()>,
    ) -> Result<(), TransferError> {
        let mut target = Target::create(target).await?;
        let downloads = files_path(asset_id, "downloads")?;
        let opened: Opened = self.open(&downloads, &json!({ "path": path })).await?;
        let open = Open {
            client: self,
            path: format!("{downloads}/{}", opened.id),
        };
        let size = opened.size;
        let fetch = async {
            let mut got = 0;
            progress(got, size);
            while got < size {
                let source = format!("{}?offset={got}", open.path);
                let part = self.send_part("GET", &source, None).await?;
                got += part.len() as u64;
                if part.is_empty() || got > size {
                    return Err(TransferError::Damaged(path.to_owned()));
                }
                target = target.write(part).await?;
                progress(got, size);
            }
            let finished = self.finish(&open.path, &json!({})).await?;
            if finished.sha256 != target.checksum() {
                return Err(TransferError::Damaged(path.to_owned()));
            }
            target.keep().await
        };
        ends_with(&open, fetch, stop).await
    }

    async fn open(&self, path: &str, body: &impl Serialize) -> Result<Opened, ClientError> {
        within(QUICK * 2, self.send_json(Method::POST, path, Some(body))).await
    }

    async fn finish(&self, path: &str, body: &impl Serialize) -> Result<Finished, ClientError> {
        let path = format!("{path}/finish");
        within(LONG, self.send_json(Method::POST, &path, Some(body))).await
    }

    async fn send_part(
        &self,
        method: &str,
        path: &str,
        part: Option<&[u8]>,
    ) -> Result<Vec<u8>, ClientError> {
        let headers = [RawHttpHeader {
            name: "content-type".to_owned(),
            value: "application/octet-stream".to_owned(),
        }];
        let path = format!("/{path}");
        let call = self.send_raw_request(method, &path, &headers, part, MAX_PART_BYTES);
        let RawHttpResponse { status, body, .. } = within(PART, call).await?;
        match status {
            200..=299 => Ok(body),
            401 => Err(ClientError::Unauthorized),
            _ => Err(ClientError::HttpStatus {
                status,
                message: String::from_utf8_lossy(&body).trim().to_owned(),
            }),
        }
    }
}

/// Runs a transfer until it is done or `stop` ends, and gives it up when it did not finish.
async fn ends_with(
    open: &Open<'_>,
    transfer: impl Future<Output = Result<(), TransferError>>,
    stop: impl Future<Output = ()>,
) -> Result<(), TransferError> {
    let done = tokio::select! {
        biased;
        done = transfer => done,
        () = stop => Err(TransferError::Stopped),
    };
    if done.is_err() {
        open.give_up().await;
    }
    done
}
