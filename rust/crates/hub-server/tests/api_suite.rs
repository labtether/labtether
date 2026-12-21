//! Consolidated HTTP, PQ TLS, wire contract, and WebSocket broker integration suite.

#[path = "suite/pki.rs"]
mod pki;

#[path = "suite/in_process_hub.rs"]
mod in_process_hub;

#[path = "suite/pq_https_hub.rs"]
mod pq_https_hub;

#[path = "suite/live_client_wire_contract.rs"]
mod live_client_wire_contract;

#[path = "suite/ws_broker_roundtrip.rs"]
mod ws_broker_roundtrip;

#[path = "suite/parity_and_revocation.rs"]
mod parity_and_revocation;
