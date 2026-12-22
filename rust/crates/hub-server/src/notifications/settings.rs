//! What a channel needs before it can be saved, with a sentence for everything that is wrong.

use std::collections::BTreeSet;

use http::Uri;
use labtether_client_core::notifications::{ChannelKind, ChannelSettings, MailSecurity};
use labtether_hub_core::automation::{WebhookPolicy, validate_webhook_url};

use super::Secret;
use super::send::{check_ca, usual_port};
use crate::http_util::ApiError;

const MOST_RECIPIENTS: usize = 20;
const LONGEST_TEXT: usize = 254;
const LONGEST_SECRET: usize = 4_096;
const LONGEST_CERTIFICATE: usize = 64 * 1024;
const NTFY_SERVER: &str = "https://ntfy.sh";

pub(super) type Refused = ApiError;

pub(super) fn refuse(why: impl Into<String>) -> Refused {
    ApiError::bad_request(why)
}

/// Checks the fields that this kind of channel uses and leaves out the others. `keep` returns
/// the saved secret when none was typed.
pub(super) fn check_settings(
    kind: ChannelKind,
    typed: ChannelSettings,
    secret: Option<String>,
    keep: impl FnOnce(&ChannelSettings) -> Result<Secret, Refused>,
) -> Result<(ChannelSettings, Secret), Refused> {
    if let Some(secret) = &secret
        && (secret.len() > LONGEST_SECRET || has_control(secret))
    {
        return Err(refuse(
            "This password or token is too long, or not one line.",
        ));
    }
    let line = |text: &str, what: &str| {
        let text = text.trim();
        if text.len() > LONGEST_TEXT || has_control(text) {
            return Err(refuse(format!("The {what} is too long, or not one line.")));
        }
        Ok(text.to_owned())
    };
    let mut settings = ChannelSettings {
        ca_cert_pem: certificate(typed.ca_cert_pem)?,
        ..ChannelSettings::default()
    };
    match kind {
        ChannelKind::Email => {
            let security = typed.security.unwrap_or_default();
            settings.server = mail_server(&line(&typed.server, "mail server")?)?;
            settings.port = Some(typed.port.unwrap_or_else(|| usual_port(security)));
            settings.security = Some(security);
            settings.username = line(&typed.username, "user name")?;
            settings.from = mail_address(&typed.from)?;
            settings.to = no_doubles(typed.to);
            if settings.port == Some(0) {
                return Err(refuse("Enter a port from 1 to 65535."));
            }
            if settings.to.is_empty() {
                return Err(refuse("Enter the address that gets the mail."));
            }
            if settings.to.len() > MOST_RECIPIENTS {
                return Err(refuse(format!(
                    "Enter at most {MOST_RECIPIENTS} addresses."
                )));
            }
            for address in &settings.to {
                mail_address(address)?;
            }
        }
        ChannelKind::Ntfy => {
            let server = line(&typed.server, "address")?;
            let server = Some(server).filter(|server| !server.is_empty());
            settings.server = server_address(server.as_deref().unwrap_or(NTFY_SERVER))?;
            settings.username = line(&typed.username, "user name")?;
            settings.topic = line(&typed.topic, "topic")?;
            let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            if !(1..=64).contains(&settings.topic.len()) || !settings.topic.chars().all(allowed) {
                return Err(refuse(
                    "A topic has 1 to 64 letters, digits, dashes or underscores.",
                ));
            }
        }
        ChannelKind::Gotify => {
            settings.server = server_address(&line(&typed.server, "address")?)?;
        }
        ChannelKind::Slack => {
            // The address is the secret. The host of it is no secret and tells channels apart.
            if let Some(address) = secret.as_deref().filter(|address| !address.is_empty()) {
                let address = web_address(address)?;
                let uri: Option<Uri> = address.parse().ok();
                let host = uri.and_then(|uri| uri.host().map(str::to_owned));
                settings.server = host.unwrap_or_default();
            }
        }
        ChannelKind::Phone => return Ok((ChannelSettings::default(), Secret::None)),
    }
    let secret = match secret {
        Some(secret) => Secret::of(secret),
        None => keep(&settings)?,
    };
    let has_name = !settings.username.is_empty();
    match kind {
        ChannelKind::Gotify if secret == Secret::None => Err(refuse("Enter the app token.")),
        ChannelKind::Slack if secret == Secret::None => {
            Err(refuse("Enter the webhook address from Slack."))
        }
        ChannelKind::Email | ChannelKind::Ntfy if has_name && secret == Secret::None => {
            Err(refuse("Enter the password."))
        }
        ChannelKind::Email if !has_name && secret != Secret::None => {
            Err(refuse("Enter the user name for this password."))
        }
        ChannelKind::Email if has_name && settings.security == Some(MailSecurity::None) => Err(
            refuse("A password needs encryption. Choose STARTTLS or TLS."),
        ),
        _ => Ok((settings, secret)),
    }
}

fn certificate(pem: Option<String>) -> Result<Option<String>, Refused> {
    let Some(pem) = pem.filter(|pem| !pem.trim().is_empty()) else {
        return Ok(None);
    };
    if pem.len() > LONGEST_CERTIFICATE {
        return Err(refuse("This certificate is too long."));
    }
    check_ca(&pem).map_err(refuse)?;
    Ok(Some(pem))
}

fn mail_server(server: &str) -> Result<String, Refused> {
    let server = server.trim_matches(['[', ']']);
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_');
    let is_ip = server.parse::<std::net::IpAddr>().is_ok();
    if !is_ip && (server.is_empty() || !server.chars().all(allowed)) {
        return Err(refuse(
            "Enter the name of the mail server, such as smtp.example.com.",
        ));
    }
    Ok(server.to_owned())
}

fn mail_address(address: &str) -> Result<String, Refused> {
    let address = address.trim();
    let allowed = |c: char| c.is_ascii_graphic() && !"<>()[]\\,;:\"".contains(c);
    let is_address = address.split_once('@').is_some_and(|(name, domain)| {
        !name.is_empty() && !domain.is_empty() && !domain.contains('@')
    });
    if !is_address || address.len() > LONGEST_TEXT || !address.chars().all(allowed) {
        let shown: String = address.chars().take(60).collect();
        return Err(refuse(if shown.is_empty() {
            "Enter the address that the mail comes from.".to_owned()
        } else {
            format!("{shown} is not a mail address.")
        }));
    }
    Ok(address.to_owned())
}

/// The address of a server, to which the Hub adds a path.
fn server_address(address: &str) -> Result<String, Refused> {
    let address = web_address(address)?;
    if address.contains('?') {
        return Err(refuse("Enter only the address of the server."));
    }
    Ok(address)
}

/// The rules for webhook addresses, with a sentence for the person.
fn web_address(address: &str) -> Result<String, Refused> {
    let checked = validate_webhook_url(address.trim(), WebhookPolicy::allow_private_http());
    let address = checked.map_err(|_| {
        refuse("Enter a web address that starts with https://, without a name or password in it.")
    })?;
    Ok(address.trim_end_matches('/').to_owned())
}

pub(super) fn has_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

pub(super) fn no_doubles(ids: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let ids = ids.into_iter().map(|id| id.trim().to_owned());
    ids.filter(|id| !id.is_empty() && seen.insert(id.clone()))
        .collect()
}
