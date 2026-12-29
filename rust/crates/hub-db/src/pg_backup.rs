//! PostgreSQL JSON snapshot export and transactional restore.

use std::collections::BTreeMap;

use serde_json::Value;
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgPool, Postgres};

use crate::backup::{HubSnapshot, SNAPSHOT_FORMAT_VERSION};
use crate::store::{StoreError, StoredAlert, StoredAsset};

pub(crate) struct BackupTableSpec {
    pub(crate) name: &'static str,
    pub(crate) order_by: &'static str,
}

/// The tables of a backup in FK dependency order (parents first).
pub(crate) const BACKUP_TABLES: &[BackupTableSpec] = &[
    BackupTableSpec {
        name: "assets",
        order_by: "asset_id ASC",
    },
    BackupTableSpec {
        name: "alert_incidents",
        order_by: "asset_id ASC",
    },
    BackupTableSpec {
        name: "audit_events",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "users",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "sessions",
        order_by: "token_hash ASC",
    },
    BackupTableSpec {
        name: "api_keys",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "encrypted_secrets",
        order_by: "scope ASC, name ASC",
    },
    BackupTableSpec {
        name: "enrollment_tokens",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "agent_certificates",
        order_by: "asset_id ASC",
    },
    BackupTableSpec {
        name: "agent_credentials",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "docker_hosts",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "docker_registries",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "pending_container_swaps",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "connections",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "consoles",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "user_two_factor",
        order_by: "user_id ASC",
    },
    BackupTableSpec {
        name: "sso_identities",
        order_by: "issuer ASC, subject ASC",
    },
    BackupTableSpec {
        name: "sso_settings",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "asset_groups",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "asset_group_members",
        order_by: "group_id ASC, asset_id ASC",
    },
    BackupTableSpec {
        name: "maintenance_windows",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "failover_policies",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "topology_edges",
        order_by: "source_asset_id ASC, target_asset_id ASC, relation ASC",
    },
    BackupTableSpec {
        name: "alert_rules",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "alert_silences",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "incidents",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "incident_notes",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "device_incidents",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "saved_actions",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "schedules",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "webhooks",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "webhook_deliveries",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "job_queue",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "metric_points",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "log_entries",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "synthetic_checks",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "synthetic_results",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "audit_chain",
        order_by: "seq ASC",
    },
    BackupTableSpec {
        name: "service_catalog",
        order_by: "service_id ASC",
    },
    BackupTableSpec {
        name: "update_plans",
        order_by: "plan_id ASC",
    },
    BackupTableSpec {
        name: "update_targets",
        order_by: "plan_id ASC, asset_id ASC",
    },
    BackupTableSpec {
        name: "power_requests",
        order_by: "request_id ASC",
    },
    BackupTableSpec {
        name: "runtime_settings",
        order_by: "setting_key ASC",
    },
    BackupTableSpec {
        name: "notification_channels",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "notification_deliveries",
        order_by: "id ASC",
    },
    BackupTableSpec {
        name: "push_phones",
        order_by: "device_id ASC",
    },
    BackupTableSpec {
        name: "live_activity_registrations",
        order_by: "incident_id ASC, activity_id ASC",
    },
];

/// Tables with `BIGSERIAL` / `AUTOINCREMENT` primary keys whose sequences must be realigned.
pub(crate) const SERIAL_SEQUENCES: &[(&str, &str)] = &[
    ("audit_events", "id"),
    ("incident_notes", "id"),
    ("metric_points", "id"),
    ("log_entries", "id"),
    ("synthetic_results", "id"),
    ("audit_chain", "seq"),
];

pub(crate) async fn export_all_tables(
    pool: &PgPool,
    assets: Vec<StoredAsset>,
    alerts: Vec<StoredAlert>,
) -> Result<HubSnapshot, StoreError> {
    let mut tx = pool.begin().await?;
    sqlx::query::<Postgres>("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;

    let mut tables = BTreeMap::new();
    for spec in BACKUP_TABLES {
        let query = format!(
            "SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY {}), '[]'::jsonb) FROM {} t",
            spec.order_by, spec.name
        );
        let rows: Json<Vec<Value>> = sqlx::query_scalar(AssertSqlSafe(query))
            .fetch_one(&mut *tx)
            .await?;
        tables.insert(spec.name.to_owned(), rows.0);
    }

    tx.commit().await?;
    Ok(HubSnapshot::with_tables(assets, alerts, tables))
}

pub(crate) async fn restore_snapshot_tx(
    pool: &PgPool,
    snapshot: HubSnapshot,
) -> Result<(), StoreError> {
    snapshot.validate()?;
    let mut tx = pool.begin().await?;

    if snapshot.format_version == SNAPSHOT_FORMAT_VERSION && !snapshot.tables.is_empty() {
        for spec in BACKUP_TABLES.iter().rev() {
            let delete_sql = format!("DELETE FROM {}", spec.name);
            sqlx::query::<Postgres>(AssertSqlSafe(delete_sql))
                .execute(&mut *tx)
                .await?;
        }

        for spec in BACKUP_TABLES {
            let Some(rows) = snapshot.tables.get(spec.name) else {
                continue;
            };
            if rows.is_empty() {
                continue;
            }
            let insert_sql = format!(
                "INSERT INTO {} SELECT * FROM jsonb_populate_recordset(NULL::{}, $1::jsonb)",
                spec.name, spec.name
            );
            sqlx::query::<Postgres>(AssertSqlSafe(insert_sql))
                .bind(Json(rows))
                .execute(&mut *tx)
                .await?;
        }

        for &(table, col) in SERIAL_SEQUENCES {
            let seq_sql = format!(
                "SELECT setval(\
                     pg_get_serial_sequence('{table}', '{col}'), \
                     COALESCE((SELECT MAX({col}) FROM {table}), 1), \
                     (SELECT MAX({col}) IS NOT NULL FROM {table})\
                 )"
            );
            sqlx::query::<Postgres>(AssertSqlSafe(seq_sql))
                .execute(&mut *tx)
                .await?;
        }
    } else {
        sqlx::query::<Postgres>("DELETE FROM alert_incidents")
            .execute(&mut *tx)
            .await?;
        sqlx::query::<Postgres>("DELETE FROM assets")
            .execute(&mut *tx)
            .await?;

        if !snapshot.assets.is_empty() {
            let ids: Vec<String> = snapshot.assets.iter().map(|a| a.asset_id.clone()).collect();
            let names: Vec<String> = snapshot.assets.iter().map(|a| a.name.clone()).collect();
            let statuses: Vec<String> = snapshot.assets.iter().map(|a| a.status.clone()).collect();
            let platforms: Vec<String> =
                snapshot.assets.iter().map(|a| a.platform.clone()).collect();
            let caps: Vec<Value> = snapshot
                .assets
                .iter()
                .map(|a| {
                    serde_json::to_value(&a.capabilities).unwrap_or_else(|_| Value::Array(vec![]))
                })
                .collect();
            let seen: Vec<i64> = snapshot.assets.iter().map(|a| a.last_seen_unix).collect();
            let types: Vec<_> = snapshot
                .assets
                .iter()
                .map(|a| a.device_type.clone())
                .collect();
            let sources: Vec<_> = snapshot.assets.iter().map(|a| a.source.clone()).collect();

            sqlx::query::<Postgres>(
                "INSERT INTO assets (asset_id, name, status, platform, capabilities, last_seen_unix, device_type, source) \
                 SELECT * FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::jsonb[], $6::bigint[], $7::text[], $8::text[])",
            )
            .bind(&ids)
            .bind(&names)
            .bind(&statuses)
            .bind(&platforms)
            .bind(&caps)
            .bind(&seen)
            .bind(&types)
            .bind(&sources)
            .execute(&mut *tx)
            .await?;
        }

        if !snapshot.alerts.is_empty() {
            let ids: Vec<String> = snapshot.alerts.iter().map(|a| a.asset_id.clone()).collect();
            let summaries: Vec<String> =
                snapshot.alerts.iter().map(|a| a.summary.clone()).collect();
            let actives: Vec<bool> = snapshot.alerts.iter().map(|a| a.active).collect();
            let acked: Vec<bool> = snapshot.alerts.iter().map(|a| a.acknowledged).collect();
            let updated: Vec<i64> = snapshot.alerts.iter().map(|a| a.updated_unix).collect();

            sqlx::query::<Postgres>(
                "INSERT INTO alert_incidents (asset_id, summary, active, acknowledged, updated_unix) \
                 SELECT * FROM UNNEST($1::text[], $2::text[], $3::boolean[], $4::boolean[], $5::bigint[])",
            )
            .bind(&ids)
            .bind(&summaries)
            .bind(&actives)
            .bind(&acked)
            .bind(&updated)
            .execute(&mut *tx)
            .await?;
        }
    }

    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::BACKUP_TABLES;
    use crate::backup::ALL_BACKUP_TABLES;

    /// Risk: drift between `ALL_BACKUP_TABLES` and `BACKUP_TABLES` would silently skip tables
    /// during export or restore.
    #[test]
    fn backup_table_specs_match_all_registry_tables_in_order() {
        let names: Vec<&str> = BACKUP_TABLES.iter().map(|spec| spec.name).collect();
        assert_eq!(names, ALL_BACKUP_TABLES);
    }
}
