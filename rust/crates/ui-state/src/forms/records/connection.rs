//! A connection to Proxmox VE, Portainer, TrueNAS, Unraid or Proxmox Backup Server.

use labtether_client_core::connections::{
    ConnectionDraft, ConnectionKind, ConnectionRecord, ConnectionTest,
};
use labtether_client_core::record_edits::RecordDraft;

use super::{Editor, Field, FieldSpec, FormError, Typed, changed, merge, spec};
use crate::DesktopState;

/// Which certificate of the server the Hub accepts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CertificateCheck {
    /// One that a known authority signed.
    #[default]
    Known,
    /// One that a CA of the person's own signed.
    OwnCa,
    /// Exactly the one with the given fingerprint.
    Fingerprint,
}

impl CertificateCheck {
    pub const ALL: [Self; 3] = [Self::Known, Self::OwnCa, Self::Fingerprint];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Known => "Known authority",
            Self::OwnCa => "Own CA",
            Self::Fingerprint => "Fingerprint",
        }
    }

    const fn of(saved: &ConnectionRecord) -> Self {
        if saved.fingerprint.is_some() {
            Self::Fingerprint
        } else if saved.ca_cert_pem.is_some() {
            Self::OwnCa
        } else {
            Self::Known
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionForm {
    pub(super) saved: Option<Box<ConnectionRecord>>,
    pub kind: ConnectionKind,
    pub check: CertificateCheck,
    /// What the last test found, until the form changes.
    pub test: Option<ConnectionTest>,
}

impl From<&ConnectionRecord> for ConnectionForm {
    fn from(saved: &ConnectionRecord) -> Self {
        Self {
            kind: saved.kind,
            check: CertificateCheck::of(saved),
            saved: Some(Box::new(saved.clone())),
            test: None,
        }
    }
}

const KEPT: &str = "Saved. Type a new one to replace it.";

impl ConnectionForm {
    pub const fn is_new(&self) -> bool {
        self.saved.is_none()
    }

    /// What the token or key has to be allowed to do, in the words of the product.
    pub const fn needs(&self) -> &'static str {
        match self.kind {
            ConnectionKind::Proxmox => {
                "The token needs the role PVEAuditor on the path /. To start and stop guests it \
                 also needs the privilege VM.PowerMgmt."
            }
            ConnectionKind::Portainer => {
                "An access token of a user who may open the environments in Portainer."
            }
            ConnectionKind::Truenas => {
                "An API key of a user who may read the system and the pools."
            }
            ConnectionKind::Pbs => "The token needs the role Audit on the path /.",
            ConnectionKind::Unraid => {
                "An API key from Unraid Settings -> Management Access -> API Keys."
            }
        }
    }

    /// The fingerprint of a certificate that the server showed and the Hub does not accept.
    pub fn untrusted(&self) -> Option<&str> {
        let test = self.test.as_ref().filter(|test| !test.ok)?;
        test.fingerprint.as_deref()
    }

    /// Accepts the certificate that the server showed. Returns its fingerprint for the text field.
    pub fn trust_shown(&mut self) -> Option<String> {
        let shown = self.untrusted()?.to_owned();
        self.check = CertificateCheck::Fingerprint;
        self.test = None;
        Some(shown)
    }

    const fn names(&self) -> (&'static str, &'static str) {
        match self.kind {
            ConnectionKind::Proxmox => ("pve01", "https://pve01.example.test:8006"),
            ConnectionKind::Portainer => ("Portainer", "https://portainer.example.test:9443"),
            ConnectionKind::Truenas => ("nas01", "https://nas01.example.test"),
            ConnectionKind::Pbs => ("pbs01", "https://pbs01.example.test:8007"),
            ConnectionKind::Unraid => ("unraid01", "https://unraid01.example.test"),
        }
    }
}

impl Editor for ConnectionForm {
    fn noun(&self) -> &'static str {
        "connection"
    }

    fn saved(&self) -> Option<(&str, &str)> {
        let saved = self.saved.as_ref()?;
        Some((&saved.id, &saved.name))
    }

    fn fields(&self) -> Vec<FieldSpec> {
        let (name, address) = self.names();
        let kept = |new: &'static str| if self.is_new() { new } else { KEPT };
        let mut fields = vec![
            spec(Field::Name, "Name", name),
            spec(Field::Address, "Address", address),
        ];
        match self.kind {
            ConnectionKind::Proxmox => fields.extend([
                spec(Field::TokenId, "Token ID", "labtether@pve!hub"),
                spec(Field::Secret, "Token secret", kept("")),
            ]),
            ConnectionKind::Pbs => fields.extend([
                spec(Field::TokenId, "Token ID", "labtether@pbs!hub"),
                spec(Field::Secret, "Token secret", kept("")),
            ]),
            ConnectionKind::Portainer => {
                fields.push(spec(Field::Secret, "Access token", kept("")));
            }
            ConnectionKind::Truenas | ConnectionKind::Unraid => {
                fields.push(spec(Field::Secret, "API key", kept("")));
            }
        }
        match self.check {
            CertificateCheck::Known => {}
            CertificateCheck::OwnCa => {
                let has_one = self
                    .saved
                    .as_ref()
                    .is_some_and(|it| it.ca_cert_pem.is_some());
                let path = "File path, or the text itself";
                let text = if has_one { KEPT } else { path };
                fields.push(spec(Field::CaCertificate, "CA certificate, PEM", text));
            }
            CertificateCheck::Fingerprint => {
                let example = "AB:CD:EF:01";
                fields.push(spec(Field::Fingerprint, "SHA-256 fingerprint", example));
            }
        }
        fields
    }

    fn texts(&self) -> Vec<(Field, String)> {
        let Some(saved) = &self.saved else {
            return Vec::new();
        };
        vec![
            (Field::Name, saved.name.clone()),
            (Field::Address, saved.address.clone()),
            (Field::TokenId, saved.token_id.clone()),
            (
                Field::Fingerprint,
                saved.fingerprint.clone().unwrap_or_default(),
            ),
        ]
    }

    fn draft(&self, typed: Typed) -> Result<RecordDraft, FormError> {
        let saved = self.saved.as_deref();
        let name = typed.name()?;
        let address = typed.filled(Field::Address, "Enter an address.")?;
        let token_id = if self.kind.has_token_id() {
            let id = typed.filled(Field::TokenId, "Enter the token ID.")?;
            changed(id, saved.map(|it| &it.token_id))
        } else {
            None
        };
        let secret = match typed.text(Field::Secret) {
            text if text.is_empty() && saved.is_none() => {
                let missing = if self.kind.has_token_id() {
                    "Enter the token secret."
                } else {
                    "Enter the key."
                };
                return Err(FormError::at(Field::Secret, missing));
            }
            text => Some(text).filter(|text| !text.is_empty()),
        };
        let saved_ca = saved.and_then(|it| it.ca_cert_pem.as_ref());
        let ca_cert_pem = if self.check == CertificateCheck::OwnCa {
            match typed.text(Field::CaCertificate) {
                text if !text.is_empty() => Some(text),
                _ if saved_ca.is_some() => None,
                _ => {
                    let missing = "Add the certificate of the CA.";
                    return Err(FormError::at(Field::CaCertificate, missing));
                }
            }
        } else {
            saved_ca.map(|_| String::new())
        };
        let saved_pin = saved.and_then(|it| it.fingerprint.as_ref());
        let fingerprint = if self.check == CertificateCheck::Fingerprint {
            changed(
                typed.filled(Field::Fingerprint, "Enter the fingerprint.")?,
                saved_pin,
            )
        } else {
            saved_pin.map(|_| String::new())
        };
        Ok(RecordDraft::Connection(ConnectionDraft {
            version: saved.map(|it| it.version.clone()),
            kind: saved.is_none().then_some(self.kind),
            name: changed(name, saved.map(|it| &it.name)),
            address: changed(address, saved.map(|it| &it.address)),
            token_id,
            secret,
            ca_cert_pem,
            fingerprint,
        }))
    }

    fn catch_up(&mut self, state: &DesktopState, _typed: Typed) {
        let Some(saved) = &self.saved else {
            return;
        };
        let mut connections = state.admin.connections.iter();
        let Some(now) = connections.find(|it| it.id == saved.id) else {
            return;
        };
        let (before, now) = (CertificateCheck::of(saved), now.clone());
        merge(&mut self.check, before, CertificateCheck::of(&now));
        self.saved = Some(Box::new(now));
        self.test = None;
    }

    fn place_of(&self, hub_field: &str) -> Option<Field> {
        Some(match hub_field {
            "address" => Field::Address,
            "token_id" => Field::TokenId,
            "secret" => Field::Secret,
            "ca_cert_pem" => Field::CaCertificate,
            "fingerprint" => Field::Fingerprint,
            _ => return None,
        })
    }
}
