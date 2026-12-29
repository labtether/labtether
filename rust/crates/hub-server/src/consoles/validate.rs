//! Validation and draft normalization for IPMI SOL and local hardware serial consoles.

use labtether_client_core::consoles::{
    CIPHER_SUITE_AUTO, CIPHER_SUITE_SHA1_AES128, CIPHER_SUITE_SHA256_AES128, ConsoleDraft,
    ConsoleKind, ConsoleTest, DEFAULT_IPMI_PORT, DEFAULT_SERIAL_BAUD,
};

use super::store::SavedConsole;
use crate::http_util::ApiError;
use crate::ipmi::IpmiError;

const ALLOWED_BAUD: [u32; 11] = [
    1_200, 2_400, 4_800, 9_600, 19_200, 38_400, 57_600, 115_200, 230_400, 460_800, 921_600,
];

pub(super) fn ipmi_test_error(err: IpmiError) -> ConsoleTest {
    let field = match &err {
        IpmiError::Unauthorized => Some("password"),
        IpmiError::Dns(_) | IpmiError::Timeout | IpmiError::Transport(_) => Some("host"),
        _ => None,
    };
    ConsoleTest {
        ok: false,
        found: None,
        error: Some(err.to_string()),
        field: field.map(str::to_owned),
        cipher_suite: None,
    }
}

pub(super) fn build_saved(
    id: &str,
    kind: ConsoleKind,
    created_by: &str,
    created_unix: i64,
    existing: Option<&SavedConsole>,
    draft: &ConsoleDraft,
) -> Result<(SavedConsole, Option<String>), ApiError> {
    let name = draft
        .name
        .as_deref()
        .or_else(|| existing.map(|e| e.name.as_str()))
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .ok_or_else(|| ApiError::bad_request("Enter a name.").at("name"))?
        .to_owned();
    let asset_id = match &draft.asset_id {
        Some(raw) => {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        None => existing.and_then(|e| e.asset_id.clone()),
    };

    match kind {
        ConsoleKind::IpmiSol => build_ipmi(
            id,
            name,
            asset_id,
            created_by,
            created_unix,
            existing,
            draft,
        ),
        ConsoleKind::Serial => build_serial(
            id,
            name,
            asset_id,
            created_by,
            created_unix,
            existing,
            draft,
        ),
    }
}

fn build_ipmi(
    id: &str,
    name: String,
    asset_id: Option<String>,
    created_by: &str,
    created_unix: i64,
    existing: Option<&SavedConsole>,
    draft: &ConsoleDraft,
) -> Result<(SavedConsole, Option<String>), ApiError> {
    let host = draft
        .host
        .as_deref()
        .or_else(|| existing.map(|e| e.host.as_str()))
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| ApiError::bad_request("Enter a BMC host.").at("host"))?
        .to_owned();
    let port = draft
        .port
        .or_else(|| existing.map(|e| e.port))
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_IPMI_PORT);
    let username = draft
        .username
        .as_deref()
        .or_else(|| existing.map(|e| e.username.as_str()))
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| ApiError::bad_request("Enter a BMC username.").at("username"))?
        .to_owned();
    if username.len() > 16 {
        return Err(
            ApiError::bad_request("IPMI usernames can be at most 16 bytes.").at("username"),
        );
    }
    let cipher_suite = draft
        .cipher_suite
        .or_else(|| existing.map(|e| e.cipher_suite))
        .unwrap_or(CIPHER_SUITE_AUTO);
    if !matches!(
        cipher_suite,
        CIPHER_SUITE_AUTO | CIPHER_SUITE_SHA1_AES128 | CIPHER_SUITE_SHA256_AES128
    ) {
        return Err(
            ApiError::bad_request("Cipher suite must be Auto, 17, or 3.").at("cipher_suite"),
        );
    }
    let new_password = draft.password.as_deref().filter(|p| !p.is_empty());
    if let Some(pw) = new_password
        && pw.len() > 20
    {
        return Err(
            ApiError::bad_request("IPMI 2.0 passwords can be at most 20 bytes.").at("password"),
        );
    }
    if new_password.is_none() && existing.is_none() {
        return Err(ApiError::bad_request("Enter the BMC password.").at("password"));
    }
    // Require re-entering the password if the BMC host changed so a stored credential is never
    // sent to an attacker-controlled address.
    if let Some(old) = existing
        && old.host != host
        && new_password.is_none()
    {
        return Err(
            ApiError::bad_request("Enter the BMC password again when changing the host.")
                .at("password"),
        );
    }
    Ok((
        SavedConsole {
            id: id.to_owned(),
            kind: ConsoleKind::IpmiSol,
            name,
            asset_id,
            host,
            port,
            username,
            cipher_suite,
            device_path: String::new(),
            baud_rate: 0,
            created_by: created_by.to_owned(),
            created_unix,
            password: None,
        },
        new_password.map(str::to_owned),
    ))
}

fn build_serial(
    id: &str,
    name: String,
    asset_id: Option<String>,
    created_by: &str,
    created_unix: i64,
    existing: Option<&SavedConsole>,
    draft: &ConsoleDraft,
) -> Result<(SavedConsole, Option<String>), ApiError> {
    let Some(asset_id) = asset_id else {
        return Err(ApiError::bad_request("Choose a device.").at("asset_id"));
    };
    let raw_path = draft
        .device_path
        .as_deref()
        .or_else(|| existing.map(|e| e.device_path.as_str()))
        .unwrap_or("");
    if raw_path.chars().any(char::is_control) {
        return Err(ApiError::bad_request("Invalid serial device path.").at("device_path"));
    }
    let device_path = raw_path.trim();
    if device_path.is_empty() {
        return Err(ApiError::bad_request(
            "Enter a serial device path (for example /dev/ttyUSB0).",
        )
        .at("device_path"));
    }
    let device_path = device_path.to_owned();
    validate_serial_path(&device_path)?;
    let baud_rate = draft
        .baud_rate
        .or_else(|| existing.map(|e| e.baud_rate))
        .filter(|&b| b > 0)
        .unwrap_or(DEFAULT_SERIAL_BAUD);
    if !ALLOWED_BAUD.contains(&baud_rate) {
        return Err(ApiError::bad_request("Choose a standard baud rate.").at("baud_rate"));
    }
    Ok((
        SavedConsole {
            id: id.to_owned(),
            kind: ConsoleKind::Serial,
            name,
            asset_id: Some(asset_id),
            host: String::new(),
            port: 0,
            username: String::new(),
            cipher_suite: 0,
            device_path,
            baud_rate,
            created_by: created_by.to_owned(),
            created_unix,
            password: None,
        },
        None,
    ))
}

fn validate_serial_path(path: &str) -> Result<(), ApiError> {
    if path.len() > 256
        || path.contains("..")
        || path.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ApiError::bad_request("Invalid serial device path.").at("device_path"));
    }
    let ok_unix = [
        "/dev/ttyS",
        "/dev/ttyUSB",
        "/dev/ttyACM",
        "/dev/ttyAMA",
        "/dev/ttyTHS",
        "/dev/serial/by-id/",
        "/dev/serial/by-path/",
        "/dev/cu.",
        "/dev/tty.",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix) && path.len() > prefix.len());
    let ok_win = {
        let stripped = path
            .strip_prefix(r"\\.\")
            .unwrap_or(path)
            .to_ascii_uppercase();
        stripped.strip_prefix("COM").is_some_and(|n| {
            !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
        })
    };
    if !ok_unix && !ok_win {
        return Err(ApiError::bad_request(
            "Serial path must look like /dev/ttyUSB0, /dev/ttyS0, /dev/cu.*, or COM3.",
        )
        .at("device_path"));
    }
    Ok(())
}
