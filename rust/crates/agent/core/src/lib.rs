//! The LabTether Rust agent's connection to the Hub: device key, TLS trust,
//! enrollment, the WebSocket, reconnect, the token check and dispatch of
//! Hub messages, bounded request workers, producers that send on their own,
//! heartbeat, telemetry and the Hub's interval changes. Features (the device pages) live in the
//! `labtether-agent-capabilities` crate and reach this one as a
//! [`Features`] value.
//!
//! Ported from the Go agent in `internal/agentcore`; see `rust/README.md`.

#![forbid(unsafe_code)]

mod agent;
pub mod alerts;
pub mod authorize;
pub mod backoff;
pub mod connection;
pub mod credential;
mod der;
pub mod dispatch;
pub mod enroll;
mod features;
mod flow;
pub mod fsutil;
mod handlers;
pub mod heartbeat;
pub mod hub_ca;
pub mod identity;
pub mod intervals;
mod late_enroll;
pub mod link_status;
mod net;
pub mod offers;
pub mod outbox;
mod post;
pub mod producers;
mod reconnect;
pub mod remote_view;
mod session;
pub mod state;
pub mod status;
mod telemetry;
pub mod telemetry_buffer;
pub mod timing;
pub mod tls;
pub mod v3_loop;
pub mod workers;
pub mod ws_transport;

pub use agent::{Agent, StartError};
pub use features::{
    Advertised, ConnectHook, Connectors, ContextWork, Features, OrderedFilter, OrderedOverflow,
    RequestContext, StreamWork, Work,
};
pub use intervals::IntervalControl;
pub use outbox::ReplySink;
pub use producers::{HubSender, OnStop, Producer, Stop};
pub use timing::Timing;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_telemetry;
