//! The changes this app can really make on a Hub.
//!
//! Buttons and menu items for anything else are hidden. To turn one on, add its Hub call to
//! [`send`] and its variant to [`is_available`]. Nothing in the pages has to change.

use labtether_client_core::{ClientError, HubClient};
use labtether_ui_state::HubAction;

/// Whether the app can send `action`. Say yes only when the Hub carries it out: the Hub takes
/// a power request or an action run today, but nothing acts on it yet.
pub fn is_available(action: &HubAction) -> bool {
    matches!(
        action,
        HubAction::AcknowledgeAlert(_) | HubAction::RevokeEnrollmentToken(_)
    )
}

/// Sends `action` and returns once the Hub has done it.
pub(crate) async fn send(client: &HubClient, action: &HubAction) -> Result<(), ClientError> {
    let id = action.target().id.as_str();
    match action {
        HubAction::AcknowledgeAlert(_) => client.ack_alert(id).await.map(drop),
        HubAction::RevokeEnrollmentToken(_) => client.revoke_enrollment_token(id).await.map(drop),
        _ => Err(ClientError::InvalidUrl(
            "this app has no Hub call for the action".to_owned(),
        )),
    }
}
