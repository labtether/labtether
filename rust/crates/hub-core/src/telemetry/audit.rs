//! Append-only SHA-256 hash-chained audit log and integrity verification.

use data_encoding::HEXLOWER;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::TelemetryError;

/// Previous hash recorded on sequence number 1 of an [`AuditChain`].
pub const GENESIS_PREV_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

const HASH_DOMAIN: &[u8] = b"labtether-audit-v1\0";

/// Immutable audit record linked to its predecessor by SHA-256 hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub seq: u64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub outcome: String,
    pub detail: String,
    pub created_unix: i64,
    pub prev_hash: String,
    pub entry_hash: String,
}

/// Input payload for appending a new entry to [`AuditChain`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAuditEntry {
    pub actor: String,
    pub action: String,
    pub target: String,
    pub outcome: String,
    pub detail: String,
    pub created_unix: i64,
}

/// Filter criteria for [`AuditChain::query`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditFilter {
    pub actor: Option<String>,
    pub action: Option<String>,
    pub target: Option<String>,
    pub outcome: Option<String>,
    pub since_unix: Option<i64>,
    pub until_unix: Option<i64>,
    pub limit: Option<usize>,
}

/// Computes the deterministic lowercase-hex SHA-256 hash for an audit entry using length-prefixed fields.
#[allow(clippy::too_many_arguments)]
pub fn compute_audit_entry_hash(
    seq: u64,
    actor: &str,
    action: &str,
    target: &str,
    outcome: &str,
    detail: &str,
    created_unix: i64,
    prev_hash: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(HASH_DOMAIN);
    hasher.update(seq.to_be_bytes());
    hasher.update(created_unix.to_be_bytes());
    for field in [prev_hash, actor, action, target, outcome, detail] {
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field.as_bytes());
    }
    HEXLOWER.encode(&hasher.finalize())
}

/// Append-only hash-chained audit log that detects edits, deletions, and reordering.
#[derive(Debug, Clone, Default)]
pub struct AuditChain {
    entries: Vec<AuditEntry>,
}

impl AuditChain {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reconstructs an [`AuditChain`] from persisted rows after verifying chain integrity.
    pub fn from_entries(entries: Vec<AuditEntry>) -> Result<Self, TelemetryError> {
        Self::verify_entries(&entries)?;
        Ok(Self { entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }

    /// Validates input fields, links the new entry to the previous hash, and appends it.
    pub fn append(&mut self, input: NewAuditEntry) -> Result<AuditEntry, TelemetryError> {
        let actor = input.actor.trim().to_owned();
        let action = input.action.trim().to_owned();
        let target = input.target.trim().to_owned();
        let outcome = input.outcome.trim().to_owned();
        let detail = input.detail;

        validate_required_field("actor", &actor)?;
        validate_required_field("action", &action)?;
        validate_required_field("outcome", &outcome)?;
        if target.as_bytes().contains(&0) {
            return Err(TelemetryError::InvalidAudit("target contains NUL"));
        }
        if detail.as_bytes().contains(&0) {
            return Err(TelemetryError::InvalidAudit("detail contains NUL"));
        }

        let (seq, prev_hash) = match self.entries.last() {
            Some(last) => {
                let next_seq = last
                    .seq
                    .checked_add(1)
                    .ok_or(TelemetryError::InvalidAudit("sequence exhausted"))?;
                (next_seq, last.entry_hash.clone())
            }
            None => (1_u64, GENESIS_PREV_HASH.to_owned()),
        };

        let entry_hash = compute_audit_entry_hash(
            seq,
            &actor,
            &action,
            &target,
            &outcome,
            &detail,
            input.created_unix,
            &prev_hash,
        );
        let entry = AuditEntry {
            seq,
            actor,
            action,
            target,
            outcome,
            detail,
            created_unix: input.created_unix,
            prev_hash,
            entry_hash,
        };
        self.entries.push(entry.clone());
        Ok(entry)
    }

    /// Queries audit entries newest first.
    pub fn query(&self, filter: &AuditFilter) -> Vec<AuditEntry> {
        if filter.limit == Some(0) {
            return Vec::new();
        }
        let actor = filter.actor.as_deref().map(str::trim);
        let action = filter.action.as_deref().map(str::trim);
        let target = filter.target.as_deref().map(str::trim);
        let outcome = filter.outcome.as_deref().map(str::trim);
        let limit = filter.limit.unwrap_or(usize::MAX);

        let mut out = Vec::new();
        for entry in self.entries.iter().rev() {
            if let Some(expected) = actor
                && entry.actor != expected
            {
                continue;
            }
            if let Some(expected) = action
                && entry.action != expected
            {
                continue;
            }
            if let Some(expected) = target
                && entry.target != expected
            {
                continue;
            }
            if let Some(expected) = outcome
                && entry.outcome != expected
            {
                continue;
            }
            if let Some(since_unix) = filter.since_unix
                && entry.created_unix < since_unix
            {
                continue;
            }
            if let Some(until_unix) = filter.until_unix
                && entry.created_unix > until_unix
            {
                continue;
            }
            out.push(entry.clone());
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    /// Verifies sequence continuity, hash linkage, and recomputed SHA-256 digests across this chain.
    pub fn verify_chain(&self) -> Result<(), TelemetryError> {
        Self::verify_entries(&self.entries)
    }

    /// Verifies sequence continuity, hash linkage, and recomputed SHA-256 digests for `entries`.
    pub fn verify_entries(entries: &[AuditEntry]) -> Result<(), TelemetryError> {
        let mut expected_seq = 1_u64;
        let mut expected_prev = GENESIS_PREV_HASH;
        for entry in entries {
            if entry.seq != expected_seq {
                return Err(TelemetryError::AuditIntegrity {
                    seq: entry.seq,
                    reason: format!("expected seq {expected_seq}"),
                });
            }
            if entry.prev_hash != expected_prev {
                return Err(TelemetryError::AuditIntegrity {
                    seq: entry.seq,
                    reason: "prev_hash mismatch".to_owned(),
                });
            }
            let computed = compute_audit_entry_hash(
                entry.seq,
                &entry.actor,
                &entry.action,
                &entry.target,
                &entry.outcome,
                &entry.detail,
                entry.created_unix,
                &entry.prev_hash,
            );
            if entry.entry_hash != computed {
                return Err(TelemetryError::AuditIntegrity {
                    seq: entry.seq,
                    reason: "entry_hash mismatch".to_owned(),
                });
            }
            expected_seq = entry.seq.saturating_add(1);
            expected_prev = &entry.entry_hash;
        }
        Ok(())
    }
}

fn validate_required_field(field: &'static str, value: &str) -> Result<(), TelemetryError> {
    if value.is_empty() || value.as_bytes().contains(&0) {
        return Err(TelemetryError::InvalidAudit(field));
    }
    Ok(())
}
