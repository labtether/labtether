//! Forward-only schema migration registry and persistence traits for the Rust hub.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

impl Migration {
    pub fn checksum_hex(&self) -> String {
        let digest = Sha256::digest(self.sql.as_bytes());
        let mut out = String::with_capacity(digest.len() * 2);
        for byte in digest {
            use std::fmt::Write;
            let _ = write!(&mut out, "{byte:02x}");
        }
        out
    }
}

/// Baseline schema migrations for the Rust hub. Append new versions; never mutate shipped SQL.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "create_assets_and_enrollments",
        sql: "CREATE TABLE IF NOT EXISTS assets (\
              asset_id TEXT PRIMARY KEY, \
              name TEXT NOT NULL, \
              status TEXT NOT NULL, \
              platform TEXT NOT NULL DEFAULT '', \
              capabilities TEXT NOT NULL DEFAULT '[]', \
              last_seen_unix BIGINT NOT NULL\
              );",
    },
    Migration {
        version: 2,
        name: "create_alert_incidents",
        sql: "CREATE TABLE IF NOT EXISTS alert_incidents (\
              asset_id TEXT PRIMARY KEY REFERENCES assets(asset_id) ON DELETE CASCADE, \
              active BOOLEAN NOT NULL DEFAULT FALSE, \
              updated_unix BIGINT NOT NULL\
              );",
    },
];

#[derive(Debug, Error, PartialEq, Eq)]
pub enum MigrationError {
    #[error("migration versions must be strictly ascending: {prev} followed by {next}")]
    NonMonotonicVersion { prev: u32, next: u32 },
    #[error("migration {version} has empty sql")]
    EmptySql { version: u32 },
    #[error("applied migration {version} checksum mismatch: expected {expected}, found {actual}")]
    ChecksumDrift {
        version: u32,
        expected: String,
        actual: String,
    },
}

/// Validates migration ordering and detects tampering with already-applied migrations.
pub fn plan_migrations<'a>(
    migrations: &'a [Migration],
    applied: &BTreeMap<u32, String>,
) -> Result<Vec<&'a Migration>, MigrationError> {
    let mut prev = 0_u32;
    let mut pending = Vec::new();
    for migration in migrations {
        if migration.version <= prev {
            return Err(MigrationError::NonMonotonicVersion {
                prev,
                next: migration.version,
            });
        }
        if migration.sql.trim().is_empty() {
            return Err(MigrationError::EmptySql {
                version: migration.version,
            });
        }
        prev = migration.version;

        let current = migration.checksum_hex();
        if let Some(recorded) = applied.get(&migration.version) {
            if recorded != &current {
                return Err(MigrationError::ChecksumDrift {
                    version: migration.version,
                    expected: recorded.clone(),
                    actual: current,
                });
            }
        } else {
            pending.push(migration);
        }
    }
    Ok(pending)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAsset {
    pub asset_id: String,
    pub name: String,
    pub status: String,
    pub platform: String,
    pub capabilities: Vec<String>,
    pub last_seen_unix: i64,
}

#[derive(Debug, Default)]
pub struct MemoryAssetStore {
    assets: BTreeMap<String, StoredAsset>,
}

impl MemoryAssetStore {
    pub fn upsert(&mut self, asset: StoredAsset) {
        self.assets.insert(asset.asset_id.clone(), asset);
    }

    pub fn get(&self, asset_id: &str) -> Option<&StoredAsset> {
        self.assets.get(asset_id)
    }

    pub fn list(&self) -> Vec<StoredAsset> {
        self.assets.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{MIGRATIONS, Migration, MigrationError, plan_migrations};

    /// Risk: mutating an already-shipped migration or repeating a version number corrupts
    /// production databases during upgrades.
    #[test]
    fn built_in_migrations_plan_cleanly_and_detect_checksum_drift() {
        let mut applied = BTreeMap::new();
        let initial = plan_migrations(MIGRATIONS, &applied).expect("initial plan");
        assert_eq!(initial.len(), MIGRATIONS.len());

        for migration in initial {
            applied.insert(migration.version, migration.checksum_hex());
        }
        assert!(plan_migrations(MIGRATIONS, &applied).unwrap().is_empty());

        applied.insert(1, "0000".to_owned());
        assert!(matches!(
            plan_migrations(MIGRATIONS, &applied),
            Err(MigrationError::ChecksumDrift { version: 1, .. })
        ));
    }

    /// Risk: non-monotonic migration numbers silently skip or reorder DDL statements.
    #[test]
    fn rejects_non_monotonic_versions() {
        let bad = [
            Migration {
                version: 2,
                name: "two",
                sql: "SELECT 1;",
            },
            Migration {
                version: 2,
                name: "dup",
                sql: "SELECT 2;",
            },
        ];
        assert!(matches!(
            plan_migrations(&bad, &BTreeMap::new()),
            Err(MigrationError::NonMonotonicVersion { prev: 2, next: 2 })
        ));
    }
}
