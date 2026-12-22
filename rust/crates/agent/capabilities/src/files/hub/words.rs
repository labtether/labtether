//! Why a file request failed, in a sentence for the person who asked.

use std::io::{Error, ErrorKind};

use labtether_agent_platform::process::current_user_account;
use labtether_protocol::{FileFailure, FileFailureCode as Code};

/// What the person wanted. Completes "The user demo may not …".
pub(super) const OPEN: &str = "open";
pub(super) const CHANGE: &str = "change";

/// `path` is the one that failed, `base` the folder this device offers.
pub(super) fn io_failure(err: &Error, doing: &str, path: &str, base: &str) -> FileFailure {
    let (code, message) = match err.kind() {
        ErrorKind::NotFound => (Code::NotFound, format!("{path} does not exist.")),
        ErrorKind::PermissionDenied => {
            let user = current_user_account().0;
            let user = if user.is_empty() { "its user" } else { &user };
            (
                Code::NotAllowed,
                format!("The agent runs as {user} and may not {doing} {path}."),
            )
        }
        // The kernel answers this when a link leads out of the folder it may not leave.
        ErrorKind::CrossesDevices => return outside(path, base),
        ErrorKind::AlreadyExists => return exists(path),
        ErrorKind::NotADirectory => (Code::WrongKind, format!("{path} is not a folder.")),
        ErrorKind::IsADirectory => (Code::WrongKind, format!("{path} is a folder.")),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
            (Code::NoSpace, format!("No space is left for {path}."))
        }
        ErrorKind::ReadOnlyFilesystem => (
            Code::ReadOnly,
            format!("The file system of {path} is read-only."),
        ),
        ErrorKind::ResourceBusy | ErrorKind::ExecutableFileBusy => {
            (Code::Busy, format!("{path} is in use."))
        }
        ErrorKind::InvalidFilename => (Code::BadRequest, "The name is too long.".to_owned()),
        _ => return other(path, &err.to_string()),
    };
    FileFailure::new(code, message)
}

pub(super) fn outside(path: &str, base: &str) -> FileFailure {
    let message = if base == "/" {
        format!("{path} goes through a link that the agent does not follow.")
    } else {
        format!("{path} leads out of {base}, the folder this device offers.")
    };
    FileFailure::new(Code::Outside, message)
}

pub(super) fn exists(path: &str) -> FileFailure {
    FileFailure::new(Code::Exists, format!("{path} already exists."))
}

pub(super) fn bad_request(message: impl Into<String>) -> FileFailure {
    FileFailure::new(Code::BadRequest, message)
}

/// Why `path` could not be copied. The copy itself only has the system's words.
pub(super) fn copy_failure(text: &str, path: &str) -> FileFailure {
    let (code, message) = if text.contains("copy exceeds safe limits") {
        (
            Code::TooLarge,
            format!("{path} is too large to copy. The limit is 512 MB and 20,000 files."),
        )
    } else if text.contains("symlinks is not supported") {
        (
            Code::WrongKind,
            format!("{path} is or holds a link, which cannot be copied."),
        )
    } else if text.contains("special files is not supported") {
        (
            Code::WrongKind,
            format!("{path} is or holds something other than files and folders."),
        )
    } else if text.contains("inside source directory") {
        (
            Code::BadRequest,
            "A folder cannot be copied into itself.".to_owned(),
        )
    } else if text.contains("os error 28)") {
        (
            Code::NoSpace,
            format!("No space is left for a copy of {path}."),
        )
    } else if text.contains("os error 13)") {
        let user = current_user_account().0;
        (
            Code::NotAllowed,
            format!("The agent runs as {user} and may not copy all of {path}."),
        )
    } else {
        return other(path, text);
    };
    FileFailure::new(code, message)
}

/// The system's own words, without its error number.
fn other(path: &str, text: &str) -> FileFailure {
    let text = text.split(" (os error").next().unwrap_or(text);
    FileFailure::new(Code::Failed, format!("{path}: {text}."))
}
