//! Removes a device and everything that means it, in one transaction.

use serde_json::Value;
use sqlx::types::Json;

use crate::db_pool::DbPool;
use crate::pg_device_credentials::PgDeviceCredentialRow;
use crate::pg_groups::{PgSavedTargets, write_targets_tx};
use crate::store::StoreError;

/// What goes with the rows of the device itself. `$1` is its id.
///
/// Its alert, its group memberships and its place in rollouts go by themselves with its row in
/// `assets`. The audit log, incidents, recordings and power requests stay.
const DELETE_SQL: [&str; 9] = [
    "DELETE FROM service_catalog WHERE COALESCE(asset_id, group_name) = $1",
    "DELETE FROM topology_edges WHERE source_asset_id = $1 OR target_asset_id = $1",
    "DELETE FROM alert_silences WHERE asset_id = $1",
    "DELETE FROM alert_rules WHERE scope_asset_id = $1",
    // A serial port is a part of the device. A BMC has an address of its own.
    "DELETE FROM consoles WHERE asset_id = $1 AND kind = 'serial'",
    "UPDATE consoles SET asset_id = NULL WHERE asset_id = $1",
    "DELETE FROM metric_points WHERE asset_id = $1",
    "DELETE FROM log_entries WHERE asset_id = $1",
    "DELETE FROM assets WHERE asset_id = $1",
];

/// What the Hub worked out before it removes a device.
#[derive(Debug, Default)]
pub struct PgDeviceRemoval {
    pub asset_id: String,
    pub now_unix: i64,
    /// Revoked already. It shuts out a device that never had a credential of its own.
    pub shut_out: Option<PgDeviceCredentialRow>,
    /// Schedules, actions and update plans without the device.
    pub targets: PgSavedTargets,
    /// New `device_ids` by the id of a notification channel.
    pub channel_devices: Vec<(String, Value)>,
    /// Rollouts that were only for this device.
    pub empty_rollouts: Vec<String>,
}

/// Takes the access of a device away and deletes what belongs to it, or changes nothing.
pub async fn remove_device(pool: &DbPool, removal: &PgDeviceRemoval) -> Result<(), StoreError> {
    let id = removal.asset_id.as_str();
    crate::dispatch_tx!(pool, |tx| {
        for revoke in [
            "UPDATE agent_credentials SET revoked = TRUE, revoked_unix = $2 \
             WHERE asset_id = $1 AND NOT revoked",
            "UPDATE agent_certificates SET revoked = TRUE, revoked_unix = $2 \
             WHERE asset_id = $1 AND NOT revoked",
        ] {
            sqlx::query(revoke)
                .bind(id)
                .bind(removal.now_unix)
                .execute(&mut *tx)
                .await?;
        }
        if let Some(row) = &removal.shut_out {
            sqlx::query(
                "INSERT INTO agent_credentials \
                 (id, credential_hash, asset_id, token_id, created_unix, revoked, revoked_unix) \
                 VALUES ($1, $2, $3, $4, $5, TRUE, $6)",
            )
            .bind(row.id.as_str())
            .bind(row.credential_hash.as_str())
            .bind(row.asset_id.as_str())
            .bind(row.token_id.as_str())
            .bind(row.created_unix)
            .bind(row.revoked_unix)
            .execute(&mut *tx)
            .await?;
        }
        write_targets_tx!(tx, removal.targets);
        for (channel, devices) in &removal.channel_devices {
            sqlx::query("UPDATE notification_channels SET device_ids = $2 WHERE id = $1")
                .bind(channel.as_str())
                .bind(Json(devices))
                .execute(&mut *tx)
                .await?;
        }
        for plan in &removal.empty_rollouts {
            sqlx::query("DELETE FROM update_plans WHERE plan_id = $1")
                .bind(plan.as_str())
                .execute(&mut *tx)
                .await?;
        }
        for delete in DELETE_SQL {
            sqlx::query(delete).bind(id).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    })
}
