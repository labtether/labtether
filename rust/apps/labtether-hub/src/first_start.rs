//! What a new person needs on first start: the admin account named in the
//! settings, the CA other devices must trust, and log lines that say where
//! the Hub is.

use std::net::SocketAddr;

use aws_lc_rs::digest::{SHA256, digest};
use data_encoding::HEXLOWER;
use labtether_hub_server::{AppState, OwnerSetup};
use labtether_pq_crypto::load_pem_certs;

use crate::env_bootstrap::{TlsMaterial, non_empty_env_with};

const DEFAULT_ADMIN_USERNAME: &str = "admin";

/// Creates the admin account from `LABTETHER_ADMIN_PASSWORD` when the Hub has
/// no account yet. An existing account and its password are never changed.
pub async fn create_admin_account(state: &AppState, get: &impl Fn(&str) -> Option<String>) {
    let Some(password) = get("LABTETHER_ADMIN_PASSWORD").filter(|value| !value.is_empty()) else {
        return;
    };
    let username = non_empty_env_with(get, "LABTETHER_ADMIN_USERNAME")
        .unwrap_or_else(|| DEFAULT_ADMIN_USERNAME.to_owned());
    match state.ensure_owner_account(&username, &password).await {
        Ok(OwnerSetup::Created) => {
            eprintln!("labtether-hub: created the admin account {username}");
        }
        Ok(OwnerSetup::AlreadyExists) => {}
        Err(err) => {
            eprintln!(
                "labtether-hub: could not create the admin account from LABTETHER_ADMIN_PASSWORD: {err}"
            );
            std::process::exit(2);
        }
    }
}

/// The CA certificate served at `/api/v1/ca.crt`: the one named in the
/// settings, else the one the Hub made for itself.
pub fn load_ca_pem(
    get: &impl Fn(&str) -> Option<String>,
    tls: Option<&TlsMaterial>,
) -> Option<String> {
    let named = non_empty_env_with(get, "LABTETHER_CA_CERT")
        .or_else(|| non_empty_env_with(get, "LABTETHER_HEALTHCHECK_CA"))
        .map(std::path::PathBuf::from);
    let path = named.or_else(|| tls.and_then(|mat| mat.auto_ca_path.clone()))?;
    match std::fs::read_to_string(&path) {
        Ok(pem) => Some(pem),
        Err(err) => {
            eprintln!(
                "labtether-hub: could not read the CA certificate '{}': {err}",
                path.display()
            );
            None
        }
    }
}

/// SHA-256 of the first certificate, in lowercase groups of four, as the
/// desktop and iOS apps show it.
fn fingerprint(ca_pem: &str) -> Option<String> {
    let certs = load_pem_certs(ca_pem.as_bytes()).ok()?;
    let hex = HEXLOWER.encode(digest(&SHA256, certs.first()?.as_ref()).as_ref());
    let groups: Vec<&str> = (0..hex.len())
        .step_by(4)
        .map(|start| &hex[start..start + 4])
        .collect();
    Some(groups.join(" "))
}

/// The address people enter. Without `LABTETHER_EXTERNAL_URL` it is this
/// machine only, on the port Docker publishes when compose names it.
fn hub_address(get: &impl Fn(&str) -> Option<String>, bound: SocketAddr, tls: bool) -> String {
    if let Some(url) = non_empty_env_with(get, "LABTETHER_EXTERNAL_URL") {
        return url.trim_end_matches('/').to_owned();
    }
    let scheme = if tls { "https" } else { "http" };
    let port = non_empty_env_with(get, "LABTETHER_PUBLISHED_PORT")
        .unwrap_or_else(|| bound.port().to_string());
    format!("{scheme}://localhost:{port}")
}

/// What is left of the command line once no command took it: nothing, which
/// starts the Hub, a question for the version, or a mistake.
pub fn without_a_command(args: &[String]) -> Result<Option<String>, String> {
    match args {
        [] => Ok(None),
        [only] if only == "--version" => Ok(Some(format!(
            "labtether-hub-rs {}",
            labtether_hub_server::VERSION
        ))),
        [first, ..] => Err(format!("Unknown command: {first}")),
    }
}

/// Log lines printed once the Hub is listening.
pub fn next_steps(
    get: &impl Fn(&str) -> Option<String>,
    bound: SocketAddr,
    tls: bool,
    ca_pem: Option<&str>,
) -> Vec<String> {
    let mut lines = vec![format!("Hub address: {}", hub_address(get, bound, tls))];
    if let Some(value) = ca_pem.and_then(fingerprint) {
        lines.push(format!("CA fingerprint (SHA-256): {value}"));
    }
    if non_empty_env_with(get, "LABTETHER_EXTERNAL_URL").is_none() {
        lines.push(
            "LABTETHER_EXTERNAL_URL is not set. Other devices need it to connect.".to_owned(),
        );
    }
    lines.push("Open this address in a browser, or enter it in the desktop app.".to_owned());
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const CA_PEM: &str = "-----BEGIN CERTIFICATE-----\naGVsbG8=\n-----END CERTIFICATE-----\n";

    /// Risk: people compare this value with the one an app or the agent
    /// installer shows. A hash of the PEM text, or another grouping, would
    /// make every honest comparison fail.
    #[test]
    fn next_steps_show_the_address_and_the_certificate_hash() {
        let bound: SocketAddr = "0.0.0.0:8080".parse().unwrap();
        let env = HashMap::from([(
            "LABTETHER_EXTERNAL_URL",
            "https://192.0.2.10:8443/".to_owned(),
        )]);
        let lines = next_steps(&|k| env.get(k).cloned(), bound, true, Some(CA_PEM));
        // SHA-256 of the DER bytes "hello".
        assert_eq!(
            lines[..2],
            [
                "Hub address: https://192.0.2.10:8443".to_owned(),
                "CA fingerprint (SHA-256): 2cf2 4dba 5fb0 a30e 26e8 3b2a c5b9 e29e 1b16 1e5c 1fa7 425e 7304 3362 938b 9824".to_owned(),
            ]
        );

        let published = HashMap::from([("LABTETHER_PUBLISHED_PORT", "8443".to_owned())]);
        let lines = next_steps(&|k| published.get(k).cloned(), bound, true, None);
        assert_eq!(lines[0], "Hub address: https://localhost:8443");
    }

    /// Risk: a mistyped `import-v2` starts a Hub, which fills the new database
    /// that the import needs empty.
    #[test]
    fn only_an_empty_command_line_starts_the_hub() {
        let of = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            without_a_command(&args)
        };
        assert_eq!(of(&[]), Ok(None));
        assert!(of(&["--version"]).is_ok_and(|text| text.is_some()));
        assert_eq!(
            of(&["import-v3", "--check"]),
            Err("Unknown command: import-v3".to_owned())
        );
    }

    /// Risk: a setting that the guide names for `.env` never reaches the
    /// container, so the Hub asks the wrong server for its certificate.
    #[test]
    fn compose_files_pass_on_the_certificate_settings_of_the_guide() {
        let guide = include_str!("../../../docs/v3-cutover-guide.md");
        let from = guide.find("### Certificates").expect("its section");
        let to = guide.find("### Updating from").expect("the next one");
        let compose = [
            include_str!("../../../deploy/docker-compose.v3.yml"),
            include_str!("../../../deploy/docker-compose.tailscale.yml"),
        ]
        .concat();
        let names = guide[from..to]
            .split(|c: char| !(c.is_ascii_uppercase() || c == '_'))
            .filter(|word| word.starts_with("LABTETHER_"));
        for name in names {
            assert!(compose.contains(&format!("{name}:")), "{name} is missing");
        }
    }

    /// Risk: Compose refuses a service with the host's network and networks or
    /// ports of its own, so the Hub does not start with this file.
    #[test]
    fn the_tailscale_file_drops_the_networks_and_ports_of_the_main_one() {
        let overlay = include_str!("../../../deploy/docker-compose.tailscale.yml");
        assert!(overlay.contains("    network_mode: host\n"));
        for key in ["networks", "ports"] {
            assert!(overlay.contains(&format!("    {key}: !reset null\n")));
        }
    }

    /// Risk: a version bump that forgets one of these leaves new people with
    /// an old Hub image, or an agent that does not match it.
    #[test]
    fn setup_files_name_this_release() {
        let version = format!("v{}", include_str!("../../../../VERSION").trim());
        for (file, line) in [
            (
                include_str!("../../../deploy/docker-compose.v3.yml"),
                format!("image: ${{LABTETHER_HUB_IMAGE:-ghcr.io/labtether/labtether:{version}}}\n"),
            ),
            (
                include_str!("../../../deploy/install-agent.sh"),
                format!("DEFAULT_VERSION=\"{version}\"\n"),
            ),
            (
                include_str!("../../../deploy/install-agent.ps1"),
                format!("$Version = \"{version}\",\n"),
            ),
        ] {
            assert!(file.contains(&line), "expected {line}");
        }
    }
}
