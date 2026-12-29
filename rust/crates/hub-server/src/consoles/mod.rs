//! Saved IPMI 2.0 Serial over LAN (SOL) BMCs and Agent local hardware serial consoles:
//! encrypted credential storage, CRUD, test, and live WebSocket console sessions.

mod routes;
mod store;
mod validate;

pub use routes::consoles_router;
pub use store::Consoles;
