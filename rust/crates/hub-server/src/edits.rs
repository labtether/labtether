//! What every saved record that a person can change has in common: a version, and sentences
//! about one field of it.

use std::fmt::Display;

use aws_lc_rs::digest::{SHA256, digest};
use data_encoding::HEXLOWER;
use serde::Serialize;
use serde_json::Value;

use crate::http_util::ApiError;

/// The refusal of a change that was made on an older version.
const CHANGED: &str = "changed";

/// A record with fields that a person can change.
pub(crate) trait Editable {
    /// What a person can change, always in the same order.
    fn fields(&self) -> Value;

    /// Stands for the fields that can be changed, so it is the same after a restart.
    fn version(&self) -> String {
        let hash = digest(&SHA256, self.fields().to_string().as_bytes());
        HEXLOWER.encode(&hash.as_ref()[..8])
    }

    /// Refuses a change by somebody who saw another version. `what` is such as "schedule".
    fn check_version(&self, seen: &str, what: &str) -> Result<(), ApiError> {
        if seen.is_empty() {
            return Err(ApiError::bad_request(format!(
                "Send the version of the {what} that you changed."
            )));
        }
        if seen != self.version() {
            let why = format!(
                "Somebody else changed this {what}. Load it again, then repeat your change."
            );
            return Err(ApiError::conflict(why).with_code(CHANGED));
        }
        Ok(())
    }
}

/// A record with the version that a change of it must name.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Versioned<T> {
    #[serde(flatten)]
    record: T,
    version: String,
}

impl<T: Editable> From<T> for Versioned<T> {
    fn from(record: T) -> Self {
        let version = record.version();
        Self { record, version }
    }
}

/// Reads a text that must not be empty. `what` is such as "a name".
pub(crate) fn required(
    text: &str,
    field: &'static str,
    what: &str,
    longest: usize,
) -> Result<String, ApiError> {
    let text = optional(text, field, longest)?;
    if text.is_empty() {
        return Err(ApiError::bad_request(format!("Enter {what}.")).at(field));
    }
    Ok(text)
}

pub(crate) fn optional(
    text: &str,
    field: &'static str,
    longest: usize,
) -> Result<String, ApiError> {
    let text = text.trim();
    if text.chars().count() > longest {
        let why = format!("Use at most {longest} characters.");
        return Err(ApiError::bad_request(why).at(field));
    }
    Ok(text.to_owned())
}

/// Runs a change to its end even when the client goes away, so that the database and the
/// memory never differ.
pub(crate) async fn finish<T: Send + 'static>(
    work: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    let done = tokio::spawn(work).await;
    done.unwrap_or_else(|_| Err(not_saved("task stopped")))
}

pub(crate) fn not_saved(err: impl Display) -> ApiError {
    eprintln!("labtether-hub: change not saved: {err}");
    ApiError::internal("The Hub could not save this. Try again.")
}

/// Says which of `parts` changed, for the audit log. `None` is a part that did not.
pub(crate) fn changes<const N: usize>(parts: [Option<String>; N]) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// "Changed the address." when the two differ.
pub(crate) fn changed<T: PartialEq>(before: &T, after: &T, what: &str) -> Option<String> {
    (before != after).then(|| format!("Changed {what}."))
}

pub(crate) fn renamed(before: &str, after: &str) -> Option<String> {
    (before != after).then(|| format!("Renamed from {before} to {after}."))
}
