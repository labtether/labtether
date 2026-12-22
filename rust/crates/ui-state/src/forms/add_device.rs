//! Adding a device: one command to run on it, and the wait until it is here.

use labtether_client_core::enrollment::CreatedEnrollmentToken;

const SCRIPTS: &str = "https://raw.githubusercontent.com/labtether/labtether/main/rust/deploy";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DeviceSystem {
    #[default]
    Linux,
    MacOs,
    Windows,
}

impl DeviceSystem {
    pub const ALL: [Self; 3] = [Self::Linux, Self::MacOs, Self::Windows];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
        }
    }

    /// Where to run the command.
    pub const fn place(self) -> &'static str {
        match self {
            Self::Linux | Self::MacOs => "Run this in a terminal on the device.",
            Self::Windows => "Run this in PowerShell on the device, as an administrator.",
        }
    }
}

/// The token for the new device. The Hub shows it this once.
#[derive(Clone, PartialEq, Eq)]
pub struct IssuedToken {
    pub id: String,
    pub secret: String,
    pub expires_unix: i64,
}

impl std::fmt::Debug for IssuedToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedToken")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl From<CreatedEnrollmentToken> for IssuedToken {
    fn from(token: CreatedEnrollmentToken) -> Self {
        Self {
            id: token.id,
            secret: token.token,
            expires_unix: token.expires_unix,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddDevice {
    pub system: DeviceSystem,
    /// The checked address, kept from the moment the command was asked for.
    pub hub_url: String,
    /// The command leaves out the token, and the installer asks for it.
    pub token_apart: bool,
    pub token: Option<IssuedToken>,
}

/// The command that installs the agent. Without `token` the installer asks for it, so that it
/// does not stay in the shell history.
pub fn install_command(
    system: DeviceSystem,
    hub_url: &str,
    token: Option<&str>,
    ca_fingerprint: Option<&str>,
) -> String {
    // The brackets of an IPv6 address mean something to a shell.
    let hub = if hub_url.contains('[') {
        format!("\"{hub_url}\"")
    } else {
        hub_url.to_owned()
    };
    let options = |hub_flag: &str, token_flag: &str, ca_flag: &str| {
        let mut options = format!("{hub_flag} {hub}");
        if let Some(token) = token {
            options.push_str(&format!(" {token_flag} {token}"));
        }
        if let Some(fingerprint) = ca_fingerprint {
            options.push_str(&format!(" {ca_flag} \"{fingerprint}\""));
        }
        options
    };
    match system {
        DeviceSystem::Linux | DeviceSystem::MacOs => format!(
            "curl -fsSL {SCRIPTS}/install-agent.sh | sudo bash -s -- {}",
            options("--hub-url", "--token", "--ca-fingerprint")
        ),
        DeviceSystem::Windows => format!(
            "$installer = Invoke-RestMethod {SCRIPTS}/install-agent.ps1\n\
             & ([scriptblock]::Create($installer)) {}",
            options("-HubUrl", "-Token", "-CaFingerprint")
        ),
    }
}

/// Whether a device can reach `hub_url`, and whether it can stand in a command as it is.
pub(super) fn check_device_address(hub_url: &str) -> Result<(), &'static str> {
    let host = crate::hub_address(hub_url);
    let name = host
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .map_or_else(|| host.split(':').next().unwrap_or(host), |(name, _)| name);
    if name.eq_ignore_ascii_case("localhost") || name.starts_with("127.") || name == "::1" {
        return Err("A device cannot reach this address. Enter the Hub's name or IP address.");
    }
    let is_plain = |c: char| c.is_ascii_alphanumeric() || ".:/-_[]".contains(c);
    if !hub_url.chars().all(is_plain) {
        return Err("Enter only the address, such as https://hub01.example.test:8443.");
    }
    if !hub_url.starts_with("https://") {
        return Err("This address is not encrypted. Use https://.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{DeviceSystem, check_device_address, install_command};

    /// Risk: a person copies a command that the installer does not understand, that points the
    /// device at itself, or that lets an address run something in their shell.
    #[test]
    fn the_command_matches_the_installer_and_the_address_is_safe() {
        assert_eq!(
            install_command(
                DeviceSystem::Linux,
                "https://192.0.2.10:8443",
                Some("tok"),
                Some("ab12")
            ),
            "curl -fsSL https://raw.githubusercontent.com/labtether/labtether/main/rust/deploy/\
             install-agent.sh | sudo bash -s -- --hub-url https://192.0.2.10:8443 --token tok \
             --ca-fingerprint \"ab12\""
        );
        let windows = install_command(
            DeviceSystem::Windows,
            "https://[2001:db8::1]:8443",
            None,
            None,
        );
        assert!(windows.ends_with("Create($installer)) -HubUrl \"https://[2001:db8::1]:8443\""));

        assert_eq!(check_device_address("https://192.0.2.10:8443"), Ok(()));
        for bad in [
            "https://localhost:8443",
            "https://127.0.0.1:8443",
            "https://[::1]:8443",
            "https://hub01/$(reboot)",
            "http://hub01:8080",
        ] {
            assert!(check_device_address(bad).is_err(), "{bad}");
        }
    }
}
