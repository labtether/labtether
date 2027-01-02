//! Updates of the agent itself.
//!
//! An update has three steps, and the device has a working agent after each of them:
//!
//! 1. [`stage`]: the running agent downloads the new program from its Hub into a private folder
//!    beside itself, checks it against the signed list of the release and against the built-in
//!    keys, and keeps itself there as `previous`. Then it exits.
//! 2. [`guard`]: before each start the service runs `previous start-guard`. The earlier program
//!    is known to work, so it is the one that swaps in the new program, counts its starts and
//!    puts itself back when the new one does not get through. Windows has no such step, so there
//!    the service itself starts from `previous` until the update ended ([`start`]).
//! 3. [`trial`]: the new program connects to the Hub in time and ends the update, or it writes
//!    down why it could not and exits, so that step 2 goes back.
//!
//! Where the helper for Remote View or the app is installed, it is replaced and put back together
//! with the agent. Both notice by themselves that their program changed, and start again.
//!
//! Nothing here takes a path, a command or an address from the Hub.

#![forbid(unsafe_code)]

mod bundle;
mod disk;
pub mod fetch;
mod folder;
pub mod guard;
mod layout;
mod policy;
mod record;
mod service;
mod stage;
pub mod start;
mod swap;
pub mod trial;
mod unpack;

pub use layout::Layout;
pub use policy::{MODE_VARIABLE, Mode, OLD_VARIABLE, Standing};
pub use record::{Checksums, Outcome, Record};
pub use service::{SERVICE_VARIABLE, Service};
pub use stage::{Chunks, Offer, Release, Wanted, abandon, accept_offer, stage};

/// `3.0.1` for a version with or without the `v` of a tag.
pub fn plain_version(raw: &str) -> &str {
    labtether_release_trust::plain_version(raw)
}

#[cfg(test)]
mod tests;
