//! Accounts and API keys.

use labtether_hub_core::auth::{HUB_KEY_OWNER_ID, PasswordHash, validate_scopes};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Plan;
use super::old_hub::{OldHub, or_empty, unix};
use super::report::Section;

const LONGEST_NAME: usize = 128;
pub(super) const SET_UP_SSO: &str = "Set up single sign-on on the Security page";
const ADD_ACCOUNT: &str = "Add the account on the Users page";
const SET_PASSWORD: &str =
    "Set a password on the Users page, or remove the account when single sign-on makes a new one";
const NEW_KEY: &str = "Make a new API key on the Security page, if a program still needs it";
/// Not a hash, so nobody can sign in with it.
const NO_PASSWORD: &str = "moved:no-password";

#[derive(Deserialize)]
struct OldUser {
    id: String,
    username: String,
    password_hash: String,
    role: String,
    auth_provider: String,
    second_factor: bool,
    created: i64,
    updated: i64,
}

#[derive(Deserialize)]
struct OldKey {
    id: String,
    name: String,
    prefix: String,
    secret_hash: String,
    role: String,
    #[serde(deserialize_with = "or_empty")]
    scopes: Vec<String>,
    #[serde(deserialize_with = "or_empty")]
    allowed_devices: Vec<String>,
    created_by: String,
    created: i64,
    last_used: Option<i64>,
    expires: Option<i64>,
}

/// 2.0 also had an owner, who could do everything an admin can.
fn role(old: &str) -> Option<&'static str> {
    match old {
        "owner" | "admin" => Some("admin"),
        "operator" => Some("operator"),
        "viewer" => Some("viewer"),
        _ => None,
    }
}

pub(super) async fn add(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let mut users = add_users(old, plan).await?;
    add_keys(old, plan, &mut users).await?;
    plan.tables.insert(0, ("users", users));
    Ok(())
}

async fn add_users(old: &mut OldHub, plan: &mut Plan) -> Result<Vec<Value>, String> {
    let sql = format!(
        "SELECT id, username, password_hash, role, auth_provider, \
         totp_verified_at IS NOT NULL AS second_factor, \
         {} AS created, {} AS updated FROM users ORDER BY created_at, id",
        unix("created_at"),
        unix("updated_at")
    );
    let mut section = Section::new("Accounts");
    let mut rows: Vec<Value> = Vec::new();
    let (mut no_password, mut second_factor, mut admin_can_sign_in) =
        (Vec::new(), Vec::new(), false);
    for user in old.rows::<OldUser>(&sql).await? {
        plan.actors.insert(user.id.clone(), user.username.clone());
        let name = user.username.trim().to_ascii_lowercase();
        let bad = |c: char| c.is_whitespace() || c.is_control();
        if name.is_empty() || name.len() > LONGEST_NAME || name.contains(bad) {
            section.again(
                &user.username,
                "v3 allows no spaces in a user name, and 128 letters at most.",
                ADD_ACCOUNT,
            );
            continue;
        }
        if rows.iter().any(|row| row["username"] == name.as_str()) || name == "system-admin" {
            section.again(
                &user.username,
                "Another account has this name in v3, which does not tell capitals apart.",
                ADD_ACCOUNT,
            );
            continue;
        }
        let Some(role) = role(&user.role) else {
            section.again(
                &user.username,
                "This account has a role that v3 does not have.",
                ADD_ACCOUNT,
            );
            continue;
        };
        let usable =
            user.auth_provider == "local" && PasswordHash::parse(&user.password_hash).is_ok();
        if usable {
            admin_can_sign_in |= role == "admin";
        } else {
            section.to_do(SET_UP_SSO, "");
            section.to_do(SET_PASSWORD, &user.username);
            no_password.push(user.username.clone());
        }
        if user.second_factor {
            section.to_do(
                "Turn on two-factor sign-in on the Security page, each for their own account",
                &user.username,
            );
            second_factor.push(user.username.clone());
        }
        section.moves(&user.username);
        rows.push(json!({
            "id": user.id,
            "username": name,
            "display_name": "",
            "role": role,
            "password_hash": if usable { user.password_hash.as_str() } else { NO_PASSWORD },
            "disabled": false,
            "created_unix": user.created,
            "updated_unix": user.updated,
        }));
    }
    if !second_factor.is_empty() {
        section.note(format!(
            "The second factor of {} does not move. These accounts sign in with the password only until it is on again.",
            names(&second_factor)
        ));
    }
    if !no_password.is_empty() {
        section.note(format!(
            "Signed in through single sign-on: {}. An account without a password cannot sign in, and v3 does not connect it with the provider. With single sign-on in v3 the person gets a new account at the first sign-in.",
            names(&no_password)
        ));
    }
    if !admin_can_sign_in {
        section.note("No admin has a password that v3 can use. Sign in with the API token of the v3 Hub and set one under Users.");
    }
    plan.report.add(section);
    Ok(rows)
}

fn names(list: &[String]) -> String {
    let shown: Vec<String> = list.iter().map(|name| super::report::shown(name)).collect();
    shown.join(", ")
}

async fn add_keys(old: &mut OldHub, plan: &mut Plan, users: &mut Vec<Value>) -> Result<(), String> {
    let sql = format!(
        "SELECT id, name, prefix, secret_hash, role, scopes, \
         allowed_assets AS allowed_devices, created_by, \
         {} AS created, {} AS last_used, {} AS expires FROM api_keys ORDER BY created_at, id",
        unix("created_at"),
        unix("last_used_at"),
        unix("expires_at")
    );
    let mut section = Section::new("API keys");
    let mut rows = Vec::new();
    for key in old.rows::<OldKey>(&sql).await? {
        for id in [key.id.clone(), format!("apikey:{}", key.id)] {
            plan.actors.insert(id, key.name.clone());
        }
        if key.expires.is_some_and(|end| end <= plan.now) {
            section.stays(&key.name, "This key has expired.");
            continue;
        }
        if !key.allowed_devices.is_empty() {
            section.again(
                &key.name,
                "This key was limited to some devices. A key of v3 reaches every device.",
                NEW_KEY,
            );
            continue;
        }
        let (Some(role), Ok(scopes)) = (role(&key.role), validate_scopes(&key.scopes)) else {
            section.again(
                &key.name,
                "This key has rights that v3 does not have.",
                NEW_KEY,
            );
            continue;
        };
        let name = key.name.trim();
        if name.is_empty() || name.len() > LONGEST_NAME {
            section.again(
                &key.name,
                "The name of this key is empty or too long for v3.",
                NEW_KEY,
            );
            continue;
        }
        let owner = if users
            .iter()
            .any(|user| user["id"] == key.created_by.as_str())
        {
            key.created_by.as_str()
        } else {
            HUB_KEY_OWNER_ID
        };
        section.moves(&key.name);
        rows.push(json!({
            "id": key.id,
            "user_id": owner,
            "name": name,
            "key_prefix": key.prefix,
            "key_hash": key.secret_hash,
            "scopes": scopes,
            "role": role,
            "created_unix": key.created,
            "last_used_unix": key.last_used,
            "expires_unix": key.expires,
            "revoked": false,
        }));
    }
    if rows.iter().any(|row| row["user_id"] == HUB_KEY_OWNER_ID) {
        // The same row that the Hub makes for keys without a person behind them.
        users.push(json!({
            "id": HUB_KEY_OWNER_ID,
            "username": "system-admin",
            "display_name": "System Admin",
            "role": "admin",
            "password_hash": "system:disabled",
            "disabled": true,
            "created_unix": plan.now,
            "updated_unix": plan.now,
        }));
    }
    if !rows.is_empty() {
        section.note("Programs that use these keys go on working when they get the address and the certificate of the v3 Hub.");
    }
    plan.report.add(section);
    plan.put("api_keys", rows);
    Ok(())
}
