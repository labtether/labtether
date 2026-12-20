//! Re-exports the shared Go-parity outbound rules from
//! `labtether_agent_security::outbound`, used by NPM's requests.

pub(crate) use labtether_agent_security::outbound::{Outbound, check_ip, normalize_host};
