//! The files of a device: lists, small changes, and files that go up or come down in parts.

#[cfg_attr(target_family = "wasm", path = "in_page.rs")]
#[cfg_attr(not(target_family = "wasm"), path = "on_disk.rs")]
mod local;
mod transfer;

use std::time::Duration;

use http::Method;
pub use labtether_protocol::{DeviceFile, DeviceFileKind, FileList};
pub use local::{LocalFile, local_name};
use serde::{Deserialize, Serialize};
use serde_json::json;
#[cfg(not(target_family = "wasm"))]
use tokio::time::timeout;
pub use transfer::TransferError;

use crate::endpoints::validate_path_segment;
#[cfg(target_family = "wasm")]
use crate::page_clock::timeout;
use crate::{ClientError, HubClient};

/// A little more than the Hub gives a device for the same request.
const QUICK: Duration = Duration::from_secs(40);
const LONG: Duration = Duration::from_secs(320);

/// The start of a text file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct TextPreview {
    pub path: String,
    pub size: u64,
    /// Unix time in seconds.
    pub modified: i64,
    pub text: String,
    /// The file is longer than `text`.
    pub truncated: bool,
}

fn files_path(asset_id: &str, rest: &str) -> Result<String, ClientError> {
    let asset_id = validate_path_segment(asset_id, "device")?;
    Ok(format!("api/v2/assets/{asset_id}/files/{rest}"))
}

/// Waits at most `limit`, so that a lost connection does not look like a slow device for ever.
async fn within<T>(
    limit: Duration,
    call: impl Future<Output = Result<T, ClientError>>,
) -> Result<T, ClientError> {
    timeout(limit, call)
        .await
        .unwrap_or_else(|_| Err(ClientError::Transport("no answer in time".to_owned())))
}

impl HubClient {
    /// The files in a folder. An empty path is the first folder that the device offers.
    pub async fn list_files(
        &self,
        asset_id: &str,
        path: &str,
        show_hidden: bool,
    ) -> Result<FileList, ClientError> {
        let body = json!({ "path": path, "show_hidden": show_hidden });
        self.ask_files(asset_id, "list", &body, QUICK).await
    }

    /// The files in a folder and below it with `text` in their names.
    pub async fn search_files(
        &self,
        asset_id: &str,
        path: &str,
        text: &str,
        show_hidden: bool,
    ) -> Result<FileList, ClientError> {
        let body = json!({ "path": path, "text": text, "show_hidden": show_hidden });
        self.ask_files(asset_id, "search", &body, QUICK).await
    }

    pub async fn preview_file(
        &self,
        asset_id: &str,
        path: &str,
    ) -> Result<TextPreview, ClientError> {
        let body = json!({ "path": path });
        self.ask_files(asset_id, "read", &body, QUICK).await
    }

    pub async fn make_folder(&self, asset_id: &str, path: &str) -> Result<(), ClientError> {
        let body = json!({ "path": path });
        self.ask_files(asset_id, "folder", &body, QUICK).await
    }

    /// Renames or moves a file or folder.
    pub async fn rename_file(
        &self,
        asset_id: &str,
        from: &str,
        to: &str,
    ) -> Result<(), ClientError> {
        let body = json!({ "from": from, "to": to });
        self.ask_files(asset_id, "rename", &body, QUICK).await
    }

    pub async fn copy_file(&self, asset_id: &str, from: &str, to: &str) -> Result<(), ClientError> {
        let body = json!({ "from": from, "to": to });
        self.ask_files(asset_id, "copy", &body, LONG).await
    }

    /// Deletes a file, or a folder with everything in it.
    pub async fn delete_file(&self, asset_id: &str, path: &str) -> Result<(), ClientError> {
        let body = json!({ "path": path });
        self.ask_files(asset_id, "delete", &body, LONG).await
    }

    async fn ask_files<Resp: for<'de> Deserialize<'de>>(
        &self,
        asset_id: &str,
        what: &str,
        body: &impl Serialize,
        limit: Duration,
    ) -> Result<Resp, ClientError> {
        let path = files_path(asset_id, what)?;
        within(limit, self.send_json(Method::POST, &path, Some(body))).await
    }
}
