//! The end of a transfer in a browser. A page sees only the files that a person picked, and it
//! hands a whole file to the browser, which puts it where downloads go.

use std::time::Duration;

use js_sys::{Array, ArrayBuffer, Uint8Array};
use sha2::{Digest, Sha256};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{Blob, BlobPropertyBag, HtmlAnchorElement, Url};

use super::transfer::{TransferError, hex};
use crate::page_clock::sleep;

/// How long the browser may take to begin with a file that the page gave it.
const HANDED_OVER: Duration = Duration::from_secs(60);

/// A file that a person picked, or the name for one that comes from a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFile {
    name: String,
    picked: Option<web_sys::File>,
}

impl LocalFile {
    pub fn picked(file: web_sys::File) -> Self {
        Self {
            name: file.name(),
            picked: Some(file),
        }
    }

    pub fn to_download(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            picked: None,
        }
    }

    /// What is in it. `None` when it is larger than `most` bytes, not text or not readable.
    pub async fn text(&self, most: u64) -> Option<String> {
        let file = self.picked.as_ref()?;
        if file.size() > most as f64 {
            return None;
        }
        let bytes = JsFuture::from(file.array_buffer()).await.ok()?;
        let bytes = Uint8Array::new(&bytes.unchecked_into::<ArrayBuffer>());
        String::from_utf8(bytes.to_vec()).ok()
    }
}

pub fn local_name(file: &LocalFile) -> String {
    file.name.clone()
}

fn local(doing: &str, name: &str, error: &JsValue) -> TransferError {
    let why = error.dyn_ref::<js_sys::Error>().map(|error| {
        let words = String::from(error.message());
        format!(": {}", words.trim_end_matches('.'))
    });
    let why = why.unwrap_or_default();
    TransferError::Local(format!("Could not {doing} {name}{why}."))
}

/// A file that goes to a device, part by part.
pub(super) struct Source {
    file: web_sys::File,
    read: u64,
    hash: Sha256,
}

impl Source {
    /// Returns the size along with it.
    pub(super) async fn open(file: &LocalFile) -> Result<(Self, u64), TransferError> {
        let file = file.picked.clone().ok_or_else(|| {
            let message = format!("{} is not a file of this computer.", file.name);
            TransferError::Local(message)
        })?;
        let size = file.size() as u64;
        let hash = Sha256::new();
        let read = 0;
        Ok((Self { file, read, hash }, size))
    }

    /// The next `bytes` bytes.
    pub(super) async fn read(mut self, bytes: usize) -> Result<(Self, Vec<u8>), TransferError> {
        let name = self.file.name();
        let failed = |error: JsValue| local("read", &name, &error);
        let end = self.read + bytes as u64;
        let part = self
            .file
            .slice_with_f64_and_f64(self.read as f64, end as f64)
            .map_err(failed)?;
        let part = JsFuture::from(part.array_buffer()).await.map_err(failed)?;
        let part = Uint8Array::new(&part.unchecked_into::<ArrayBuffer>()).to_vec();
        if part.len() != bytes {
            let message = format!("{name} changed while it was read.");
            return Err(TransferError::Local(message));
        }
        self.read = end;
        self.hash.update(&part);
        Ok((self, part))
    }

    /// Of all that was read.
    pub(super) fn checksum(self) -> String {
        hex(self.hash)
    }
}

/// A file that comes from a device. The browser holds its parts, on the disk when they are
/// large, and forgets them unless the file is kept.
pub(super) struct Target {
    name: String,
    parts: Array,
    hash: Sha256,
}

impl Target {
    pub(super) async fn create(file: &LocalFile) -> Result<Self, TransferError> {
        Ok(Self {
            name: file.name.clone(),
            parts: Array::new(),
            hash: Sha256::new(),
        })
    }

    pub(super) async fn write(mut self, part: Vec<u8>) -> Result<Self, TransferError> {
        self.hash.update(&part);
        let part = Array::of1(&Uint8Array::from(part.as_slice()));
        let part = Blob::new_with_u8_array_sequence(&part)
            .map_err(|error| local("write", &self.name, &error))?;
        self.parts.push(&part);
        Ok(self)
    }

    /// Of all that was written.
    pub(super) fn checksum(&self) -> String {
        hex(self.hash.clone())
    }

    /// The file is whole, and the browser downloads it.
    pub(super) async fn keep(self) -> Result<(), TransferError> {
        self.hand_over()
            .map_err(|error| local("write", &self.name, &error))
    }

    fn hand_over(&self) -> Result<(), JsValue> {
        let options = BlobPropertyBag::new();
        // So the browser saves the file and does not show it.
        options.set_type("application/octet-stream");
        let whole = Blob::new_with_blob_sequence_and_options(&self.parts, &options)?;
        let document = web_sys::window().and_then(|window| window.document());
        let document = document.ok_or(JsValue::NULL)?;
        let link: HtmlAnchorElement = document.create_element("a")?.unchecked_into();
        let address = Url::create_object_url_with_blob(&whole)?;
        link.set_href(&address);
        link.set_download(&self.name);
        link.click();
        spawn_local(async move {
            sleep(HANDED_OVER).await;
            let _ = Url::revoke_object_url(&address);
        });
        Ok(())
    }
}
