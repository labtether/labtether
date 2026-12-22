//! The forms for two-factor sign-in and for single sign-on.

use std::fmt;

use labtether_client_core::sso::{SaveSso, SsoSettings, SsoTest};
use labtether_client_core::two_factor::{RecoveryCodes, TwoFactorSetup};

use super::{Field, FieldSpec, FormError, spec};

/// The text fields that only these forms have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignInField {
    /// A code from the app, or a recovery code.
    Code,
    Issuer,
    ClientId,
    ClientSecret,
    DisplayName,
    Scopes,
    RoleClaim,
    AdminValues,
    OperatorValues,
}

const fn field(field: SignInField, label: &'static str, placeholder: &'static str) -> FieldSpec {
    spec(Field::SignIn(field), label, placeholder)
}

const PASSWORD: FieldSpec = spec(Field::Password, "Your password", "");
const APP_CODE: FieldSpec = field(SignInField::Code, "Code from the app", "123456");
const ANY_CODE: FieldSpec = field(
    SignInField::Code,
    "Code from the app, or a recovery code",
    "",
);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SsoForm {
    /// What the Hub has now.
    pub saved: SsoSettings,
    pub enabled: bool,
    /// Whether a person without an account gets one.
    pub create_accounts: bool,
    /// Whether that account is an operator and not a viewer.
    pub as_operator: bool,
    pub test: Option<SsoTest>,
}

impl SsoForm {
    pub fn new(saved: SsoSettings) -> Self {
        Self {
            // Somebody who opens this for the first time wants to turn it on.
            enabled: saved.enabled || saved.issuer_url.is_empty(),
            create_accounts: saved.auto_provision,
            as_operator: saved.default_role == "operator",
            test: None,
            saved,
        }
    }

    /// The text of every field when the form opens.
    pub fn texts(&self) -> Vec<(Field, String)> {
        let saved = &self.saved;
        let pem = saved.ca_cert_pem.as_deref().unwrap_or_default();
        [
            (SignInField::Issuer, saved.issuer_url.clone()),
            (SignInField::ClientId, saved.client_id.clone()),
            (SignInField::DisplayName, saved.display_name.clone()),
            (SignInField::Scopes, saved.scopes.join(" ")),
            (SignInField::RoleClaim, saved.role_claim.clone()),
            (SignInField::AdminValues, saved.admin_role_values.join(", ")),
            (
                SignInField::OperatorValues,
                saved.operator_role_values.join(", "),
            ),
        ]
        .into_iter()
        .map(|(field, text)| (Field::SignIn(field), text))
        // The field has one line. `pem_from_text` puts the line breaks back.
        .chain([(Field::CaCertificate, pem.trim().replace('\n', " "))])
        .collect()
    }

    fn settings(&self, typed: impl Fn(Field) -> String) -> Result<SaveSso, FormError> {
        let text = |field| typed(Field::SignIn(field)).trim().to_owned();
        let filled = |field, missing: &str| match text(field) {
            value if value.is_empty() => Err(FormError::at(Field::SignIn(field), missing)),
            value => Ok(value),
        };
        let issuer_url = filled(SignInField::Issuer, "Enter the issuer URL.")?;
        let client_id = filled(SignInField::ClientId, "Enter the client ID.")?;
        let secret = Some(text(SignInField::ClientSecret)).filter(|secret| !secret.is_empty());
        let other_client = issuer_url != self.saved.issuer_url || client_id != self.saved.client_id;
        if secret.is_none() && self.saved.client_secret_configured && other_client {
            let field = Field::SignIn(SignInField::ClientSecret);
            let message = "Enter the client secret again for this issuer and client ID.";
            return Err(FormError::at(field, message));
        }
        let ca_cert_pem = typed(Field::CaCertificate);
        let role = if self.as_operator {
            "operator"
        } else {
            "viewer"
        };
        Ok(SaveSso {
            enabled: self.enabled,
            display_name: text(SignInField::DisplayName),
            issuer_url,
            client_id,
            client_secret: secret,
            scopes: words(&text(SignInField::Scopes), char::is_whitespace),
            role_claim: text(SignInField::RoleClaim),
            admin_role_values: words(&text(SignInField::AdminValues), |c| c == ','),
            operator_role_values: words(&text(SignInField::OperatorValues), |c| c == ','),
            default_role: role.to_owned(),
            auto_provision: self.create_accounts,
            ca_cert_pem: (!ca_cert_pem.trim().is_empty()).then_some(ca_cert_pem),
        })
    }
}

fn words(text: &str, is_break: impl Fn(char) -> bool) -> Vec<String> {
    let words = text.split(is_break).map(str::trim);
    let words = words.filter(|word| !word.is_empty());
    words.map(str::to_owned).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInForm {
    /// Asks for the password first.
    SetUpTwoFactor,
    /// Shows the key and waits for a code from the app that has it.
    ScanKey(TwoFactorSetup),
    /// Shown this once.
    RecoveryCodes(RecoveryCodes),
    NewRecoveryCodes,
    TurnOffTwoFactor,
    SingleSignOn(Box<SsoForm>),
}

impl SignInForm {
    pub(super) const fn title(&self) -> &'static str {
        match self {
            Self::SetUpTwoFactor | Self::ScanKey(_) => "Set up two-factor sign-in",
            Self::RecoveryCodes(_) => "Recovery codes",
            Self::NewRecoveryCodes => "New recovery codes",
            Self::TurnOffTwoFactor => "Turn off two-factor sign-in",
            Self::SingleSignOn(_) => "Single sign-on",
        }
    }

    pub(super) fn fields(&self) -> Vec<FieldSpec> {
        match self {
            Self::SetUpTwoFactor => vec![PASSWORD],
            Self::ScanKey(_) => vec![APP_CODE],
            Self::RecoveryCodes(_) => Vec::new(),
            Self::NewRecoveryCodes => vec![ANY_CODE],
            Self::TurnOffTwoFactor => vec![PASSWORD, ANY_CODE],
            Self::SingleSignOn(form) => {
                let has_secret = form.saved.client_secret_configured;
                let secret = if has_secret {
                    "Leave empty to keep it"
                } else {
                    ""
                };
                let issuer = "https://auth.example.test";
                let pem = "File path, or the text itself";
                vec![
                    field(SignInField::Issuer, "Issuer URL", issuer),
                    field(SignInField::ClientId, "Client ID", "labtether"),
                    field(SignInField::ClientSecret, "Client secret", secret),
                    field(SignInField::DisplayName, "Name of the provider", ""),
                    field(SignInField::Scopes, "Scopes", "openid profile email"),
                    field(SignInField::RoleClaim, "Role claim", "groups"),
                    field(SignInField::AdminValues, "Admin role values", ""),
                    field(SignInField::OperatorValues, "Operator role values", ""),
                    spec(
                        Field::CaCertificate,
                        "CA certificate, if the provider made its own",
                        pem,
                    ),
                ]
            }
        }
    }

    pub(super) const fn submit_label(&self) -> Option<&'static str> {
        match self {
            Self::SetUpTwoFactor => Some("Continue"),
            Self::ScanKey(_) => Some("Turn on"),
            Self::RecoveryCodes(_) => None,
            Self::NewRecoveryCodes => Some("Make new codes"),
            Self::TurnOffTwoFactor => Some("Turn off"),
            Self::SingleSignOn(_) => Some("Save"),
        }
    }

    pub(super) fn request(
        &self,
        typed: impl Fn(Field) -> String,
    ) -> Result<SignInRequest, FormError> {
        let password = || match typed(Field::Password) {
            password if password.is_empty() => {
                Err(FormError::at(Field::Password, "Enter your password."))
            }
            password => Ok(password),
        };
        let code = || match typed(Field::SignIn(SignInField::Code)).trim() {
            "" => {
                let field = Field::SignIn(SignInField::Code);
                Err(FormError::at(field, "Enter a code."))
            }
            code => Ok(code.to_owned()),
        };
        Ok(match self {
            Self::SetUpTwoFactor => SignInRequest::SetUp(password()?),
            Self::ScanKey(_) => SignInRequest::TurnOn(code()?),
            Self::RecoveryCodes(_) => return Err(FormError::of_form("Nothing to send.")),
            Self::NewRecoveryCodes => SignInRequest::NewRecoveryCodes(code()?),
            Self::TurnOffTwoFactor => SignInRequest::TurnOff {
                password: password()?,
                code: code()?,
            },
            Self::SingleSignOn(form) => SignInRequest::SaveSso(Box::new(form.settings(&typed)?)),
        })
    }

    /// Moves on to what the answer shows. `false` when nothing is left to show.
    pub(super) fn take_answer(&mut self, answer: &SignInAnswer) -> bool {
        match (&mut *self, answer) {
            (_, SignInAnswer::Setup(setup)) => *self = Self::ScanKey(setup.clone()),
            (_, SignInAnswer::RecoveryCodes(codes)) => {
                *self = Self::RecoveryCodes(codes.clone());
            }
            (Self::SingleSignOn(form), SignInAnswer::SsoTest(test)) => {
                form.test = Some(test.clone());
            }
            (_, SignInAnswer::SsoTest(_)) => return false,
        }
        true
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum SignInRequest {
    /// With the password.
    SetUp(String),
    /// With a code.
    TurnOn(String),
    TurnOff {
        password: String,
        code: String,
    },
    /// With a code.
    NewRecoveryCodes(String),
    TestSso(Box<SaveSso>),
    SaveSso(Box<SaveSso>),
}

impl fmt::Debug for SignInRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SetUp(_) => "SetUp",
            Self::TurnOn(_) => "TurnOn",
            Self::TurnOff { .. } => "TurnOff",
            Self::NewRecoveryCodes(_) => "NewRecoveryCodes",
            Self::TestSso(_) => "TestSso",
            Self::SaveSso(_) => "SaveSso",
        })
    }
}

impl SignInRequest {
    pub(super) fn done_message(&self) -> String {
        match self {
            Self::TurnOff { .. } => "Two-factor sign-in is off.",
            Self::SaveSso(settings) if settings.enabled => "Single sign-on is on.",
            Self::SaveSso(_) => "Single sign-on is off.",
            _ => "",
        }
        .to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInAnswer {
    Setup(TwoFactorSetup),
    RecoveryCodes(RecoveryCodes),
    SsoTest(SsoTest),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved() -> SsoSettings {
        SsoSettings {
            enabled: true,
            issuer_url: "https://auth.example.test".to_owned(),
            client_id: "labtether".to_owned(),
            client_secret_configured: true,
            scopes: vec!["openid".to_owned(), "groups".to_owned()],
            admin_role_values: vec!["Homelab admins".to_owned(), "root".to_owned()],
            default_role: "viewer".to_owned(),
            ca_cert_pem: Some("-----BEGIN CERTIFICATE-----\nQUJD\n".to_owned()),
            ..SsoSettings::default()
        }
    }

    /// Risk: opening the settings and saving them loses a scope, a group with a space in its
    /// name or the certificate, or sends the saved secret to a new provider.
    #[test]
    fn saved_settings_go_out_as_they_came_in() {
        let form = SsoForm::new(saved());
        let texts = form.texts();
        let shown = |field: Field| {
            let text = texts.iter().find(|(known, _)| *known == field);
            text.map(|(_, text)| text.clone()).unwrap_or_default()
        };
        let sent = form.settings(shown).expect("accepted");
        assert_eq!(sent.scopes, saved().scopes);
        assert_eq!(sent.admin_role_values, saved().admin_role_values);
        assert_eq!(sent.client_secret, None);
        let pem = sent.ca_cert_pem.expect("certificate");
        assert_eq!(pem, "-----BEGIN CERTIFICATE----- QUJD");

        let moved = form.settings(|field| match field {
            Field::SignIn(SignInField::Issuer) => "https://other.example.test".to_owned(),
            other => shown(other),
        });
        let field = moved.expect_err("needs the secret").field;
        assert_eq!(field, Some(Field::SignIn(SignInField::ClientSecret)));
    }

    /// Risk: a password or a code ends up in a log.
    #[test]
    fn requests_do_not_print_what_was_typed() {
        let request = SignInForm::TurnOffTwoFactor
            .request(|_| "correct horse 42".to_owned())
            .expect("accepted");
        assert_eq!(format!("{request:?}"), "TurnOff");
    }
}
