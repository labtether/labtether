//! The forms: what a person fills in, the checks before it is sent, and what comes back.
//!
//! The text lives in the text fields of the desktop app and goes when the dialog closes, so a
//! password never becomes part of the state. Everything else about a form is here.

pub mod account;
mod add_device;
mod api_key;
mod channel;
mod recording;
pub mod records;
mod request;
pub mod sign_in;
mod tailscale;

use labtether_client_core::docker_hosts::DockerHostTest;

pub use add_device::{AddDevice, DeviceSystem, IssuedToken, install_command};
pub use api_key::{KeyAccess, KeyForm, KeyLife};
pub use channel::{ChannelForm, SignInWith};
pub use recording::{RecordingForm, size_label};
pub use request::{FormAnswer, FormRequest, device_address};
pub use tailscale::TailscaleForm;

use account::AccountForm;
use records::{RecordForm, Slot};
use sign_in::{SignInField, SignInForm};

use crate::GroupItem;
use crate::hub_action::{GroupWindowKind, Target};

/// A text field of a form, or another place in it that can have a problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    Name,
    Description,
    Username,
    Password,
    PasswordAgain,
    /// The one that a new password replaces.
    CurrentPassword,
    Address,
    CaCertificate,
    ClientCertificate,
    ClientKey,
    Category,
    Command,
    Cron,
    HostPort,
    /// A percentage.
    Limit,
    Minute,
    Time,
    /// The search in an open list.
    Find,
    StepCommand(u16),
    /// A choice from a list.
    Chosen(Slot),
    Events,
    Steps,
    /// The part of an API token that is no secret.
    TokenId,
    /// A token secret or an API key.
    Secret,
    /// SHA-256 of a certificate.
    Fingerprint,
    SignIn(SignInField),
    Port,
    /// Hardware serial port path (e.g. /dev/ttyUSB0 or COM3).
    DevicePath,
    /// The address that mail comes from.
    Sender,
    Recipients,
    Topic,
    /// An access token, or an address that works like one.
    Token,
}

impl Field {
    /// Whether the field takes the path of a PEM file, or the PEM text itself.
    pub const fn is_pem(self) -> bool {
        matches!(
            self,
            Self::CaCertificate | Self::ClientCertificate | Self::ClientKey
        )
    }

    /// Whether it holds a command or something else that a computer reads.
    pub const fn is_code(self) -> bool {
        matches!(
            self,
            Self::Command
                | Self::StepCommand(_)
                | Self::Cron
                | Self::Fingerprint
                | Self::DevicePath
        )
    }

    /// Whether what is typed must not be shown.
    pub const fn is_secret(self) -> bool {
        matches!(
            self,
            Self::Password
                | Self::PasswordAgain
                | Self::CurrentPassword
                | Self::ClientKey
                | Self::Secret
                | Self::Token
                | Self::SignIn(SignInField::ClientSecret)
        )
    }
}

/// How a text field looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldSpec {
    pub field: Field,
    pub label: &'static str,
    pub placeholder: &'static str,
}

const fn spec(field: Field, label: &'static str, placeholder: &'static str) -> FieldSpec {
    FieldSpec {
        field,
        label,
        placeholder,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Viewer,
    Operator,
    Admin,
}

impl Role {
    pub const ALL: [Self; 3] = [Self::Viewer, Self::Operator, Self::Admin];

    /// The Hub's word.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Viewer => "Viewer",
            Self::Operator => "Operator",
            Self::Admin => "Admin",
        }
    }

    pub const fn meaning(self) -> &'static str {
        match self {
            Self::Viewer => "Sees devices and alerts. Changes nothing.",
            Self::Operator => "Also restarts devices and runs actions and schedules.",
            Self::Admin => "Also manages users, keys, tokens, Docker hosts and connections.",
        }
    }
}

/// What a silence is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SilenceSubject {
    Device(Target),
    Group(Target, GroupWindowKind),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DockerHostForm {
    /// Whether the certificate fields show.
    pub certificates: bool,
    pub test: Option<DockerHostTest>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupForm {
    /// The group as the person saw it. `None` for a new one.
    pub saved: Option<Box<GroupItem>>,
    pub members: Vec<String>,
}

impl GroupForm {
    /// Adds a device, or takes it out.
    pub fn toggle(&mut self, asset_id: &str) {
        let before = self.members.len();
        self.members.retain(|member| member != asset_id);
        if self.members.len() == before {
            self.members.push(asset_id.to_owned());
        }
    }

    /// Takes over what somebody else saved in the meantime. The devices that this person added
    /// or took out stay so.
    pub fn catch_up(&mut self, now: GroupItem) {
        let Some(before) = &self.saved else {
            return;
        };
        let (old, mine) = (&before.member_ids, &self.members);
        let theirs = now.member_ids.iter();
        let kept = theirs.filter(|id| mine.contains(id) || !old.contains(id));
        let mut members: Vec<String> = kept.cloned().collect();
        for id in mine {
            if !old.contains(id) && !members.contains(id) {
                members.push(id.clone());
            }
        }
        self.members = members;
        self.saved = Some(Box::new(now));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Form {
    /// The first account of a new Hub.
    Owner,
    AddDevice(AddDevice),
    ApiKey(KeyForm),
    User(Role),
    DockerHost(DockerHostForm),
    Group(GroupForm),
    Record(Box<RecordForm>),
    SignIn(SignInForm),
    Account(AccountForm),
    Channel(Box<ChannelForm>),
    Silence {
        subject: SilenceSubject,
        hours: i64,
    },
    Recording(RecordingForm),
    Tailscale(Box<TailscaleForm>),
}

/// How long a silence can last.
pub const SILENCE_HOURS: [i64; 4] = [1, 4, 8, 24];

impl Form {
    pub fn title(&self) -> String {
        match self {
            Self::Owner => "Create owner".to_owned(),
            Self::AddDevice(_) => "Add device".to_owned(),
            Self::ApiKey(form) if form.created.is_some() => "API key created".to_owned(),
            Self::ApiKey(_) => "New API key".to_owned(),
            Self::User(_) => "New user".to_owned(),
            Self::DockerHost(_) => "Add Docker host".to_owned(),
            Self::Group(form) => match &form.saved {
                None => "New group".to_owned(),
                Some(group) => format!("Edit {}", group.name),
            },
            Self::Record(form) => form.title(),
            Self::SignIn(form) => form.title().to_owned(),
            Self::Account(form) => form.title(),
            Self::Channel(form) => form.title(),
            Self::Silence { subject, .. } => match subject {
                SilenceSubject::Device(target)
                | SilenceSubject::Group(target, GroupWindowKind::Silence) => {
                    format!("Silence alerts for {target}")
                }
                SilenceSubject::Group(target, GroupWindowKind::Maintenance) => {
                    format!("Start maintenance on {target}")
                }
            },
            Self::Recording(_) => "Recording settings".to_owned(),
            Self::Tailscale(_) => "Tailscale".to_owned(),
        }
    }

    /// The text fields that show now, top to bottom.
    pub fn fields(&self) -> Vec<FieldSpec> {
        match self {
            Self::Owner => vec![
                spec(Field::Username, "Name", "alice"),
                spec(Field::Password, "Password, 8 characters or more", ""),
                spec(Field::PasswordAgain, "Password again", ""),
            ],
            Self::AddDevice(form) if form.token.is_none() => vec![spec(
                Field::Address,
                "Hub address, as the device reaches it",
                "https://hub01.example.test:8443",
            )],
            Self::ApiKey(form) if form.created.is_none() => {
                vec![spec(Field::Name, "Name", "Home Assistant")]
            }
            Self::AddDevice(_)
            | Self::ApiKey(_)
            | Self::Silence { .. }
            | Self::Recording(_)
            | Self::Tailscale(_) => Vec::new(),
            Self::User(_) => vec![
                spec(Field::Username, "Name", "alice"),
                spec(Field::Password, "Password, 8 characters or more", ""),
                spec(Field::PasswordAgain, "Password again", ""),
            ],
            Self::DockerHost(form) => {
                let mut fields = vec![
                    spec(Field::Name, "Name", "docker01"),
                    spec(Field::Address, "Address", "tcp://192.0.2.10:2376"),
                ];
                if form.certificates {
                    let path = if cfg!(target_family = "wasm") {
                        "The text of the file"
                    } else {
                        "File path, or the text itself"
                    };
                    fields.extend([
                        spec(Field::CaCertificate, "CA certificate, ca.pem", path),
                        spec(
                            Field::ClientCertificate,
                            "Client certificate, cert.pem",
                            path,
                        ),
                        spec(Field::ClientKey, "Client key, key.pem", path),
                    ]);
                }
                fields
            }
            Self::SignIn(form) => form.fields(),
            Self::Account(form) => form.fields(),
            Self::Group(_) => vec![
                spec(Field::Name, "Name", "Storage"),
                spec(Field::Description, "Description", ""),
            ],
            Self::Record(form) => form.fields(),
            Self::Channel(form) => form.fields(),
        }
    }

    /// The main button. `None` when the form has nothing left to send.
    pub const fn submit_label(&self) -> Option<&'static str> {
        match self {
            Self::Record(form) => form.submit_label(),
            Self::SignIn(form) => form.submit_label(),
            Self::Account(form) => Some(form.submit_label()),
            Self::Owner => Some("Create owner"),
            Self::AddDevice(form) if form.token.is_none() => Some("Show command"),
            Self::ApiKey(form) if form.created.is_none() => Some("Create"),
            Self::AddDevice(_) | Self::ApiKey(_) => None,
            Self::User(_) => Some("Create"),
            Self::DockerHost(_) => Some("Add"),
            Self::Group(form) if form.saved.is_none() => Some("Create"),
            Self::Group(_) | Self::Recording(_) | Self::Tailscale(_) => Some("Save"),
            Self::Channel(form) => Some(form.submit_label()),
            Self::Silence { subject, .. } => Some(match subject {
                SilenceSubject::Group(_, GroupWindowKind::Maintenance) => "Start maintenance",
                _ => "Silence alerts",
            }),
        }
    }
}

/// A problem with one field, or with the whole form when `field` is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormError {
    pub field: Option<Field>,
    pub message: String,
}

impl FormError {
    pub fn at(field: Field, message: impl Into<String>) -> Self {
        Self {
            field: Some(field),
            message: message.into(),
        }
    }

    pub fn of_form(message: impl Into<String>) -> Self {
        Self {
            field: None,
            message: message.into(),
        }
    }
}

/// The form in the open dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenForm {
    /// Tells the answer to this form from a late answer to one that was closed.
    pub id: u64,
    pub form: Form,
    /// The Hub has not answered yet.
    pub sending: bool,
    pub error: Option<FormError>,
}

impl OpenForm {
    pub const fn new(id: u64, form: Form) -> Self {
        Self {
            id,
            form,
            sending: false,
            error: None,
        }
    }

    pub fn fail(&mut self, error: FormError) {
        self.sending = false;
        self.error = Some(error);
    }

    pub fn clear_error_at(&mut self, field: Field) {
        if let Form::Channel(form) = &mut self.form {
            // It was about what was typed before.
            form.test = None;
        }
        if self
            .error
            .as_ref()
            .is_some_and(|error| error.field.is_none_or(|at| at == field))
        {
            self.error = None;
        }
    }

    /// Keeps what the Hub sent back. Returns whether the form still has something to show.
    pub fn take_answer(&mut self, answer: &FormAnswer) -> bool {
        self.sending = false;
        self.error = None;
        match (&mut self.form, answer) {
            (Form::AddDevice(form), FormAnswer::EnrollmentToken(token)) => {
                form.token = Some(IssuedToken::from(token.clone()));
                true
            }
            (Form::ApiKey(form), FormAnswer::ApiKey(key)) => {
                form.created = Some(key.clone());
                true
            }
            (Form::Record(form), FormAnswer::Saved(saved)) => form.take_answer(saved),
            (Form::Record(form), FormAnswer::ConnectionTest(test)) => {
                self.error = form.take_test(test);
                true
            }
            (Form::Record(form), FormAnswer::ConsoleTest(test)) => {
                self.error = form.take_console_test(test);
                true
            }
            (Form::DockerHost(form), FormAnswer::HostTest(test)) => {
                form.test = Some(test.clone());
                true
            }
            (Form::SignIn(form), FormAnswer::SignIn(answer)) => form.take_answer(answer),
            (Form::Channel(form), FormAnswer::ChannelTest(test)) => {
                form.test = Some(test.clone());
                true
            }
            _ => false,
        }
    }
}
