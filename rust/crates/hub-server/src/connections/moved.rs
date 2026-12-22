//! Connections that come from another Hub, checked like those that a person types.

use labtether_client_core::connections::ConnectionDraft;

use super::access::address_text;
use super::store::read_access;

/// What the Hub saves for a connection, beside its name and its secret.
pub(crate) struct MovedConnection {
    pub address: String,
    pub token_id: String,
    pub ca_cert_pem: Option<String>,
}

/// Reads a connection without asking the server. `Err` says what is wrong with it.
pub(crate) fn check_moved(draft: &ConnectionDraft) -> Result<MovedConnection, String> {
    let access = read_access(None, draft).map_err(|err| err.message().to_owned())?;
    Ok(MovedConnection {
        address: address_text(&access.address),
        ca_cert_pem: access.trust.ca(),
        token_id: access.token_id,
    })
}
