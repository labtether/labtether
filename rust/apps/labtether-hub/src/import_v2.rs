//! `labtether-hub-rs import-v2`: moves a LabTether 2.0 Hub into the empty database of this one.

use std::fs;

use labtether_hub_db::{DatabaseTarget, resolve_database_target};
use labtether_hub_server::data_key::DataKey;
use labtether_hub_server::import_v2::{ImportSettings, parse_import_args, run_import};
use serde_json::Value;

use crate::encryption_key;
use crate::env_bootstrap::non_empty_env_with;

const OLD_URL: &str = "LABTETHER_V2_DATABASE_URL";
const OLD_PASSWORD_FILE: &str = "LABTETHER_V2_DATABASE_PASSWORD_FILE";
const OLD_KEY: &str = "LABTETHER_V2_ENCRYPTION_KEY";
const OLD_SECRETS_FILE: &str = "LABTETHER_V2_SECRETS_FILE";

/// Returns the exit code, or `None` when `args` are for something else.
pub async fn run(args: &[String], get: &impl Fn(&str) -> Option<String>) -> Option<i32> {
    let check = match parse_import_args(args) {
        Ok(None) => return None,
        Ok(Some(check)) => check,
        Err(err) => {
            eprintln!("labtether-hub: {err}");
            return Some(2);
        }
    };
    let settings = match settings(get, check) {
        Ok(settings) => settings,
        Err(err) => {
            eprintln!("labtether-hub: {err}");
            return Some(2);
        }
    };
    let new_key = || -> DataKey {
        let (key, note) = encryption_key::find_or_make(get, false);
        if let Some(note) = note {
            eprintln!("labtether-hub: {note}");
        }
        key
    };
    match run_import(settings, new_key).await {
        Ok(report) => {
            println!("{report}");
            Some(0)
        }
        Err(err) => {
            eprintln!("labtether-hub: {err}");
            Some(1)
        }
    }
}

fn settings(get: &impl Fn(&str) -> Option<String>, check: bool) -> Result<ImportSettings, String> {
    let needed = |name: &str, what: &str| {
        non_empty_env_with(get, name).ok_or_else(|| format!("Set {name} to {what}."))
    };
    let data_dir = encryption_key::data_folder(get);
    let new_url = match resolve_database_target(
        non_empty_env_with(get, "DATABASE_URL").as_deref(),
        &data_dir,
    )
    .map_err(|err| err.to_string())?
    {
        DatabaseTarget::Sqlite(u) | DatabaseTarget::Postgres(u) => u,
        DatabaseTarget::Memory => {
            return Err(
                "Set DATABASE_URL to a SQLite or PostgreSQL database, not memory://.".to_owned(),
            );
        }
    };
    let old_url = needed(OLD_URL, "the database of the LabTether 2.0 Hub")?;
    let read = |name: &str| -> Result<Option<String>, String> {
        let Some(path) = non_empty_env_with(get, name) else {
            return Ok(None);
        };
        let text = fs::read_to_string(&path);
        let text = text.map_err(|err| format!("Cannot read {path} from {name}: {err}"))?;
        Ok(Some(text.trim().to_owned()))
    };
    let secrets = read(OLD_SECRETS_FILE)?.map(|text| serde_json::from_str::<Value>(&text));
    let secrets = secrets
        .transpose()
        // The error of the parser could quote the file.
        .map_err(|_| {
            format!("The file in {OLD_SECRETS_FILE} is not the secrets.json of LabTether 2.0.")
        })?;
    let secret = |field: &str| {
        let text = secrets.as_ref()?.get(field)?.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_owned())
    };
    let old_key = non_empty_env_with(get, OLD_KEY).or_else(|| secret("encryption_key"));
    let old_key = old_key.ok_or_else(|| {
        format!(
            "Set {OLD_SECRETS_FILE} to the secrets.json in the data folder of the 2.0 Hub, or {OLD_KEY} to the encryption key it runs with."
        )
    })?;
    let has_password = url::Url::parse(&old_url).is_ok_and(|url| url.password().is_some());
    let old_password = match read(OLD_PASSWORD_FILE)? {
        Some(password) => Some(password),
        None if has_password => None,
        None => secret("postgres_password"),
    };
    Ok(ImportSettings {
        old_url,
        old_password,
        old_key,
        new_url,
        check,
    })
}
