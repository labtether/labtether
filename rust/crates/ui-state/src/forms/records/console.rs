//! An IPMI 2.0 Serial over LAN (SOL) BMC or an Agent local hardware serial console.

use labtether_client_core::consoles::{
    CIPHER_SUITE_AUTO, CIPHER_SUITE_SHA1_AES128, CIPHER_SUITE_SHA256_AES128, ConsoleDraft,
    ConsoleKind, ConsoleRecord, ConsoleTest, DEFAULT_IPMI_PORT, DEFAULT_SERIAL_BAUD,
};
use labtether_client_core::record_edits::RecordDraft;

use super::{Editor, Field, FieldSpec, FormError, Slot, Typed, changed, merge, spec};
use crate::DesktopState;

const KEPT: &str = "Saved. Type a new one to replace it.";

/// RMCP+ cipher suite choices shown in the IPMI form.
pub const CIPHER_SUITES: [(u8, &str); 3] = [
    (CIPHER_SUITE_AUTO, "Auto (17 -> 3)"),
    (CIPHER_SUITE_SHA256_AES128, "Suite 17"),
    (CIPHER_SUITE_SHA1_AES128, "Suite 3"),
];

/// Common hardware serial baud rates shown in the serial console form.
pub const BAUD_RATES: [u32; 6] = [9_600, 19_200, 38_400, 57_600, 115_200, 230_400];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleForm {
    pub(super) saved: Option<Box<ConsoleRecord>>,
    pub kind: ConsoleKind,
    pub asset_id: Option<String>,
    pub cipher_suite: u8,
    pub baud_rate: u32,
    pub test: Option<ConsoleTest>,
}

impl Default for ConsoleForm {
    fn default() -> Self {
        Self {
            saved: None,
            kind: ConsoleKind::IpmiSol,
            asset_id: None,
            cipher_suite: CIPHER_SUITE_AUTO,
            baud_rate: DEFAULT_SERIAL_BAUD,
            test: None,
        }
    }
}

impl From<&ConsoleRecord> for ConsoleForm {
    fn from(saved: &ConsoleRecord) -> Self {
        Self {
            saved: Some(Box::new(saved.clone())),
            kind: saved.kind,
            asset_id: saved.asset_id.clone(),
            cipher_suite: saved.cipher_suite,
            baud_rate: if saved.baud_rate == 0 {
                DEFAULT_SERIAL_BAUD
            } else {
                saved.baud_rate
            },
            test: None,
        }
    }
}

impl ConsoleForm {
    pub const fn is_new(&self) -> bool {
        self.saved.is_none()
    }
}

impl Editor for ConsoleForm {
    fn noun(&self) -> &'static str {
        "console"
    }

    fn saved(&self) -> Option<(&str, &str)> {
        let saved = self.saved.as_ref()?;
        Some((&saved.id, &saved.name))
    }

    fn fields(&self) -> Vec<FieldSpec> {
        match self.kind {
            ConsoleKind::IpmiSol => {
                let pass_hint = if self.is_new() { "" } else { KEPT };
                vec![
                    spec(Field::Name, "Name", "pve01 BMC"),
                    spec(Field::Address, "BMC host", "192.0.2.50"),
                    spec(Field::Port, "UDP port", "623"),
                    spec(Field::Username, "Username", "admin"),
                    spec(Field::Password, "Password", pass_hint),
                ]
            }
            ConsoleKind::Serial => vec![
                spec(Field::Name, "Name", "Core switch console"),
                spec(Field::DevicePath, "Serial device", "/dev/ttyUSB0"),
            ],
        }
    }

    fn texts(&self) -> Vec<(Field, String)> {
        let Some(saved) = &self.saved else {
            return match self.kind {
                ConsoleKind::IpmiSol => vec![(Field::Port, DEFAULT_IPMI_PORT.to_string())],
                ConsoleKind::Serial => Vec::new(),
            };
        };
        match saved.kind {
            ConsoleKind::IpmiSol => vec![
                (Field::Name, saved.name.clone()),
                (Field::Address, saved.host.clone()),
                (Field::Port, saved.port.to_string()),
                (Field::Username, saved.username.clone()),
            ],
            ConsoleKind::Serial => vec![
                (Field::Name, saved.name.clone()),
                (Field::DevicePath, saved.device_path.clone()),
            ],
        }
    }

    fn draft(&self, typed: Typed) -> Result<RecordDraft, FormError> {
        let saved = self.saved.as_deref();
        let name = typed.name()?;
        let draft = match self.kind {
            ConsoleKind::IpmiSol => {
                let host = typed.filled(Field::Address, "Enter a BMC host.")?;
                let port_text = typed.text(Field::Port);
                let port = if port_text.is_empty() {
                    DEFAULT_IPMI_PORT
                } else {
                    port_text
                        .parse::<u16>()
                        .ok()
                        .filter(|&p| p > 0)
                        .ok_or_else(|| {
                            FormError::at(Field::Port, "Enter a UDP port between 1 and 65535.")
                        })?
                };
                let username = typed.filled(Field::Username, "Enter a BMC username.")?;
                let password = match typed.text(Field::Password) {
                    pw if pw.is_empty() && saved.is_none() => {
                        return Err(FormError::at(Field::Password, "Enter the BMC password."));
                    }
                    pw => (!pw.is_empty()).then_some(pw),
                };
                ConsoleDraft {
                    version: saved.map(|s| s.version.clone()),
                    kind: saved.is_none().then_some(ConsoleKind::IpmiSol),
                    name: changed(name, saved.map(|s| &s.name)),
                    asset_id: changed(
                        self.asset_id.clone().unwrap_or_default(),
                        saved
                            .map(|s| s.asset_id.as_deref().unwrap_or_default().to_owned())
                            .as_ref(),
                    ),
                    host: changed(host, saved.map(|s| &s.host)),
                    port: changed(port, saved.map(|s| &s.port)),
                    username: changed(username, saved.map(|s| &s.username)),
                    password,
                    cipher_suite: changed(self.cipher_suite, saved.map(|s| &s.cipher_suite)),
                    device_path: None,
                    baud_rate: None,
                }
            }
            ConsoleKind::Serial => {
                let Some(asset_id) = self.asset_id.clone().filter(|id| !id.is_empty()) else {
                    return Err(FormError::at(
                        Field::Chosen(Slot::Device),
                        "Choose the device with this serial port.",
                    ));
                };
                let device_path = typed.filled(
                    Field::DevicePath,
                    "Enter a serial device path, such as /dev/ttyUSB0.",
                )?;
                ConsoleDraft {
                    version: saved.map(|s| s.version.clone()),
                    kind: saved.is_none().then_some(ConsoleKind::Serial),
                    name: changed(name, saved.map(|s| &s.name)),
                    asset_id: changed(asset_id, saved.and_then(|s| s.asset_id.as_ref())),
                    host: None,
                    port: None,
                    username: None,
                    password: None,
                    cipher_suite: None,
                    device_path: changed(device_path, saved.map(|s| &s.device_path)),
                    baud_rate: changed(self.baud_rate, saved.map(|s| &s.baud_rate)),
                }
            }
        };
        Ok(RecordDraft::Console(draft))
    }

    fn catch_up(&mut self, state: &DesktopState, _typed: Typed) {
        let Some(saved) = &self.saved else {
            return;
        };
        let Some(now) = state.admin.consoles.iter().find(|it| it.id == saved.id) else {
            return;
        };
        let now = now.clone();
        merge(
            &mut self.asset_id,
            saved.asset_id.clone(),
            now.asset_id.clone(),
        );
        merge(&mut self.cipher_suite, saved.cipher_suite, now.cipher_suite);
        merge(&mut self.baud_rate, saved.baud_rate, now.baud_rate);
        self.saved = Some(Box::new(now));
        self.test = None;
    }

    fn chosen(&self, slot: Slot) -> Vec<&str> {
        match (slot, &self.asset_id) {
            (Slot::Device, Some(id)) if !id.is_empty() => vec![id.as_str()],
            _ => Vec::new(),
        }
    }

    fn pick(&mut self, slot: Slot, id: &str) {
        if slot == Slot::Device {
            self.asset_id = (!id.is_empty()).then(|| id.to_owned());
            self.test = None;
        }
    }

    fn place_of(&self, hub_field: &str) -> Option<Field> {
        Some(match hub_field {
            "host" => Field::Address,
            "port" => Field::Port,
            "username" => Field::Username,
            "password" => Field::Password,
            "device_path" => Field::DevicePath,
            "asset_id" => Field::Chosen(Slot::Device),
            _ => return None,
        })
    }
}
