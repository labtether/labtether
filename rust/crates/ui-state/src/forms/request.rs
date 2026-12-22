//! From a filled-in form to the request for the Hub.

use labtether_client_core::docker_hosts::{DockerHostTest, NewDockerHost};
use labtether_client_core::enrollment::{CreatedEnrollmentToken, NewEnrollmentToken};
use labtether_client_core::fleet_calls::{GroupDraft, NewGroupWindow};
use labtether_client_core::hub_calls::{CreatedApiKey, FirstAccount, GroupEdit, NewApiKey};
use labtether_client_core::people::{NewUser, SignedIn};
use labtether_client_core::v3_mutations::CreateAlertSilencePayload;

use super::add_device::check_device_address;
use super::{Field, Form, FormError, SilenceSubject};
use crate::complete_hub_address;
use crate::hub_action::GroupWindowKind;

const MIN_PASSWORD: usize = 8;
const TOKEN_LIFE_SECONDS: u64 = 15 * 60;
const HOUR: i64 = 3_600;

/// What a form asks the Hub for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormRequest {
    CreateOwner(FirstAccount),
    CreateEnrollmentToken(NewEnrollmentToken),
    CreateApiKey(NewApiKey),
    AddUser(NewUser),
    TestDockerHost(NewDockerHost),
    AddDockerHost(NewDockerHost),
    AddGroup(GroupDraft),
    /// The Hub refuses it when the group is not at `edit.version` any more.
    ChangeGroup {
        id: String,
        name: String,
        edit: GroupEdit,
    },
    SilenceDevice(CreateAlertSilencePayload),
    OpenGroupWindow {
        group_id: String,
        window: NewGroupWindow,
    },
}

/// What the Hub answered to a [`FormRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormAnswer {
    Done,
    /// The owner was created and is signed in.
    SignedIn(SignedIn),
    EnrollmentToken(CreatedEnrollmentToken),
    ApiKey(CreatedApiKey),
    HostTest(DockerHostTest),
}

impl Form {
    /// Checks what was typed and makes the request. `typed` returns the text of a field.
    pub fn request(
        &self,
        typed: impl Fn(Field) -> String,
        now_unix: i64,
    ) -> Result<FormRequest, FormError> {
        let text = |field| typed(field).trim().to_owned();
        let filled = |field, missing: &str| match text(field) {
            value if value.is_empty() => Err(FormError::at(field, missing)),
            value => Ok(value),
        };
        let name = || filled(Field::Name, "Enter a name.");
        Ok(match self {
            Self::Owner => {
                let username = filled(Field::Username, "Enter a name.")?;
                FormRequest::CreateOwner(FirstAccount {
                    password: password(&typed)?,
                    display_name: username.clone(),
                    username,
                })
            }
            Self::User(role) => {
                let username = filled(Field::Username, "Enter a name.")?;
                FormRequest::AddUser(NewUser {
                    password: password(&typed)?,
                    role: role.slug().to_owned(),
                    display_name: username.clone(),
                    username,
                })
            }
            Self::AddDevice(form) => {
                device_address(&text(Field::Address))?;
                FormRequest::CreateEnrollmentToken(NewEnrollmentToken {
                    label: format!("New {} device", form.system.label()),
                    ttl_seconds: TOKEN_LIFE_SECONDS,
                    asset_id: None,
                })
            }
            Self::ApiKey(form) => FormRequest::CreateApiKey(form.key(name()?, now_unix)),
            Self::DockerHost(form) => {
                let pem = |field| {
                    let value = typed(field);
                    (form.certificates && !value.trim().is_empty()).then_some(value)
                };
                let host = NewDockerHost {
                    name: name()?,
                    address: filled(Field::Address, "Enter an address.")?,
                    ca_cert_pem: pem(Field::CaCertificate),
                    client_cert_pem: pem(Field::ClientCertificate),
                    client_key_pem: pem(Field::ClientKey),
                };
                if host.client_cert_pem.is_some() != host.client_key_pem.is_some() {
                    let missing = if host.client_key_pem.is_none() {
                        FormError::at(Field::ClientKey, "Add the key of this certificate.")
                    } else {
                        FormError::at(Field::ClientCertificate, "Add the certificate of this key.")
                    };
                    return Err(missing);
                }
                FormRequest::AddDockerHost(host)
            }
            Self::Group(form) => {
                let draft = GroupDraft {
                    name: name()?,
                    description: text(Field::Description),
                    asset_ids: form.members.clone(),
                };
                match &form.group {
                    None => FormRequest::AddGroup(draft),
                    Some(group) => FormRequest::ChangeGroup {
                        id: group.id.clone(),
                        name: draft.name.clone(),
                        edit: GroupEdit {
                            version: form.version.clone(),
                            name: Some(draft.name),
                            description: Some(draft.description),
                            asset_ids: Some(draft.asset_ids),
                        },
                    },
                }
            }
            Self::Silence { subject, hours } => silence(subject, hours * HOUR, now_unix),
        })
    }
}

fn password(typed: impl Fn(Field) -> String) -> Result<String, FormError> {
    let password = typed(Field::Password);
    if password.chars().count() < MIN_PASSWORD {
        let message = format!("Use {MIN_PASSWORD} characters or more.");
        return Err(FormError::at(Field::Password, message));
    }
    if typed(Field::PasswordAgain) != password {
        let message = "The passwords are not the same.";
        return Err(FormError::at(Field::PasswordAgain, message));
    }
    Ok(password)
}

/// Checks and completes the Hub address that a device gets.
pub fn device_address(typed: &str) -> Result<String, FormError> {
    let at = |message: &str| FormError::at(Field::Address, message);
    let url = complete_hub_address(typed, true).map_err(|message| at(&message))?;
    check_device_address(&url).map_err(at)?;
    Ok(url)
}

fn silence(subject: &SilenceSubject, seconds: i64, now_unix: i64) -> FormRequest {
    match subject {
        SilenceSubject::Device(device) => FormRequest::SilenceDevice(CreateAlertSilencePayload {
            asset_id: Some(device.id.clone()),
            rule_id: None,
            reason: String::new(),
            duration_seconds: seconds.unsigned_abs(),
        }),
        SilenceSubject::Group(group, kind) => {
            let blocks = *kind == GroupWindowKind::Maintenance;
            FormRequest::OpenGroupWindow {
                group_id: group.id.clone(),
                window: NewGroupWindow {
                    name: if blocks {
                        "Maintenance"
                    } else {
                        "Alerts silenced"
                    }
                    .to_owned(),
                    start_unix: now_unix,
                    end_unix: now_unix + seconds,
                    suppress_alerts: true,
                    block_actions: blocks,
                    block_updates: blocks,
                },
            }
        }
    }
}

impl FormRequest {
    /// Said once the Hub has done it and the dialog is gone.
    pub fn done_message(&self) -> String {
        match self {
            Self::CreateOwner(owner) => format!("Signed in as {}.", owner.username),
            Self::CreateEnrollmentToken(_) | Self::CreateApiKey(_) | Self::TestDockerHost(_) => {
                String::new()
            }
            Self::AddUser(user) => format!("Added {}.", user.username),
            Self::AddDockerHost(host) => format!("Added {}.", host.name),
            Self::AddGroup(group) => format!("Created {}.", group.name),
            Self::ChangeGroup { name, .. } => format!("Saved {name}."),
            Self::SilenceDevice(_) => "Alerts silenced.".to_owned(),
            Self::OpenGroupWindow { window, .. } if window.block_actions => {
                "Maintenance started.".to_owned()
            }
            Self::OpenGroupWindow { .. } => "Alerts silenced.".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forms::{KeyForm, Role};
    use crate::hub_action::Target;

    /// Risk: a typing mistake in a password locks the owner out of a new Hub, or a password that
    /// the Hub refuses only fails after it was sent.
    #[test]
    fn a_new_password_is_typed_twice_and_long_enough() {
        let ask = |password: &'static str, again: &'static str| {
            Form::User(Role::Viewer).request(
                |field| match field {
                    Field::Username => " alice ".to_owned(),
                    Field::Password => password.to_owned(),
                    _ => again.to_owned(),
                },
                0,
            )
        };
        assert_eq!(
            ask("short", "short").unwrap_err().field,
            Some(Field::Password)
        );
        let differs = ask("correct horse", "correct hose").unwrap_err();
        assert_eq!(differs.field, Some(Field::PasswordAgain));
        // Spaces belong to a password but not to a name.
        let Ok(FormRequest::AddUser(user)) = ask(" with spaces ", " with spaces ") else {
            panic!("accepted");
        };
        assert_eq!(
            (&*user.username, &*user.password),
            ("alice", " with spaces ")
        );
        assert!(!format!("{user:?}").contains("with spaces"));
    }

    /// Risk: "Silence alerts" on a group also stops its schedules, or a Home Assistant key can
    /// do more than Home Assistant needs.
    #[test]
    fn a_silence_blocks_nothing_and_a_home_assistant_key_is_small() {
        let window = |kind| {
            let subject = SilenceSubject::Group(Target::new("g1", "Storage"), kind);
            match (Form::Silence { subject, hours: 4 }).request(|_| String::new(), 100) {
                Ok(FormRequest::OpenGroupWindow { window, .. }) => window,
                other => panic!("{other:?}"),
            }
        };
        let silence = window(GroupWindowKind::Silence);
        assert_eq!((silence.start_unix, silence.end_unix), (100, 14_500));
        assert!(silence.suppress_alerts && !silence.block_actions && !silence.block_updates);
        assert!(window(GroupWindowKind::Maintenance).block_actions);

        let form = Form::ApiKey(KeyForm::default());
        let Ok(FormRequest::CreateApiKey(key)) = form.request(|_| "HA".to_owned(), 0) else {
            panic!("accepted");
        };
        assert_eq!(key.scopes, ["assets:read", "assets:run", "alerts:read"]);
        assert_eq!(key.expires_unix, None);
    }
}
