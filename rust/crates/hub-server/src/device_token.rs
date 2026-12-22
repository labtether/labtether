//! `labtether-hub-rs device-token`: asks the running Hub for the token with which one device
//! that it already has can connect again, for example after a move from LabTether 2.0.

use std::time::Duration;

use labtether_client_core::enrollment::NewEnrollmentToken;
use labtether_protocol::canonical_enrollment_asset_id;

use crate::healthcheck::{HealthcheckConfig, hub_client};

const COMMAND: &str = "device-token";
/// Long enough to walk to the device.
const VALID_SECONDS: u64 = 3_600;
const WAIT: Duration = Duration::from_secs(20);

/// Returns the device ID, or `None` for other commands.
pub fn parse_device_token_args(args: &[String]) -> Result<Option<String>, String> {
    match args {
        [command, rest @ ..] if command == COMMAND => match rest {
            [id] if !id.starts_with('-') && !canonical_enrollment_asset_id(id).is_empty() => {
                Ok(Some(canonical_enrollment_asset_id(id)))
            }
            _ => Err(format!(
                "Give the ID of the device, like: labtether-hub-rs {COMMAND} nas01"
            )),
        },
        _ => Ok(None),
    }
}

/// Makes the token. `hub` says where the Hub of this machine listens.
pub async fn device_token(
    hub: &HealthcheckConfig,
    api_token: &str,
    device: &str,
) -> Result<String, String> {
    let client = hub_client(hub, Some(api_token.to_owned()))?;
    let asked = async {
        // A typing mistake would make a token that lets in a new device.
        let devices = client.list_nodes().await?;
        if !devices.iter().any(|it| it.asset_id == device) {
            return Ok(None);
        }
        let token = NewEnrollmentToken {
            label: device.to_owned(),
            ttl_seconds: VALID_SECONDS,
            asset_id: Some(device.to_owned()),
        };
        client.create_enrollment_token(&token).await.map(Some)
    };
    let answer = tokio::time::timeout(WAIT, asked).await;
    let answer = answer.map_err(|_| "The Hub did not answer in 20 seconds.".to_owned())?;
    match answer.map_err(|err| format!("The Hub made no token: {err}"))? {
        Some(made) => Ok(made.token),
        None => Err(format!("The Hub has no device with the ID {device}.")),
    }
}
