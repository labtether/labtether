//! SQLite JSON snapshot export and transactional restore compatible with PostgreSQL v2 backups.

use std::collections::BTreeMap;

use serde_json::{Map, Number, Value};
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, Column, Row, Sqlite, SqliteConnection, SqlitePool, TypeInfo, ValueRef};

use crate::backup::{HubSnapshot, SNAPSHOT_FORMAT_VERSION};
use crate::pg_backup::{BACKUP_TABLES, SERIAL_SEQUENCES};
use crate::store::{StoreError, StoredAlert, StoredAsset};

/// Exact `(table, column)` pairs stored as JSONB in PostgreSQL and JSON TEXT in SQLite.
const JSON_COLUMNS: &[(&str, &str)] = &[
    ("assets", "capabilities"),
    ("api_keys", "scopes"),
    ("asset_groups", "profile"),
    ("failover_policies", "standby_asset_ids"),
    ("saved_actions", "steps"),
    ("schedules", "targets"),
    ("webhooks", "events"),
    ("webhook_deliveries", "payload"),
    ("job_queue", "payload"),
    ("service_catalog", "tags"),
    ("update_plans", "scopes"),
    ("update_plans", "plan_targets"),
    ("update_plans", "plan_results"),
    ("runtime_settings", "value_json"),
    ("user_two_factor", "recovery_codes"),
    ("sso_settings", "scopes"),
    ("sso_settings", "admin_values"),
    ("sso_settings", "operator_values"),
    ("notification_channels", "settings"),
    ("notification_channels", "device_ids"),
    ("notification_channels", "group_ids"),
    ("notification_channels", "progress"),
    ("push_phones", "preferences"),
    ("device_incidents", "data"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColKind {
    Text,
    Json,
    Int,
    Bool,
    Real,
    Blob,
}

#[derive(Debug, Clone)]
struct ColumnMeta {
    name: String,
    kind: ColKind,
}

fn is_json_column(table: &str, col: &str) -> bool {
    JSON_COLUMNS.contains(&(table, col))
}

fn classify_column(table: &str, col: &str, declared_type: &str) -> ColKind {
    if is_json_column(table, col) {
        return ColKind::Json;
    }
    let upper = declared_type.trim().to_ascii_uppercase();
    if upper.contains("BOOL") {
        ColKind::Bool
    } else if upper.contains("BLOB") {
        ColKind::Blob
    } else if upper.contains("REAL") || upper.contains("DOUBLE") || upper.contains("FLOA") {
        ColKind::Real
    } else if upper.contains("INT") {
        ColKind::Int
    } else {
        ColKind::Text
    }
}

async fn table_columns(
    conn: &mut SqliteConnection,
    table: &str,
) -> Result<Vec<ColumnMeta>, StoreError> {
    let pragma = format!("PRAGMA table_info({table})");
    let rows = sqlx::query::<Sqlite>(AssertSqlSafe(pragma))
        .fetch_all(&mut *conn)
        .await?;
    let mut cols = Vec::with_capacity(rows.len());
    for row in rows {
        let name: String = row.try_get("name")?;
        let declared: String = row.try_get("type")?;
        let kind = classify_column(table, &name, &declared);
        cols.push(ColumnMeta { name, kind });
    }
    Ok(cols)
}

fn encode_hex_pg(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(2 + bytes.len() * 2);
    out.push_str("\\x");
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn decode_hex_pg(raw: &str) -> Result<Vec<u8>, StoreError> {
    let hex = raw.strip_prefix("\\x").unwrap_or(raw);
    if !hex.len().is_multiple_of(2) {
        return Err(StoreError::InvalidSnapshot(
            "invalid hex byte length in snapshot".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair)
            .map_err(|_| StoreError::InvalidSnapshot("non-utf8 hex in snapshot".to_owned()))?;
        let b = u8::from_str_radix(s, 16)
            .map_err(|_| StoreError::InvalidSnapshot("invalid hex byte in snapshot".to_owned()))?;
        out.push(b);
    }
    Ok(out)
}

fn row_to_json(row: &SqliteRow, cols: &[ColumnMeta]) -> Result<Value, StoreError> {
    let mut obj = Map::with_capacity(cols.len());
    for (idx, meta) in cols.iter().enumerate() {
        let raw_ref = row.try_get_raw(idx)?;
        if raw_ref.is_null() {
            obj.insert(meta.name.clone(), Value::Null);
            continue;
        }
        let val = match meta.kind {
            ColKind::Bool => {
                let b: bool = row.try_get(idx)?;
                Value::Bool(b)
            }
            ColKind::Int => {
                let n: i64 = row.try_get(idx)?;
                Value::Number(Number::from(n))
            }
            ColKind::Real => {
                let f: f64 = row.try_get(idx)?;
                Number::from_f64(f)
                    .map(Value::Number)
                    .unwrap_or(Value::Null)
            }
            ColKind::Blob => {
                let bytes: Vec<u8> = row.try_get(idx)?;
                Value::String(encode_hex_pg(&bytes))
            }
            ColKind::Json => {
                let text: String = row.try_get(idx)?;
                serde_json::from_str(&text)?
            }
            ColKind::Text => match row.column(idx).type_info().name() {
                "INTEGER" => Value::Number(Number::from(row.try_get::<i64, _>(idx)?)),
                _ => Value::String(row.try_get::<String, _>(idx)?),
            },
        };
        obj.insert(meta.name.clone(), val);
    }
    Ok(Value::Object(obj))
}

pub(crate) async fn export_all_tables_sqlite(
    pool: &SqlitePool,
    assets: Vec<StoredAsset>,
    alerts: Vec<StoredAlert>,
) -> Result<HubSnapshot, StoreError> {
    let mut tx = pool.begin().await?;
    let mut tables = BTreeMap::new();
    for spec in BACKUP_TABLES {
        let cols = table_columns(&mut tx, spec.name).await?;
        let col_list: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        let query = format!(
            "SELECT {} FROM {} ORDER BY {}",
            col_list.join(", "),
            spec.name,
            spec.order_by
        );
        let rows = sqlx::query::<Sqlite>(AssertSqlSafe(query))
            .fetch_all(&mut *tx)
            .await?;
        let mut json_rows = Vec::with_capacity(rows.len());
        for row in &rows {
            json_rows.push(row_to_json(row, &cols)?);
        }
        tables.insert(spec.name.to_owned(), json_rows);
    }
    tx.commit().await?;
    Ok(HubSnapshot::with_tables(assets, alerts, tables))
}

/// Inserts a slice of JSON row objects into `table` on SQLite using schema column metadata.
pub async fn insert_json_rows_sqlite(
    conn: &mut SqliteConnection,
    table: &str,
    rows: &[Value],
) -> Result<(), StoreError> {
    if rows.is_empty() {
        return Ok(());
    }
    let cols = table_columns(&mut *conn, table).await?;
    for row in rows {
        let Some(obj) = row.as_object() else {
            return Err(StoreError::InvalidSnapshot(format!(
                "snapshot table '{table}' contains a non-object row"
            )));
        };
        let mut present: Vec<(&ColumnMeta, &Value)> = Vec::with_capacity(cols.len());
        for meta in &cols {
            if let Some(v) = obj.get(&meta.name) {
                present.push((meta, v));
            }
        }
        if present.is_empty() {
            continue;
        }
        let col_names: Vec<&str> = present.iter().map(|(m, _)| m.name.as_str()).collect();
        let placeholders: Vec<String> = (1..=present.len()).map(|i| format!("${i}")).collect();
        let sql = format!(
            "INSERT INTO {table} ({}) VALUES ({})",
            col_names.join(", "),
            placeholders.join(", ")
        );
        let mut query = sqlx::query::<Sqlite>(AssertSqlSafe(sql));
        for (meta, value) in present {
            query = bind_json_value(query, meta, value)?;
        }
        query.execute(&mut *conn).await?;
    }
    Ok(())
}

fn bind_json_value<'q>(
    query: sqlx::query::Query<'q, Sqlite, sqlx::sqlite::SqliteArguments>,
    meta: &ColumnMeta,
    value: &Value,
) -> Result<sqlx::query::Query<'q, Sqlite, sqlx::sqlite::SqliteArguments>, StoreError> {
    if value.is_null() {
        return Ok(match meta.kind {
            ColKind::Blob => query.bind(Option::<Vec<u8>>::None),
            ColKind::Int => query.bind(Option::<i64>::None),
            ColKind::Bool => query.bind(Option::<bool>::None),
            ColKind::Real => query.bind(Option::<f64>::None),
            ColKind::Text | ColKind::Json => query.bind(Option::<String>::None),
        });
    }
    Ok(match meta.kind {
        ColKind::Bool => {
            let b = value
                .as_bool()
                .or_else(|| value.as_i64().map(|n| n != 0))
                .ok_or_else(|| {
                    StoreError::InvalidSnapshot(format!("column '{}' expects boolean", meta.name))
                })?;
            query.bind(b)
        }
        ColKind::Int => {
            let n = value.as_i64().ok_or_else(|| {
                StoreError::InvalidSnapshot(format!("column '{}' expects integer", meta.name))
            })?;
            query.bind(n)
        }
        ColKind::Real => {
            let f = value.as_f64().ok_or_else(|| {
                StoreError::InvalidSnapshot(format!("column '{}' expects float", meta.name))
            })?;
            query.bind(f)
        }
        ColKind::Blob => {
            let bytes = match value {
                Value::String(s) => decode_hex_pg(s)?,
                Value::Array(arr) => arr
                    .iter()
                    .map(|v| {
                        v.as_u64()
                            .and_then(|n| u8::try_from(n).ok())
                            .ok_or_else(|| {
                                StoreError::InvalidSnapshot(format!(
                                    "column '{}' expects byte array",
                                    meta.name
                                ))
                            })
                    })
                    .collect::<Result<Vec<u8>, _>>()?,
                _ => {
                    return Err(StoreError::InvalidSnapshot(format!(
                        "column '{}' expects hex blob string",
                        meta.name
                    )));
                }
            };
            query.bind(bytes)
        }
        ColKind::Json => query.bind(serde_json::to_string(value)?),
        ColKind::Text => match value {
            Value::String(s) => query.bind(s.clone()),
            other => query.bind(other.to_string()),
        },
    })
}

pub(crate) async fn restore_snapshot_tx_sqlite(
    pool: &SqlitePool,
    snapshot: HubSnapshot,
) -> Result<(), StoreError> {
    snapshot.validate()?;
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;

    if snapshot.format_version == SNAPSHOT_FORMAT_VERSION && !snapshot.tables.is_empty() {
        for spec in BACKUP_TABLES.iter().rev() {
            let delete_sql = format!("DELETE FROM {}", spec.name);
            sqlx::query::<Sqlite>(AssertSqlSafe(delete_sql))
                .execute(&mut *tx)
                .await?;
        }
        for spec in BACKUP_TABLES {
            if let Some(rows) = snapshot.tables.get(spec.name) {
                insert_json_rows_sqlite(&mut tx, spec.name, rows).await?;
            }
        }
        realign_sqlite_sequences(&mut tx).await?;
    } else {
        sqlx::query::<Sqlite>("DELETE FROM alert_incidents")
            .execute(&mut *tx)
            .await?;
        sqlx::query::<Sqlite>("DELETE FROM assets")
            .execute(&mut *tx)
            .await?;
        for asset in &snapshot.assets {
            sqlx::query::<Sqlite>(
                "INSERT INTO assets (asset_id, name, status, platform, capabilities, last_seen_unix, device_type, source) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(&asset.asset_id)
            .bind(&asset.name)
            .bind(&asset.status)
            .bind(&asset.platform)
            .bind(sqlx::types::Json(&asset.capabilities))
            .bind(asset.last_seen_unix)
            .bind(&asset.device_type)
            .bind(&asset.source)
            .execute(&mut *tx)
            .await?;
        }
        for alert in &snapshot.alerts {
            sqlx::query::<Sqlite>(
                "INSERT INTO alert_incidents (asset_id, summary, active, acknowledged, updated_unix) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(&alert.asset_id)
            .bind(&alert.summary)
            .bind(alert.active)
            .bind(alert.acknowledged)
            .bind(alert.updated_unix)
            .execute(&mut *tx)
            .await?;
        }
    }

    tx.commit().await?;
    let _ = sqlx::query::<Sqlite>("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(pool)
        .await;
    Ok(())
}

/// Updates `sqlite_sequence` for all autoincrement tables after bulk restore/import.
pub async fn realign_sqlite_sequences(conn: &mut SqliteConnection) -> Result<(), StoreError> {
    for &(table, col) in SERIAL_SEQUENCES {
        let max_val: Option<i64> =
            sqlx::query_scalar(AssertSqlSafe(format!("SELECT MAX({col}) FROM {table}")))
                .fetch_one(&mut *conn)
                .await?;
        sqlx::query::<Sqlite>("DELETE FROM sqlite_sequence WHERE name = $1")
            .bind(table)
            .execute(&mut *conn)
            .await?;
        if let Some(max_val) = max_val {
            sqlx::query::<Sqlite>("INSERT INTO sqlite_sequence (name, seq) VALUES ($1, $2)")
                .bind(table)
                .bind(max_val)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::JSON_COLUMNS;
    use crate::postgres::MIGRATOR;

    /// Risk: a new JSONB column added to PostgreSQL migrations is missed in `JSON_COLUMNS`,
    /// causing SQLite backup export to double-encode it as a JSON string instead of an object/array.
    #[test]
    fn json_column_registry_matches_all_postgres_jsonb_columns() {
        let mut pg_jsonb = BTreeSet::new();
        let mut current_table: Option<String> = None;
        for migration in MIGRATOR.iter() {
            for raw_line in migration.sql.as_str().lines() {
                let line = raw_line.trim();
                if let Some(rest) = line.strip_prefix("CREATE TABLE IF NOT EXISTS ") {
                    current_table = rest.split([' ', '(']).next().map(str::to_owned);
                } else if line.starts_with("ALTER TABLE ") && line.contains(" JSONB") {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if let (Some(table), Some(col_idx)) = (
                        parts.get(2),
                        parts
                            .iter()
                            .position(|p| p.trim_end_matches(';') == "JSONB")
                            .and_then(|i| i.checked_sub(1)),
                    ) && let Some(col) = parts.get(col_idx)
                    {
                        pg_jsonb.insert(((*table).to_owned(), (*col).to_owned()));
                    }
                } else if line == ");" {
                    current_table = None;
                } else if let Some(table) = &current_table
                    && line.contains(" JSONB")
                    && let Some(col) = line.split_whitespace().next()
                {
                    pg_jsonb.insert((table.clone(), col.to_owned()));
                }
            }
        }
        let listed: BTreeSet<(String, String)> = JSON_COLUMNS
            .iter()
            .map(|(t, c)| ((*t).to_owned(), (*c).to_owned()))
            .collect();
        assert_eq!(pg_jsonb, listed);
    }
}
