//! The empty database that the import fills.

use std::str::FromStr;
use std::time::Duration;

use labtether_hub_db::PostgresStore;
use serde_json::Value;
use sqlx::postgres::PgConnectOptions;
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, PgConnection, Postgres};

const ROWS_AT_ONCE: usize = 500;
/// Two imports into one database wait for each other here.
const LOCK: &str = "SELECT pg_try_advisory_xact_lock(7236418205)";
/// Columns that count up by themselves. The Hub must go on after the imported rows.
const COUNTERS: [(&str, &str); 3] = [
    ("audit_chain", "seq"),
    ("metric_points", "id"),
    ("log_entries", "id"),
];

/// Looks at the new database without changing it.
pub(super) async fn refuse_unless_empty(url: &str) -> Result<(), String> {
    let options = connect_options(url)?.options([("default_transaction_read_only", "on")]);
    let mut conn = connect(options).await?;
    let found = match look(&mut conn).await {
        Ok(()) => refuse_unless_alone(&mut conn).await,
        found => found,
    };
    let _ = conn.close().await;
    found
}

/// A running Hub keeps its own picture of the database and would not see what was imported.
async fn refuse_unless_alone(conn: &mut PgConnection) -> Result<(), String> {
    // A connection that was closed a moment ago is still listed.
    for _ in 0..30 {
        let others: i64 = sqlx::query_scalar::<Postgres, i64>(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
             AND pid <> pg_backend_pid() AND backend_type = 'client backend'",
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(database)?;
        if others == 0 {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("Another program uses the new database. Stop the v3 Hub, then run this again. Nothing was changed.".to_owned())
}

async fn look(conn: &mut PgConnection) -> Result<(), String> {
    let tables: Vec<String> = sqlx::query_scalar::<Postgres, String>(
        "SELECT tablename::text FROM pg_tables WHERE schemaname = current_schema() ORDER BY 1",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(database)?;
    if tables.iter().any(|table| table == "schema_migrations") {
        return Err(
            "DATABASE_URL is the database of an old Hub, not of a v3 Hub. Nothing was changed."
                .to_owned(),
        );
    }
    let of_v3 = |table: &String| table == "_sqlx_migrations";
    if !tables.is_empty() && !tables.iter().any(of_v3) {
        return Err("DATABASE_URL holds the tables of another program. Give the v3 Hub a database of its own. Nothing was changed.".to_owned());
    }
    let mut filled = Vec::new();
    for table in tables.iter().filter(|table| !of_v3(table)) {
        let sql = format!("SELECT EXISTS (SELECT 1 FROM \"{table}\")");
        let has_rows = sqlx::query_scalar::<Postgres, bool>(AssertSqlSafe(sql))
            .fetch_one(&mut *conn)
            .await
            .map_err(database)?;
        if has_rows {
            filled.push(words(table));
        }
    }
    if filled.is_empty() {
        return Ok(());
    }
    Err(format!(
        "The new Hub is not empty: it has {}. An import fills an empty Hub only. Give the v3 Hub a new database and run this before its first start. Nothing was changed.",
        filled.join(", ")
    ))
}

fn words(table: &str) -> String {
    match table {
        "users" => "accounts".to_owned(),
        "assets" => "devices".to_owned(),
        "asset_groups" => "groups".to_owned(),
        "audit_chain" => "an audit log".to_owned(),
        "metric_points" => "measurements".to_owned(),
        "log_entries" => "log lines".to_owned(),
        "service_catalog" => "services".to_owned(),
        "synthetic_checks" => "health checks".to_owned(),
        "runtime_settings" => "settings".to_owned(),
        other => other.replace('_', " "),
    }
}

pub(super) struct Target {
    conn: PgConnection,
}

impl Target {
    /// Makes the tables and starts the transaction that everything is written in.
    pub(super) async fn open(url: &str) -> Result<Self, String> {
        let store = PostgresStore::connect_and_migrate(url).await;
        store.map_err(database)?.pool().close().await;

        let mut conn = connect(connect_options(url)?).await?;
        refuse_unless_alone(&mut conn).await?;
        execute(&mut conn, "BEGIN").await?;
        let alone = sqlx::query_scalar::<Postgres, bool>(LOCK);
        if !alone.fetch_one(&mut conn).await.map_err(database)? {
            return Err("Another import into this database is running.".to_owned());
        }
        look(&mut conn).await?;
        Ok(Self { conn })
    }

    pub(super) async fn write(
        &mut self,
        tables: Vec<(&'static str, Vec<Value>)>,
    ) -> Result<(), String> {
        for (table, rows) in tables {
            for rows in rows.chunks(ROWS_AT_ONCE) {
                self.insert(table, rows).await?;
            }
        }
        Ok(())
    }

    /// Adds rows that all have the same fields. Other columns get their default.
    pub(super) async fn insert(&mut self, table: &str, rows: &[Value]) -> Result<(), String> {
        let Some(first) = rows.first().and_then(Value::as_object) else {
            return Ok(());
        };
        let columns: Vec<&str> = first.keys().map(String::as_str).collect();
        let columns = columns.join(", ");
        let sql = format!(
            "INSERT INTO {table} ({columns}) \
             SELECT {columns} FROM jsonb_populate_recordset(NULL::{table}, $1::jsonb)"
        );
        let done = sqlx::query::<Postgres>(AssertSqlSafe(sql))
            .bind(Json(rows))
            .execute(&mut self.conn)
            .await
            .map_err(|err| not_written(table, &err))?;
        if done.rows_affected() == rows.len() as u64 {
            return Ok(());
        }
        Err(not_written(table, &"not every record was saved"))
    }

    pub(super) async fn commit(mut self) -> Result<(), String> {
        for (table, column) in COUNTERS {
            let sql = format!(
                "SELECT setval(pg_get_serial_sequence('{table}', '{column}'), \
                 GREATEST(max({column}), 1), max({column}) IS NOT NULL) FROM {table}"
            );
            let done = sqlx::query::<Postgres>(AssertSqlSafe(sql));
            done.execute(&mut self.conn)
                .await
                .map_err(|err| not_written(table, &err))?;
        }
        execute(&mut self.conn, "COMMIT").await?;
        let _ = self.conn.close().await;
        Ok(())
    }
}

async fn execute(conn: &mut PgConnection, sql: &'static str) -> Result<(), String> {
    let done = sqlx::query::<Postgres>(sql).execute(conn).await;
    done.map(|_| ()).map_err(database)
}

fn connect_options(url: &str) -> Result<PgConnectOptions, String> {
    let options = PgConnectOptions::from_str(url.trim());
    let options = options.map_err(|_| "DATABASE_URL is not a PostgreSQL address.".to_owned())?;
    Ok(options.options([
        ("statement_timeout", "600000"),
        ("idle_in_transaction_session_timeout", "0"),
    ]))
}

async fn connect(options: PgConnectOptions) -> Result<PgConnection, String> {
    let wait = Duration::from_secs(20);
    let conn = tokio::time::timeout(wait, options.connect()).await;
    let conn = conn.map_err(|_| "The new database did not answer in 20 seconds.".to_owned())?;
    conn.map_err(database)
}

fn database(err: impl std::fmt::Display) -> String {
    format!("Cannot use the new database: {err}")
}

fn not_written(table: &str, err: &impl std::fmt::Display) -> String {
    format!(
        "Cannot save {}: {err}. Nothing was moved, and the new database is still empty.",
        words(table)
    )
}
