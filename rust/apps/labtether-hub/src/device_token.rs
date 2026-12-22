//! `labtether-hub-rs device-token <ID>`, for the machine that the Hub runs on.

use labtether_hub_server::device_token::{device_token, parse_device_token_args};
use labtether_hub_server::healthcheck::parse_healthcheck_args_with_env;

use crate::env_bootstrap::{healthcheck_args_with_auto_ca, non_empty_env_with};

/// Returns the exit code, or `None` when `args` are for something else.
pub async fn run(args: &[String], get: &impl Fn(&str) -> Option<String>) -> Option<i32> {
    let made = match parse_device_token_args(args) {
        Ok(None) => return None,
        Ok(Some(device)) => make(&device, get).await,
        Err(err) => Err((2, err)),
    };
    match made {
        Ok(token) => {
            println!("{token}");
            Some(0)
        }
        Err((code, err)) => {
            eprintln!("labtether-hub: {err}");
            Some(code)
        }
    }
}

async fn make(
    device: &str,
    get: &impl Fn(&str) -> Option<String>,
) -> Result<String, (i32, String)> {
    let api_token = non_empty_env_with(get, "LABTETHER_API_TOKEN");
    let api_token = api_token.ok_or((2, "LABTETHER_API_TOKEN is not set.".to_owned()))?;
    // The health check knows how to reach the Hub of this container.
    let args = healthcheck_args_with_auto_ca(get, vec!["healthcheck".to_owned()]);
    let hub = parse_healthcheck_args_with_env(&args, get).map_err(|err| (2, err))?;
    let hub = hub.ok_or((2, "The address of the Hub is not known.".to_owned()))?;
    let token = device_token(&hub, &api_token, device).await;
    token.map_err(|err| (1, err))
}
