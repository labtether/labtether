//! Rules of single sign-on with OpenID Connect: the settings, who a person is, and the
//! role the provider gives them.

#[cfg(test)]
mod tests;
mod token;

use labtether_hub_db::pg_sign_in::PgSsoSettings;
use serde_json::{Map, Value};
use url::{Host, Url};

use super::Role;

pub use token::{Expected, KeySet, TokenProblem, verify_id_token};

/// Claim that holds the role when an admin does not name another one, as in LabTether 2.x.
pub const DEFAULT_ROLE_CLAIM: &str = "labtether_role";
pub const DEFAULT_DISPLAY_NAME: &str = "Single sign-on";
const GROUPS_CLAIM: &str = "groups";
const MAX_VALUES: usize = 64;
const MAX_VALUE_CHARS: usize = 256;
const MAX_NAME_CHARS: usize = 64;
const MAX_URL_CHARS: usize = 512;
const MAX_USERNAME_CHARS: usize = 32;
/// Names the audit log uses for something that is not a person.
const RESERVED_USERNAMES: [&str; 4] = ["api-token", "unknown", "system-admin", "hub"];

/// A person as the provider describes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub username: String,
    pub display_name: String,
    pub role: Role,
}

/// Checks settings and puts them in the form they are saved in. `Err` is a sentence.
pub fn checked(mut settings: PgSsoSettings) -> Result<PgSsoSettings, String> {
    settings.issuer = checked_url(&settings.issuer, "issuer")?.to_owned();
    settings.client_id = short(&settings.client_id, MAX_VALUE_CHARS, "client ID")?;
    if settings.client_id.is_empty() {
        return Err("Enter the client ID.".to_owned());
    }
    settings.display_name = short(&settings.display_name, MAX_NAME_CHARS, "display name")?;
    if settings.display_name.is_empty() {
        settings.display_name = DEFAULT_DISPLAY_NAME.to_owned();
    }
    settings.role_claim = short(&settings.role_claim, MAX_VALUE_CHARS, "role claim")?;
    if settings.role_claim.is_empty() {
        settings.role_claim = DEFAULT_ROLE_CLAIM.to_owned();
    }
    let scopes = &mut settings.scopes.0;
    *scopes = values(scopes, "scopes")?;
    if scopes
        .iter()
        .any(|scope| scope.contains(char::is_whitespace))
    {
        return Err("A scope cannot contain a space.".to_owned());
    }
    if scopes.is_empty() {
        *scopes = vec!["profile".to_owned(), "email".to_owned()];
    }
    // Without it the provider sends no ID token.
    if !scopes.iter().any(|scope| scope == "openid") {
        scopes.insert(0, "openid".to_owned());
    }
    settings.admin_values.0 = values(&settings.admin_values.0, "admin role values")?;
    settings.operator_values.0 = values(&settings.operator_values.0, "operator role values")?;
    settings.default_role = match Role::parse(&settings.default_role) {
        Some(Role::Admin) => {
            return Err("The default role is viewer or operator.".to_owned());
        }
        Some(role) => role.as_str().to_owned(),
        None if settings.default_role.trim().is_empty() => Role::Viewer.as_str().to_owned(),
        None => return Err("The default role is viewer or operator.".to_owned()),
    };
    Ok(settings)
}

/// Accepts an `https` address without a user, a query or a fragment. `http` is accepted for
/// this computer only: whoever can change the answers of a provider can sign in as anybody.
pub fn checked_url<'a>(raw: &'a str, what: &str) -> Result<&'a str, String> {
    let raw = raw.trim();
    let wrong = || format!("Enter the {what} as an address such as https://auth.example.com.");
    if raw.is_empty() || raw.len() > MAX_URL_CHARS {
        return Err(wrong());
    }
    let url = Url::parse(raw).map_err(|_| wrong())?;
    let host = url.host().ok_or_else(wrong)?;
    match url.scheme() {
        "https" => {}
        "http" if is_loopback(&host) => {}
        "http" => return Err(format!("The {what} must start with https://.")),
        _ => return Err(wrong()),
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(wrong());
    }
    if what == "issuer" && url.query().is_some() {
        return Err(wrong());
    }
    Ok(raw)
}

fn is_loopback(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(name) => *name == "localhost",
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    }
}

fn short(raw: &str, max: usize, what: &str) -> Result<String, String> {
    let text = raw.trim();
    if text.chars().count() > max || text.chars().any(char::is_control) {
        return Err(format!("Use at most {max} characters for the {what}."));
    }
    Ok(text.to_owned())
}

fn values(raw: &[String], what: &str) -> Result<Vec<String>, String> {
    let mut all: Vec<String> = Vec::new();
    for value in raw {
        let value = short(value, MAX_VALUE_CHARS, what)?;
        if !value.is_empty() && !all.contains(&value) {
            all.push(value);
        }
    }
    if all.len() > MAX_VALUES {
        return Err(format!("Enter at most {MAX_VALUES} {what}."));
    }
    Ok(all)
}

/// Reads who a person is from the claims of a checked ID token.
pub fn identity(settings: &PgSsoSettings, claims: &Map<String, Value>) -> Option<Identity> {
    let text = |name: &str| claims.get(name).and_then(Value::as_str).map(str::trim);
    let filled = |name: &str| text(name).filter(|value| !value.is_empty());
    let subject = claims.get("sub").and_then(Value::as_str)?;
    if subject.is_empty() || subject.len() > 255 {
        return None;
    }
    let mailbox = filled("email").and_then(|email| email.split('@').next());
    let names = [
        filled("preferred_username"),
        mailbox,
        filled("name"),
        Some(subject),
    ];
    let mut names = names.into_iter().flatten().filter_map(username);
    Some(Identity {
        issuer: settings.issuer.clone(),
        subject: subject.to_owned(),
        username: names.next().unwrap_or_else(|| "person".to_owned()),
        display_name: filled("name").unwrap_or_default().to_owned(),
        role: role(settings, claims),
    })
}

/// Turns a name from the provider into one for an account of this Hub.
fn username(raw: &str) -> Option<String> {
    // Some providers send an address as the username.
    let raw = raw.split('@').next().unwrap_or(raw).to_lowercase();
    let mut name = String::new();
    for c in raw.chars() {
        match c {
            'a'..='z' | '0'..='9' | '-' | '_' | '.' => name.push(c),
            _ if name.is_empty() || name.ends_with('-') => {}
            _ => name.push('-'),
        }
        if name.len() >= MAX_USERNAME_CHARS {
            break;
        }
    }
    let name = name.trim_matches(['-', '.', '_']);
    if name.is_empty() {
        return None;
    }
    if RESERVED_USERNAMES.contains(&name) {
        return Some(format!("{name}-sso"));
    }
    Some(name.to_owned())
}

/// The highest role that a claim value gives, or the default role when none does.
fn role(settings: &PgSsoSettings, claims: &Map<String, Value>) -> Role {
    let default = Role::parse(&settings.default_role).unwrap_or(Role::Viewer);
    let mut given = claim_values(claims.get(&settings.role_claim));
    // A group of another app can be called "admin", so role names count only in a claim
    // that was made for roles.
    let role_names = !given.is_empty() && !settings.role_claim.eq_ignore_ascii_case(GROUPS_CLAIM);
    if given.is_empty() {
        given = claim_values(claims.get(GROUPS_CLAIM));
    }
    let listed = |all: &[String], value: &str| all.iter().any(|v| v.eq_ignore_ascii_case(value));
    let best = given.iter().filter_map(|value| {
        if listed(&settings.admin_values.0, value) {
            Some(Role::Admin)
        } else if listed(&settings.operator_values.0, value) {
            Some(Role::Operator)
        } else if role_names && value.eq_ignore_ascii_case("owner") {
            Some(Role::Admin)
        } else if role_names {
            Role::parse(value)
        } else {
            None
        }
    });
    best.max().unwrap_or(default)
}

fn claim_values(claim: Option<&Value>) -> Vec<&str> {
    let all = match claim {
        Some(Value::String(one)) => vec![one.as_str()],
        Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let all = all.into_iter().map(str::trim);
    all.filter(|value| !value.is_empty()).collect()
}
