//! The Hub's one audit log: kept in memory for reading, hash-chained in PostgreSQL.

use std::collections::VecDeque;
use std::sync::{Arc, PoisonError, RwLock};

use labtether_hub_db::unix_now;
use tokio::sync::Mutex as AsyncMutex;

use crate::access;
use crate::pg_backing::PgHubRepos;

/// The actor of what the Hub does by itself. The database refuses an entry without one.
pub(crate) const HUB_ITSELF: &str = "system";

const MAX_ENTRIES: usize = 10_000;
const LOADED_ENTRIES: i64 = 1_000;

/// One recorded change or sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub id: String,
    pub action: String,
    pub actor: String,
    pub target: String,
    pub outcome: String,
    pub detail: String,
    pub created_unix: i64,
}

#[derive(Debug, Default)]
struct Entries {
    next_id: u64,
    items: VecDeque<AuditEntry>,
}

/// Shared handle that every router writes its audit entries to.
#[derive(Debug, Clone, Default)]
pub struct AuditLog {
    entries: Arc<RwLock<Entries>>,
    pg: Option<Arc<PgHubRepos>>,
    /// Each saved entry links to the one before it, so entries are saved one at a time.
    saving: Arc<AsyncMutex<()>>,
}

impl AuditLog {
    pub fn new(pg: Option<Arc<PgHubRepos>>) -> Self {
        Self {
            pg,
            ..Self::default()
        }
    }

    /// Records something the current caller did.
    pub async fn record(&self, action: &str, target: &str, outcome: &str, detail: &str) {
        self.record_for(&access::actor(), action, target, outcome, detail)
            .await;
    }

    /// Records something `actor` did.
    pub async fn record_for(
        &self,
        actor: &str,
        action: &str,
        target: &str,
        outcome: &str,
        detail: &str,
    ) {
        let entry = AuditEntry {
            id: String::new(),
            action: action.to_owned(),
            actor: actor.to_owned(),
            target: target.to_owned(),
            outcome: outcome.to_owned(),
            // Device output can hold NUL bytes, which PostgreSQL refuses.
            detail: detail.replace('\0', " "),
            created_unix: unix_now(),
        };
        if let Err(err) = self.append(entry).await {
            eprintln!("labtether-hub: audit entry not saved: {err}");
        }
    }

    /// Adds an entry, giving it an id when it has none, and saves it.
    pub async fn append(&self, mut entry: AuditEntry) -> Result<AuditEntry, String> {
        {
            let mut entries = self.write();
            entries.next_id = entries.next_id.saturating_add(1);
            if entry.id.is_empty() {
                entry.id = format!("audit-{}", entries.next_id);
            }
            if entries.items.len() >= MAX_ENTRIES {
                entries.items.pop_front();
            }
            entries.items.push_back(entry.clone());
        }
        if let Some(pg) = &self.pg {
            let _one_at_a_time = self.saving.lock().await;
            pg.persist_audit_entry(
                &entry.actor,
                &entry.action,
                &entry.target,
                &entry.outcome,
                &entry.detail,
                entry.created_unix,
            )
            .await?;
        }
        Ok(entry)
    }

    /// Returns the newest entries first.
    pub fn latest(&self, limit: usize) -> Vec<AuditEntry> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        entries.items.iter().rev().take(limit).cloned().collect()
    }

    /// Replaces the entries in memory, oldest first.
    pub fn replace(&self, items: Vec<AuditEntry>) {
        let mut entries = self.write();
        entries.next_id = entries.next_id.max(items.len() as u64);
        entries.items = items.into();
        while entries.items.len() > MAX_ENTRIES {
            entries.items.pop_front();
        }
    }

    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let rows = pg
            .telemetry_ops
            .list_audit_chain(LOADED_ENTRIES)
            .await
            .map_err(|err| format!("hydrate audit log: {err}"))?;
        let newest = rows.first().map_or(0, |row| row.seq);
        self.replace(
            rows.into_iter()
                .rev()
                .map(|row| AuditEntry {
                    id: format!("audit-{}", row.seq),
                    action: row.action,
                    actor: row.actor,
                    target: row.target,
                    outcome: row.outcome,
                    detail: row.detail,
                    created_unix: row.created_unix,
                })
                .collect(),
        );
        self.write().next_id = u64::try_from(newest).unwrap_or(0);
        Ok(())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Entries> {
        self.entries.write().unwrap_or_else(PoisonError::into_inner)
    }
}
