//! Work that goes on beside the window, such as talking to the Hub.
//!
//! On a desktop it runs with tokio on a thread of its own. A page in a browser has no threads,
//! so there it takes turns with drawing. Code that uses the names in this module, and not those
//! of tokio, runs in both. Channels and `Notify` of `tokio::sync` and the macros of tokio work
//! in both as they are.

#[cfg(target_family = "wasm")]
mod browser;
#[cfg(not(target_family = "wasm"))]
mod desktop;

#[cfg(target_family = "wasm")]
pub(crate) use browser::{AbortHandle, JoinSet, spawn, start, time};
#[cfg(not(target_family = "wasm"))]
pub(crate) use desktop::{AbortHandle, JoinSet, spawn, start, time};
