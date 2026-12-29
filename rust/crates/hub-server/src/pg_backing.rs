//! Unified PostgreSQL repository bundle, domain hydration summary, and hash-chained audit helpers.

use labtether_hub_core::telemetry::{GENESIS_PREV_HASH, compute_audit_entry_hash};
use labtether_hub_db::pg_alerting::PgAlertingRepo;
use labtether_hub_db::pg_auth::PgAuthRepo;
use labtether_hub_db::pg_automation::PgAutomationRepo;
use labtether_hub_db::pg_groups::PgGroupsRepo;
use labtether_hub_db::pg_live_activities::PgLiveActivitiesRepo;
use labtether_hub_db::pg_notifications::PgNotificationsRepo;
use labtether_hub_db::pg_secrets::PgSecretsRepo;
use labtether_hub_db::pg_telemetry_ops::{PgAuditChainRow, PgTelemetryOpsRepo};
use labtether_hub_db::{DbPool, PersistentStore, PostgresStore, SqliteStore};
use serde::{Deserialize, Serialize};

/// Live row counts collected across the PostgreSQL domain repositories on Hub startup or refresh.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgDomainSummary {
    pub users: usize,
    pub groups: usize,
    pub topology_edges: usize,
    pub alert_rules: usize,
    pub open_incidents: usize,
    pub saved_actions: usize,
    pub webhooks: usize,
    pub services: usize,
    pub runtime_settings: usize,
}

/// Bundle of the persistent domain repositories sharing a single [`DbPool`].
#[derive(Debug, Clone)]
pub struct PgHubRepos {
    pub auth: PgAuthRepo,
    pub secrets: PgSecretsRepo,
    pub groups: PgGroupsRepo,
    pub alerting: PgAlertingRepo,
    pub automation: PgAutomationRepo,
    pub live_activities: PgLiveActivitiesRepo,
    pub notifications: PgNotificationsRepo,
    pub telemetry_ops: PgTelemetryOpsRepo,
}

impl PgHubRepos {
    /// Constructs all domain repositories from a single migrated [`DbPool`] (PostgreSQL or SQLite).
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self {
            auth: PgAuthRepo::new(pool.clone()),
            secrets: PgSecretsRepo::new(pool.clone()),
            groups: PgGroupsRepo::new(pool.clone()),
            alerting: PgAlertingRepo::new(pool.clone()),
            automation: PgAutomationRepo::new(pool.clone()),
            live_activities: PgLiveActivitiesRepo::new(pool.clone()),
            notifications: PgNotificationsRepo::new(pool.clone()),
            telemetry_ops: PgTelemetryOpsRepo::new(pool),
        }
    }

    /// Constructs all domain repositories sharing the pool owned by a [`PostgresStore`].
    pub fn from_store(store: &PostgresStore) -> Self {
        Self::new(store.pool().clone())
    }

    /// Constructs all domain repositories sharing the pool owned by a [`SqliteStore`].
    pub fn from_sqlite(store: &SqliteStore) -> Self {
        Self::new(store.pool().clone())
    }

    /// Constructs all domain repositories sharing the pool owned by a [`PersistentStore`].
    pub fn from_persistent(store: &PersistentStore) -> Self {
        Self::new(store.db_pool())
    }

    /// Returns a reference to the shared database connection pool.
    pub fn pool(&self) -> &DbPool {
        self.auth.pool()
    }

    /// Queries all six repositories and returns live domain counts.
    pub async fn load_domain_summary(&self) -> Result<PgDomainSummary, String> {
        let users = self
            .auth
            .list_users()
            .await
            .map_err(|err| format!("list users: {err}"))?
            .len();

        // Touch the secrets repository metadata view (no ciphertext loaded) so all six
        // repository schemas are checked during hydration without changing PgDomainSummary.
        let _ = self
            .secrets
            .list_secret_metadata()
            .await
            .map_err(|err| format!("list secret metadata: {err}"))?;

        let groups = self
            .groups
            .list_groups()
            .await
            .map_err(|err| format!("list groups: {err}"))?
            .len();
        let topology_edges = self
            .groups
            .list_topology_edges()
            .await
            .map_err(|err| format!("list topology edges: {err}"))?
            .len();

        let alert_rules = self
            .alerting
            .list_rules()
            .await
            .map_err(|err| format!("list alert rules: {err}"))?
            .len();
        let open_incidents = self
            .alerting
            .list_incidents(Some("open"))
            .await
            .map_err(|err| format!("list open incidents: {err}"))?
            .len();

        let saved_actions = self
            .automation
            .list_saved_actions()
            .await
            .map_err(|err| format!("list saved actions: {err}"))?
            .len();
        let webhooks = self
            .automation
            .list_webhooks()
            .await
            .map_err(|err| format!("list webhooks: {err}"))?
            .len();

        let services = self
            .telemetry_ops
            .list_services()
            .await
            .map_err(|err| format!("list services: {err}"))?
            .len();
        let runtime_settings = self
            .telemetry_ops
            .list_runtime_settings()
            .await
            .map_err(|err| format!("list runtime settings: {err}"))?
            .len();

        Ok(PgDomainSummary {
            users,
            groups,
            topology_edges,
            alert_rules,
            open_incidents,
            saved_actions,
            webhooks,
            services,
            runtime_settings,
        })
    }

    /// Computes a SHA-256 hash-chained audit entry linked to the latest persisted row and inserts it.
    pub async fn persist_audit_entry(
        &self,
        actor: &str,
        action: &str,
        target: &str,
        outcome: &str,
        detail: &str,
        now_unix: i64,
    ) -> Result<PgAuditChainRow, String> {
        let actor = actor.trim();
        let action = action.trim();
        let target = target.trim();
        let outcome = outcome.trim();

        validate_audit_text("actor", actor, false)?;
        validate_audit_text("action", action, false)?;
        validate_audit_text("target", target, true)?;
        validate_audit_text("outcome", outcome, false)?;
        validate_audit_text("detail", detail, true)?;

        let latest = self
            .telemetry_ops
            .list_audit_chain(1)
            .await
            .map_err(|err| format!("read latest audit entry: {err}"))?;

        let (next_seq, prev_hash) = match latest.first() {
            Some(previous) => {
                let prev_seq = u64::try_from(previous.seq)
                    .map_err(|_| format!("invalid persisted audit seq: {}", previous.seq))?;
                let next_seq = prev_seq
                    .checked_add(1)
                    .ok_or_else(|| "audit sequence exhausted".to_owned())?;
                (next_seq, previous.entry_hash.as_str())
            }
            None => (1_u64, GENESIS_PREV_HASH),
        };

        let entry_hash = compute_audit_entry_hash(
            next_seq, actor, action, target, outcome, detail, now_unix, prev_hash,
        );
        let inserted = self
            .telemetry_ops
            .append_audit_chain(
                actor,
                action,
                target,
                outcome,
                detail,
                now_unix,
                prev_hash,
                &entry_hash,
            )
            .await
            .map_err(|err| format!("append audit chain entry: {err}"))?;

        let actual_seq = u64::try_from(inserted.seq)
            .map_err(|_| format!("invalid inserted audit seq: {}", inserted.seq))?;
        if actual_seq != next_seq {
            return Err(format!(
                "audit sequence drift: expected seq {next_seq}, database assigned seq {actual_seq}"
            ));
        }

        Ok(inserted)
    }

    /// Reads up to `limit` latest persisted audit entries and verifies unbroken SHA-256 linkage.
    pub async fn verify_persisted_audit_chain(&self, limit: i64) -> Result<bool, String> {
        let rows_desc = self
            .telemetry_ops
            .list_audit_chain(limit)
            .await
            .map_err(|err| format!("list audit chain: {err}"))?;
        Ok(verify_audit_rows(&rows_desc, limit))
    }
}

fn validate_audit_text(field: &str, value: &str, allow_empty: bool) -> Result<(), String> {
    if !allow_empty && value.is_empty() {
        return Err(format!("audit {field} must not be empty"));
    }
    if value.as_bytes().contains(&0) {
        return Err(format!("audit {field} must not contain NUL bytes"));
    }
    Ok(())
}

fn verify_audit_rows(rows_desc: &[PgAuditChainRow], limit: i64) -> bool {
    if rows_desc.is_empty() {
        return true;
    }

    let full_chain_loaded = (rows_desc.len() as i64) < limit;
    let mut prev: Option<(u64, &str)> = None;

    for row in rows_desc.iter().rev() {
        let Ok(seq) = u64::try_from(row.seq) else {
            return false;
        };

        match prev {
            None => {
                if seq == 1 {
                    if row.prev_hash != GENESIS_PREV_HASH {
                        return false;
                    }
                } else if full_chain_loaded {
                    return false;
                }
            }
            Some((prev_seq, prev_hash)) => {
                let Some(expected_seq) = prev_seq.checked_add(1) else {
                    return false;
                };
                if seq != expected_seq || row.prev_hash != prev_hash {
                    return false;
                }
            }
        }

        let computed = compute_audit_entry_hash(
            seq,
            &row.actor,
            &row.action,
            &row.target,
            &row.outcome,
            &row.detail,
            row.created_unix,
            &row.prev_hash,
        );
        if row.entry_hash != computed {
            return false;
        }

        prev = Some((seq, row.entry_hash.as_str()));
    }

    true
}

#[cfg(test)]
mod tests {
    use labtether_hub_core::telemetry::{GENESIS_PREV_HASH, compute_audit_entry_hash};
    use labtether_hub_db::pg_telemetry_ops::PgAuditChainRow;

    use super::verify_audit_rows;

    fn make_row(seq: i64, prev_hash: &str, detail: &str) -> PgAuditChainRow {
        let created_unix = 1_700_000_000 + seq;
        let entry_hash = compute_audit_entry_hash(
            seq as u64,
            "ops01",
            "service.create",
            "svc-metrics",
            "allowed",
            detail,
            created_unix,
            prev_hash,
        );
        PgAuditChainRow {
            seq,
            actor: "ops01".to_owned(),
            action: "service.create".to_owned(),
            target: "svc-metrics".to_owned(),
            outcome: "allowed".to_owned(),
            detail: detail.to_owned(),
            created_unix,
            prev_hash: prev_hash.to_owned(),
            entry_hash,
        }
    }

    /// Risk: silent audit-chain tampering, deleted genesis rows, or sequence gaps could pass
    /// integrity verification if hash linkage or window boundaries are checked incorrectly.
    #[test]
    fn verify_audit_rows_accepts_valid_chains_and_rejects_tampering() {
        let r1 = make_row(1, GENESIS_PREV_HASH, "first");
        let r2 = make_row(2, &r1.entry_hash, "second");
        let r3 = make_row(3, &r2.entry_hash, "third");

        assert!(verify_audit_rows(&[], 50));
        assert!(verify_audit_rows(&[r3.clone(), r2.clone(), r1.clone()], 50));
        assert!(verify_audit_rows(&[r3.clone(), r2.clone()], 2));

        let mut tampered_detail = r2.clone();
        tampered_detail.detail = "modified".to_owned();
        assert!(!verify_audit_rows(
            &[r3.clone(), tampered_detail, r1.clone()],
            50
        ));

        assert!(!verify_audit_rows(&[r3.clone(), r1.clone()], 50));
        assert!(!verify_audit_rows(&[r3, r2], 50));

        let bad_genesis = make_row(1, &"f".repeat(64), "bad-genesis");
        assert!(!verify_audit_rows(&[bad_genesis], 50));
    }
}
