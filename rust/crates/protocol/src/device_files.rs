//! What a v3 Hub asks an agent about its files, and what the agent answers.
//!
//! Each request has its own ID in the frame around it. A transfer sends a file in parts: it is
//! opened under an ID that the Hub makes up, and it ends when it is finished or closed, when the
//! connection is lost, or after [`MAX_FILE_TRANSFER_IDLE_SECS`] without a request.

use serde::{Deserialize, Serialize};

/// The capability of an agent that answers [`FileRequest`].
pub const FILES_CAPABILITY: &str = "files";
/// Most bytes of a file in one frame, before they are written as Base64.
pub const MAX_FILE_PART_BYTES: usize = 128 * 1024;
/// Most files and folders in one listing.
pub const MAX_LISTED_FILES: usize = 20_000;
/// Longest path in a request.
pub const MAX_FILE_PATH_BYTES: usize = 4_096;
/// Files that one device sends or receives at the same time.
pub const MAX_FILE_TRANSFERS: usize = 8;
pub const MAX_FILE_TRANSFER_IDLE_SECS: u64 = 120;

/// One thing the Hub asks for. A path that is empty means the first folder the agent offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum FileRequest {
    List {
        path: String,
        #[serde(default)]
        show_hidden: bool,
    },
    Search {
        path: String,
        /// Part of a name, or a pattern with `*` and `?`.
        text: String,
        #[serde(default)]
        show_hidden: bool,
    },
    /// The first bytes of a file.
    Peek {
        path: String,
        length: usize,
    },
    MakeFolder {
        path: String,
    },
    /// Renames or moves.
    Rename {
        from: String,
        to: String,
    },
    Copy {
        from: String,
        to: String,
    },
    Delete {
        path: String,
    },
    OpenRead {
        transfer: String,
        path: String,
    },
    /// The next bytes. `offset` must be where the last read ended.
    Read {
        transfer: String,
        offset: u64,
        length: usize,
    },
    OpenWrite {
        transfer: String,
        path: String,
        size: u64,
        /// Whether a file that is there already may be replaced.
        #[serde(default)]
        overwrite: bool,
    },
    /// The next bytes, as Base64.
    Write {
        transfer: String,
        offset: u64,
        data: String,
    },
    /// Ends a transfer after its last byte. A written file takes its name only when it has the
    /// announced size and this checksum.
    Finish {
        transfer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
    },
    /// Gives a transfer up. What was written of it is removed.
    Close {
        transfer: String,
    },
}

/// The answer to one [`FileRequest`]. Long lists come in several answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum FileAnswer {
    Files(FileList),
    Peeked {
        size: u64,
        modified: i64,
        /// Base64.
        data: String,
    },
    Done,
    Opened {
        size: u64,
        modified: i64,
    },
    /// Base64.
    Data {
        data: String,
    },
    Finished {
        size: u64,
        sha256: String,
    },
    Failed(FileFailure),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileList {
    /// The folder, cleaned: no `..` and no double slash.
    pub path: String,
    /// The folder above which this agent offers nothing.
    pub root: String,
    pub files: Vec<DeviceFile>,
    /// More files are there than the list holds.
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceFileKind {
    Folder,
    #[default]
    File,
    /// A symbolic link to a folder that this agent offers.
    FolderLink,
    /// Any other symbolic link.
    Link,
    /// A device, a pipe or a socket.
    #[serde(other)]
    Special,
}

impl DeviceFileKind {
    pub fn opens_as_folder(self) -> bool {
        matches!(self, Self::Folder | Self::FolderLink)
    }
}

/// One file or folder in a list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceFile {
    pub name: String,
    /// The whole path, in search results only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub kind: DeviceFileKind,
    pub size: u64,
    /// Unix time in seconds.
    pub modified: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFailure {
    pub code: FileFailureCode,
    /// A whole sentence for the person who asked.
    pub message: String,
}

impl FileFailure {
    pub fn new(code: FileFailureCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileFailureCode {
    NotFound,
    /// The user that the agent runs as may not do this.
    NotAllowed,
    /// The path leads out of the folder the agent offers.
    Outside,
    Exists,
    WrongKind,
    BadRequest,
    NoSpace,
    ReadOnly,
    TooLarge,
    /// The file or the transfer is not what it was when it began.
    Changed,
    Busy,
    #[serde(other)]
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a newer agent sends a kind or a reason that this Hub does not know, and the whole
    /// folder cannot be read.
    #[test]
    fn unknown_kinds_and_reasons_are_read() {
        let raw = r#"{"is":"files","path":"/srv","root":"/","files":[
            {"name":"a","kind":"whiteout","size":1,"modified":2}]}"#;
        let answer: FileAnswer = serde_json::from_str(raw).unwrap();
        let FileAnswer::Files(list) = answer else {
            panic!("{answer:?}")
        };
        assert_eq!(list.files[0].kind, DeviceFileKind::Special);
        let raw = r#"{"is":"failed","code":"melted","message":"The disk is gone."}"#;
        let answer: FileAnswer = serde_json::from_str(raw).unwrap();
        let failed = FileFailure::new(FileFailureCode::Failed, "The disk is gone.");
        assert_eq!(answer, FileAnswer::Failed(failed));
    }
}
