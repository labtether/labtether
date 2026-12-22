//! The form for a notification channel.

use labtether_client_core::notifications::{
    AlertLevel, ChannelDraft, ChannelKind, ChannelRecord, ChannelSettings, ChannelTest,
    MailSecurity,
};

use super::request::FormRequest;
use super::{Field, FieldSpec, FormError, spec};

/// How an ntfy server knows the Hub.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SignInWith {
    #[default]
    Nothing,
    Token,
    Password,
}

impl SignInWith {
    pub const ALL: [Self; 3] = [Self::Nothing, Self::Token, Self::Password];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Nothing => "None",
            Self::Token => "Token",
            Self::Password => "Password",
        }
    }
}

/// Everything but the text, which lives in the text fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelForm {
    /// The channel as the person saw it. `None` for a new one.
    pub saved: Option<Box<ChannelRecord>>,
    pub kind: ChannelKind,
    pub security: MailSecurity,
    pub sign_in: SignInWith,
    /// Whether the server has a certificate from a private CA.
    pub own_ca: bool,
    pub level: AlertLevel,
    /// Only for the chosen devices and groups, instead of all.
    pub narrowed: bool,
    pub device_ids: Vec<String>,
    pub group_ids: Vec<String>,
    pub test: Option<ChannelTest>,
}

impl ChannelForm {
    pub fn edit(channel: &ChannelRecord) -> Self {
        let settings = &channel.settings;
        Self {
            saved: Some(Box::new(channel.clone())),
            kind: channel.kind,
            security: settings.security.unwrap_or_default(),
            sign_in: match (channel.has_secret, settings.username.is_empty()) {
                (false, _) => SignInWith::Nothing,
                (true, true) => SignInWith::Token,
                (true, false) => SignInWith::Password,
            },
            own_ca: settings.ca_cert_pem.is_some(),
            level: channel.level,
            narrowed: !channel.device_ids.is_empty() || !channel.group_ids.is_empty(),
            device_ids: channel.device_ids.clone(),
            group_ids: channel.group_ids.clone(),
            test: None,
        }
    }

    /// What the text fields of a saved channel start with. Secrets never come from the Hub.
    pub fn saved_texts(&self) -> Vec<(Field, String)> {
        let Some(saved) = &self.saved else {
            return Vec::new();
        };
        let settings = &saved.settings;
        let usual = usual_port(self.security);
        let port = settings.port.filter(|port| *port != usual);
        let server = match self.kind {
            ChannelKind::Email | ChannelKind::Ntfy | ChannelKind::Gotify => settings.server.clone(),
            ChannelKind::Slack | ChannelKind::Phone => String::new(),
        };
        vec![
            (Field::Name, saved.name.clone()),
            (Field::Address, server),
            (
                Field::Port,
                port.map_or_else(String::new, |port| port.to_string()),
            ),
            (Field::Username, settings.username.clone()),
            (Field::Sender, settings.from.clone()),
            (Field::Recipients, settings.to.join(", ")),
            (Field::Topic, settings.topic.clone()),
        ]
    }

    pub(super) fn title(&self) -> String {
        match &self.saved {
            None => "Add channel".to_owned(),
            Some(channel) => format!("Edit {}", channel.name),
        }
    }

    pub(super) const fn submit_label(&self) -> &'static str {
        if self.saved.is_some() { "Save" } else { "Add" }
    }

    pub(super) fn fields(&self) -> Vec<FieldSpec> {
        let saved = self.saved.as_deref();
        let secret = match saved {
            Some(channel) if channel.has_secret => "Saved",
            _ => "",
        };
        let name = |example| spec(Field::Name, "Name", example);
        let password = spec(Field::Password, "Password", secret);
        let mut fields = match self.kind {
            ChannelKind::Email => vec![
                name("Email"),
                spec(Field::Address, "Mail server", "smtp.example.com"),
                spec(Field::Port, "Port, if not the usual one", ""),
                spec(Field::Username, "User name", ""),
                password,
                spec(Field::Sender, "From", "labtether@example.com"),
                spec(
                    Field::Recipients,
                    "To",
                    "alice@example.com, bob@example.com",
                ),
            ],
            ChannelKind::Ntfy => {
                let mut fields = vec![
                    name("ntfy"),
                    spec(Field::Address, "Server", "https://ntfy.sh"),
                    spec(Field::Topic, "Topic", "homelab"),
                ];
                match self.sign_in {
                    SignInWith::Nothing => {}
                    SignInWith::Token => {
                        fields.push(spec(Field::Token, "Access token", secret));
                    }
                    SignInWith::Password => {
                        fields.extend([spec(Field::Username, "User name", ""), password]);
                    }
                }
                fields
            }
            ChannelKind::Gotify => vec![
                name("Gotify"),
                spec(Field::Address, "Server", "https://gotify.example.com"),
                spec(Field::Token, "App token", secret),
            ],
            ChannelKind::Slack => vec![
                name("Slack"),
                spec(
                    Field::Token,
                    "Webhook address from Slack",
                    if secret.is_empty() {
                        "https://hooks.slack.com/services/..."
                    } else {
                        secret
                    },
                ),
            ],
            ChannelKind::Phone => vec![name("iPhone")],
        };
        if self.own_ca && self.may_have_own_ca() {
            let kept = saved.is_some_and(|channel| channel.settings.ca_cert_pem.is_some());
            let hint = if kept {
                "Saved"
            } else {
                "File path, or the text itself"
            };
            fields.push(spec(Field::CaCertificate, "CA certificate, ca.pem", hint));
        }
        fields
    }

    /// Whether the person can run the server, and it has a certificate.
    pub const fn may_have_own_ca(&self) -> bool {
        match self.kind {
            ChannelKind::Email => !matches!(self.security, MailSecurity::None),
            ChannelKind::Ntfy | ChannelKind::Gotify => true,
            ChannelKind::Slack | ChannelKind::Phone => false,
        }
    }

    pub fn toggle_device(&mut self, id: &str) {
        toggle(&mut self.device_ids, id);
    }

    pub fn toggle_group(&mut self, id: &str) {
        toggle(&mut self.group_ids, id);
    }

    pub(super) fn request(
        &self,
        typed: &impl Fn(Field) -> String,
    ) -> Result<FormRequest, FormError> {
        let text = |field| typed(field).trim().to_owned();
        let filled = |field, missing: &str| match text(field) {
            value if value.is_empty() => Err(FormError::at(field, missing)),
            value => Ok(value),
        };
        let name = filled(Field::Name, "Enter a name.")?;
        let server = match self.kind {
            ChannelKind::Email | ChannelKind::Gotify => {
                filled(Field::Address, "Enter the address of the server.")?
            }
            // Without an address, the Hub uses ntfy.sh.
            ChannelKind::Ntfy => text(Field::Address),
            ChannelKind::Slack | ChannelKind::Phone => String::new(),
        };
        let mut settings = ChannelSettings {
            server,
            ..ChannelSettings::default()
        };
        match self.kind {
            ChannelKind::Email => {
                settings.security = Some(self.security);
                settings.port = port(&text(Field::Port))?;
                settings.username = text(Field::Username);
                settings.from =
                    filled(Field::Sender, "Enter the address that the mail comes from.")?;
                let to = filled(Field::Recipients, "Enter the address that gets the mail.")?;
                let to = to.split([',', ';', ' ']).filter(|part| !part.is_empty());
                settings.to = to.map(str::to_owned).collect();
            }
            ChannelKind::Ntfy => {
                settings.topic = filled(Field::Topic, "Enter a topic.")?;
                if self.sign_in == SignInWith::Password {
                    settings.username = filled(Field::Username, "Enter the user name.")?;
                }
            }
            ChannelKind::Gotify | ChannelKind::Slack | ChannelKind::Phone => {}
        }
        if self.own_ca && self.may_have_own_ca() {
            settings.ca_cert_pem = Some(self.certificate(typed(Field::CaCertificate))?);
        }
        if self.narrowed && self.device_ids.is_empty() && self.group_ids.is_empty() {
            return Err(FormError::of_form("Choose a device or a group."));
        }
        let chosen = |ids: &Vec<String>| {
            if self.narrowed {
                ids.clone()
            } else {
                Vec::new()
            }
        };
        Ok(FormRequest::SaveChannel {
            id: self.saved.as_ref().map(|channel| channel.id.clone()),
            draft: Box::new(ChannelDraft {
                name,
                kind: self.kind,
                secret: self.secret(typed, &settings)?,
                settings,
                level: self.level,
                device_ids: chosen(&self.device_ids),
                group_ids: chosen(&self.group_ids),
            }),
        })
    }

    /// `None` keeps the saved one, "" removes it.
    fn secret(
        &self,
        typed: &impl Fn(Field) -> String,
        settings: &ChannelSettings,
    ) -> Result<Option<String>, FormError> {
        let (field, missing) = match (self.kind, self.sign_in) {
            (ChannelKind::Phone, _) => return Ok(None),
            // Mail without a user name is sent without signing in.
            (ChannelKind::Email, _) if settings.username.is_empty() => {
                return if typed(Field::Password).is_empty() {
                    Ok(Some(String::new()))
                } else {
                    let message = "Enter the user name for this password.";
                    Err(FormError::at(Field::Username, message))
                };
            }
            (ChannelKind::Ntfy, SignInWith::Nothing) => return Ok(Some(String::new())),
            (ChannelKind::Email, _) | (ChannelKind::Ntfy, SignInWith::Password) => {
                (Field::Password, "Enter the password.")
            }
            (ChannelKind::Ntfy, _) => (Field::Token, "Enter the access token."),
            (ChannelKind::Gotify, _) => (Field::Token, "Enter the app token."),
            (ChannelKind::Slack, _) => (Field::Token, "Enter the webhook address from Slack."),
        };
        let secret = typed(field);
        if !secret.trim().is_empty() {
            return Ok(Some(secret));
        }
        // An access token is not the password of somebody.
        let is_same_kind = self.saved.as_ref().is_some_and(|channel| {
            let was = channel.settings.username.is_empty();
            channel.has_secret && was == settings.username.is_empty()
        });
        if is_same_kind {
            Ok(None)
        } else {
            Err(FormError::at(field, missing))
        }
    }

    fn certificate(&self, typed: String) -> Result<String, FormError> {
        if !typed.trim().is_empty() {
            return Ok(typed);
        }
        let saved = self.saved.as_ref();
        saved
            .and_then(|channel| channel.settings.ca_cert_pem.clone())
            .ok_or_else(|| FormError::at(Field::CaCertificate, "Enter the CA certificate."))
    }
}

/// The port of a mail server that nobody configured otherwise.
pub(super) const fn usual_port(security: MailSecurity) -> u16 {
    match security {
        MailSecurity::Starttls => 587,
        MailSecurity::Tls => 465,
        MailSecurity::None => 25,
    }
}

fn port(typed: &str) -> Result<Option<u16>, FormError> {
    if typed.is_empty() {
        return Ok(None);
    }
    match typed.parse() {
        Ok(port) if port > 0 => Ok(Some(port)),
        _ => Err(FormError::at(Field::Port, "Enter a port from 1 to 65535.")),
    }
}

fn toggle(ids: &mut Vec<String>, id: &str) {
    let before = ids.len();
    ids.retain(|known| known != id);
    if ids.len() == before {
        ids.push(id.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(form: &ChannelForm, texts: &[(Field, &str)]) -> Result<ChannelDraft, FormError> {
        let typed = |field| {
            let found = texts.iter().find(|(known, _)| *known == field);
            found.map_or_else(String::new, |(_, text)| (*text).to_owned())
        };
        match form.request(&typed)? {
            FormRequest::SaveChannel { draft, .. } => Ok(*draft),
            other => panic!("{other:?}"),
        }
    }

    /// Risk: saving a channel under a new name removes its password, a sign-in that a person
    /// took away stays on the Hub, or an access token is sent as somebody's password.
    #[test]
    fn a_saved_secret_stays_until_the_sign_in_changes() {
        let mut form = ChannelForm::edit(&ChannelRecord {
            id: "c1".into(),
            kind: ChannelKind::Ntfy,
            has_secret: true,
            ..ChannelRecord::default()
        });
        assert_eq!(form.sign_in, SignInWith::Token);
        let texts = [
            (Field::Name, "Phone"),
            (Field::Address, "https://ntfy.example.com"),
            (Field::Topic, "homelab"),
            (Field::Username, "alice"),
        ];
        assert_eq!(draft(&form, &texts).unwrap().secret, None);
        form.sign_in = SignInWith::Password;
        let error = draft(&form, &texts).unwrap_err();
        assert_eq!(error.field, Some(Field::Password));
        form.sign_in = SignInWith::Nothing;
        let open = draft(&form, &texts).unwrap();
        assert_eq!(
            (open.secret.as_deref(), &*open.settings.username),
            (Some(""), "")
        );
    }

    /// Risk: a person limits a channel to some devices, chooses none, and it sends everything;
    /// or two addresses in one field become one that no mail server knows.
    #[test]
    fn nothing_chosen_is_not_everything() {
        let mut form = ChannelForm {
            narrowed: true,
            ..ChannelForm::default()
        };
        let texts = [
            (Field::Name, "Mail"),
            (Field::Address, "smtp.example.com"),
            (Field::Sender, "hub@example.com"),
            (Field::Recipients, "alice@example.com, bob@example.com"),
        ];
        assert!(draft(&form, &texts).is_err());
        form.toggle_device("n1");
        let mail = draft(&form, &texts).unwrap();
        assert_eq!(mail.device_ids, ["n1"]);
        assert_eq!(mail.settings.to, ["alice@example.com", "bob@example.com"]);
        form.narrowed = false;
        assert!(draft(&form, &texts).unwrap().device_ids.is_empty());
    }
}
