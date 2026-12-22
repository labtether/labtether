//! The database of the old Hub, which is only read.

use std::str::FromStr;
use std::time::Duration;

use data_encoding::BASE64;
use labtether_pq_crypto::SealKey;
use serde::de::{Deserialize, DeserializeOwned, Deserializer};
use serde_json::Value;
use sqlx::postgres::PgConnectOptions;
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, ConnectOptions, PgConnection, Postgres};

use super::ImportSettings;

/// The last change to the database that LabTether 2.0 made.
const LAST_STEP: i64 = 113;
const LAST_STEP_NAME: &str = "ssh_host_key_pins";
const FIRST_STEP_NAME: &str = "core_schema";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const KEY_CHECK: &str = "labtether-encryption-key-check-v1";
const KEY_CHECK_PLACE: &str = "system_settings:encryption_key_check";
/// `SealKey` writes this in front of what LabTether 2.0 calls version 2.
const SEALED_VERSION: u8 = labtether_pq_crypto::SEAL_VERSION;

const NOT_A_HUB: &str = "The old database does not hold a LabTether 2.0 Hub. Check LABTETHER_V2_DATABASE_URL. Nothing was changed.";

pub(super) struct OldHub {
    conn: PgConnection,
    key: SealKey,
}

impl OldHub {
    /// Connects, starts one read-only view of the whole database, and refuses anything that
    /// is not a 2.0 Hub with this key.
    pub(super) async fn open(settings: &ImportSettings) -> Result<Self, String> {
        let key = read_key(&settings.old_key)?;
        let options = connect_options(settings)?;
        let conn = tokio::time::timeout(CONNECT_TIMEOUT, options.connect()).await;
        let conn = conn
            .map_err(|_| "The old database did not answer in 20 seconds.".to_owned())?
            .map_err(|err| format!("Cannot connect to the old database: {err}"))?;
        let mut old = Self { conn, key };
        old.execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        old.recognize().await?;
        old.check_key().await?;
        Ok(old)
    }

    async fn execute(&mut self, sql: &'static str) -> Result<(), String> {
        let done = sqlx::query::<Postgres>(sql).execute(&mut self.conn).await;
        done.map(|_| ()).map_err(reading)
    }

    async fn recognize(&mut self) -> Result<(), String> {
        if self.has_table("_sqlx_migrations").await? {
            return Err("LABTETHER_V2_DATABASE_URL is the database of a v3 Hub, not of the old one. Nothing was changed.".to_owned());
        }
        let known = "SELECT count(*) = 3 AS value FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'schema_migrations' \
             AND column_name IN ('version', 'name', 'checksum')";
        if self.value(known).await? != Value::Bool(true) {
            return Err(NOT_A_HUB.to_owned());
        }
        // A backup is restored in the order tables, rows, keys. Without the key the rows were cut off.
        let whole = "SELECT to_regclass('users') IS NULL OR EXISTS (SELECT 1 FROM pg_index \
             WHERE indrelid = to_regclass('users') AND indisprimary) AS value";
        if self.value(whole).await? != Value::Bool(true) {
            return Err("The old database is not complete, as after a restore that failed. Restore the backup again into an empty database. Nothing was changed.".to_owned());
        }
        let steps = "SELECT jsonb_object_agg(version::text, name) AS value FROM schema_migrations";
        let steps = self.value(steps).await?;
        let name = |step: i64| steps.get(step.to_string()).and_then(Value::as_str);
        if name(1) != Some(FIRST_STEP_NAME) {
            return Err(NOT_A_HUB.to_owned());
        }
        let numbers = steps.as_object().into_iter().flatten();
        let last = numbers.filter_map(|(step, _)| step.parse().ok()).max();
        match last.unwrap_or(0) {
            last if last < LAST_STEP => Err("The old Hub is older than LabTether 2.0. Update it to 2.0 first, start it once, then run this again. Nothing was changed.".to_owned()),
            LAST_STEP if name(LAST_STEP) == Some(LAST_STEP_NAME) => Ok(()),
            _ => Err("The old Hub is newer than LabTether 2.0, and this version cannot read it. Use a newer v3 Hub. Nothing was changed.".to_owned()),
        }
    }

    /// 2.0 keeps a known text that only its key opens.
    async fn check_key(&mut self) -> Result<(), String> {
        let saved = "SELECT value FROM system_settings WHERE key = 'encryption_key_check'";
        let saved = self.value(saved).await?;
        let Some(sealed) = saved.get("ciphertext").and_then(Value::as_str) else {
            return Err("The old Hub has never started with LabTether 2.0, so its key cannot be checked. Start it once, then run this again. Nothing was changed.".to_owned());
        };
        if self.decrypt(KEY_CHECK_PLACE, sealed).as_deref() == Some(KEY_CHECK) {
            return Ok(());
        }
        Err("This is not the encryption key of the old Hub. Use the encryption_key from the secrets.json in its data folder, or the LABTETHER_ENCRYPTION_KEY it runs with. Nothing was changed.".to_owned())
    }

    /// Opens a secret of 2.0. `place` is the ID of the record it belongs to.
    pub(super) fn decrypt(&self, place: &str, sealed: &str) -> Option<String> {
        let sealed = sealed.trim().strip_prefix("v2:")?;
        let mut bytes = vec![SEALED_VERSION];
        bytes.extend(BASE64.decode(sealed.as_bytes()).ok()?);
        String::from_utf8(self.key.open(place.as_bytes(), &bytes).ok()?).ok()
    }

    /// Reads the rows of a query that names its columns like the fields of `T`.
    pub(super) async fn rows<T: DeserializeOwned>(&mut self, sql: &str) -> Result<Vec<T>, String> {
        self.fetch(format!("SELECT to_jsonb(q) FROM ({sql}) q"))
            .await
    }

    async fn fetch<T: DeserializeOwned>(&mut self, sql: String) -> Result<Vec<T>, String> {
        let rows = sqlx::query_scalar::<Postgres, Json<Value>>(AssertSqlSafe(sql))
            .fetch_all(&mut self.conn)
            .await
            .map_err(reading)?;
        rows.into_iter()
            .map(|row| serde_json::from_value(row.0).map_err(reading))
            .collect()
    }

    /// Starts reading a long list in steps with [`Self::next_rows`].
    pub(super) async fn start_reading(&mut self, sql: &str) -> Result<(), String> {
        let sql =
            format!("DECLARE long_list NO SCROLL CURSOR FOR SELECT to_jsonb(q) FROM ({sql}) q");
        let started = sqlx::query::<Postgres>(AssertSqlSafe(sql));
        let started = started.execute(&mut self.conn).await;
        started.map(|_| ()).map_err(reading)
    }

    /// Returns no rows, and ends the list, when everything was read.
    pub(super) async fn next_rows<T: DeserializeOwned>(&mut self) -> Result<Vec<T>, String> {
        let rows = self.fetch("FETCH 2000 FROM long_list".to_owned()).await?;
        if rows.is_empty() {
            self.execute("CLOSE long_list").await?;
        }
        Ok(rows)
    }

    /// The column `value` of the only row, or null.
    pub(super) async fn value(&mut self, sql: &str) -> Result<Value, String> {
        let rows: Vec<Value> = self.rows(sql).await?;
        let first = rows.into_iter().next();
        Ok(first.map_or(Value::Null, |mut row| row["value"].take()))
    }

    pub(super) async fn count(&mut self, sql: &str) -> Result<usize, String> {
        let sql = format!("SELECT count(*) AS value FROM {sql}");
        let count = self.value(&sql).await?.as_u64().unwrap_or(0);
        Ok(usize::try_from(count).unwrap_or(usize::MAX))
    }

    async fn has_table(&mut self, name: &str) -> Result<bool, String> {
        let sql = format!("SELECT to_regclass('{name}') IS NOT NULL AS value");
        Ok(self.value(&sql).await? == Value::Bool(true))
    }
}

fn reading(err: impl std::fmt::Display) -> String {
    format!("Cannot read the old database: {err}")
}

fn read_key(text: &str) -> Result<SealKey, String> {
    let bytes = BASE64.decode(text.trim().as_bytes()).ok();
    let bytes: Option<[u8; 32]> = bytes.and_then(|bytes| bytes.try_into().ok());
    let key = bytes.and_then(|bytes| SealKey::from_bytes(bytes).ok());
    key.ok_or_else(|| "The encryption key of the old Hub must be 32 bytes in base64.".to_owned())
}

fn connect_options(settings: &ImportSettings) -> Result<PgConnectOptions, String> {
    let options = PgConnectOptions::from_str(settings.old_url.trim())
        .map_err(|_| "LABTETHER_V2_DATABASE_URL is not a PostgreSQL address, such as postgres://labtether@old-postgres:5432/labtether.".to_owned())?;
    let options = match &settings.old_password {
        Some(password) => options.password(password),
        None => options,
    };
    Ok(options.application_name("labtether import-v2").options([
        // PostgreSQL refuses every change in this session.
        ("default_transaction_read_only", "on"),
        ("statement_timeout", "600000"),
        ("idle_in_transaction_session_timeout", "0"),
    ]))
}

/// For lists and maps: 2.0 saved an empty one as `null`.
pub(super) fn or_empty<'de, D, T>(from: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::deserialize(from)?.unwrap_or_default())
}

/// SQL for a time as Unix seconds, or null.
pub(super) fn unix(column: &str) -> String {
    format!("floor(extract(epoch FROM {column}))::bigint")
}
