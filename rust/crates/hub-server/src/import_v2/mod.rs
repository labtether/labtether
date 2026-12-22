//! Moves a LabTether 2.0 Hub into an empty database of this version.
//!
//! The old database is only read, in one read-only transaction, so its Hub can keep running.
//! Every kind of record is a part with its own file: a part reads the old rows, adds the new
//! ones to the [`Plan`] and says in the [`Report`] what moves and what does not. A check stops
//! there. The real run then writes everything in one transaction, or nothing.

mod alerts;
mod automation;
mod connections;
mod devices;
mod groups;
mod history;
mod old_hub;
mod people;
mod report;
mod services;
mod settings;
mod stays;
mod target;

use std::collections::HashMap;

use labtether_hub_db::unix_now;
use serde_json::{Value, json};

use crate::data_key::DataKey;
use old_hub::OldHub;
pub use report::Report;

const COMMAND: &str = "import-v2";

/// Where to read from and where to write to. Passwords and keys come from the environment,
/// because other people on the machine can see the arguments of a command.
#[derive(Clone)]
pub struct ImportSettings {
    pub old_url: String,
    /// Used when `old_url` has no password.
    pub old_password: Option<String>,
    pub old_key: String,
    pub new_url: String,
    /// Only say what would happen.
    pub check: bool,
}

/// Returns `None` for other commands, else whether `--check` was given.
pub fn parse_import_args(args: &[String]) -> Result<Option<bool>, String> {
    match args {
        [command, rest @ ..] if command == COMMAND => match rest {
            [] => Ok(Some(false)),
            [flag] if flag == "--check" => Ok(Some(true)),
            [other, ..] => Err(format!(
                "{COMMAND} does not know '{other}'. It takes --check or nothing."
            )),
        },
        _ => Ok(None),
    }
}

/// What the parts found, and the rows to write.
struct Plan {
    now: i64,
    report: Report,
    /// In the order in which the rows can be written.
    tables: Vec<(&'static str, Vec<Value>)>,
    /// Names of accounts and API keys by the ID that 2.0 wrote next to their work.
    actors: HashMap<String, String>,
    /// New device IDs by the old ones.
    devices: HashMap<String, String>,
    device_names: HashMap<String, String>,
    groups: HashMap<String, groups::MovedGroup>,
}

impl Plan {
    fn new(now: i64, report: Report) -> Self {
        Self {
            now,
            report,
            tables: Vec::new(),
            actors: HashMap::new(),
            devices: HashMap::new(),
            device_names: HashMap::new(),
            groups: HashMap::new(),
        }
    }

    fn put(&mut self, table: &'static str, rows: Vec<Value>) {
        if !rows.is_empty() {
            self.tables.push((table, rows));
        }
    }

    fn actor(&self, id: &str) -> String {
        let known = self.actors.get(id.trim());
        let id = known.map_or(id.trim(), String::as_str);
        if id.is_empty() { "system" } else { id }.to_owned()
    }

    /// The name of an old device, for the report.
    fn device_name<'a>(&'a self, old_id: &'a str) -> &'a str {
        self.device_names.get(old_id).map_or(old_id, String::as_str)
    }
}

/// Runs the import, or only the check. `key` gives the key of the new Hub, and is asked only
/// when the new database turned out to be empty and there is something to write.
pub async fn run_import(
    given: ImportSettings,
    key: impl FnOnce() -> DataKey,
) -> Result<Report, String> {
    target::refuse_unless_empty(&given.new_url).await?;
    let mut old = OldHub::open(&given).await?;
    let mut plan = Plan::new(unix_now(), Report::new(given.check));
    let key = if given.check { None } else { Some(key()) };

    people::add(&mut old, &mut plan).await?;
    let links = connections::add(&mut old, &mut plan, key.as_ref()).await?;
    devices::add(&mut old, &mut plan, &links).await?;
    groups::add(&mut old, &mut plan).await?;
    groups::add_links(&mut old, &mut plan).await?;
    services::add(&mut old, &mut plan).await?;
    alerts::add(&mut old, &mut plan).await?;
    automation::add(&mut old, &mut plan).await?;
    automation::add_webhooks(&mut old, &mut plan, key.as_ref()).await?;
    settings::add(&mut old, &mut plan).await?;
    history::count(&mut old, &mut plan).await?;
    stays::add(&mut old, &mut plan).await?;

    if !given.check {
        let tables = std::mem::take(&mut plan.tables);
        let mut new = target::Target::open(&given.new_url).await?;
        new.write(tables).await?;
        history::write(&mut old, &mut new, &plan).await?;
        new.commit().await?;
    }
    Ok(plan.report)
}

/// A row of `encrypted_secrets`.
fn sealed_row(scope: &str, name: &str, sealed: &[u8], now: i64) -> Value {
    json!({
        "scope": scope,
        "name": name,
        "version": 1,
        "ciphertext": format!("\\x{}", data_encoding::HEXLOWER.encode(sealed)),
        "created_unix": now,
        "updated_unix": now,
    })
}
