//! Connections to Proxmox VE, Portainer, TrueNAS, Unraid and Proxmox Backup Server that an
//! admin adds: check, save, ask every minute, change and remove, and start and stop their guests.

mod access;
mod containers;
mod discover;
mod guests;
pub(crate) mod inventory;
mod moved;
mod routes;
mod store;
mod trust;
mod unraid;

pub(crate) use access::Access;
pub(crate) use discover::{Discovery, asset_prefix, discover, is_asked_itself};
pub(crate) use inventory::Inventory;
pub(crate) use moved::check_moved;
pub use routes::connections_router;
pub use store::Connections;

/// Why the Hub cannot use a connection, for the person who sets it up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    /// The field of the request that this is about.
    pub field: &'static str,
    pub why: String,
    /// Nothing answered at all.
    pub silent: bool,
    /// The certificate that the server showed, when that is the problem.
    pub shown: Option<labtether_pq_crypto::CertFingerprint>,
}

impl Problem {
    fn at(field: &'static str, why: impl Into<String>) -> Self {
        Self {
            field,
            why: why.into(),
            silent: false,
            shown: None,
        }
    }
}
