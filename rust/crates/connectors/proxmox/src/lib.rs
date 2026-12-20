//! Post-quantum HTTPS client for the Proxmox VE API.

#![forbid(unsafe_code)]

mod client;
mod models;

pub use client::{MAX_RESPONSE_BYTES, ProxmoxClient, ProxmoxConfig, ProxmoxError};
pub use models::{
    GuestKind, PowerAction, ProxmoxGuest, ProxmoxNode, ProxmoxSnapshot, ProxmoxStorage,
};
