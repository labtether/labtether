//! Isolated per-test PostgreSQL database cloning via a lazily migrated template DB.
//!
//! Serializes template creation and `CREATE DATABASE ... TEMPLATE ... STRATEGY FILE_COPY`
//! with a session-level PostgreSQL advisory lock so integration tests across `hub-db` and
//! `hub-server` can run safely in parallel in one `cargo nextest` invocation.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sqlx::{AssertSqlSafe, Connection, PgConnection, PgPool};

use crate::{PostgresStore, StoreError};

const TEMPLATE_DB_NAME: &str = "labtether_test_tpl_v1";
const TEMPLATE_ADVISORY_LOCK_KEY: i64 = 8_842_100_123;
static DB_SEQ: AtomicU64 = AtomicU64::new(0);

/// Isolated temporary PostgreSQL database cloned from the migrated template database.
pub struct TestPgDb {
    admin_url: String,
    db_name: String,
    database_url: String,
    store: PostgresStore,
}

impl TestPgDb {
    /// Creates an isolated migrated test database when `LABTETHER_TEST_DATABASE_URL` is set.
    /// Returns `Ok(None)` when the environment variable is unset or blank.
    pub async fn from_env(tag: &str) -> Result<Option<Self>, StoreError> {
        let Some(base_url) = std::env::var("LABTETHER_TEST_DATABASE_URL")
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        else {
            return Ok(None);
        };
        Self::create(&base_url, tag).await.map(Some)
    }

    /// Creates a new isolated test database cloned from the shared migrated template database.
    pub async fn create(base_url: &str, tag: &str) -> Result<Self, StoreError> {
        let db_name = make_db_name(tag);
        let template_url = replace_db_name(base_url, TEMPLATE_DB_NAME)?;
        let database_url = replace_db_name(base_url, &db_name)?;

        let mut admin = PgConnection::connect(base_url).await?;
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(TEMPLATE_ADVISORY_LOCK_KEY)
            .execute(&mut admin)
            .await?;

        let clone_result = ensure_template_and_clone(&mut admin, &template_url, &db_name).await;

        let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(TEMPLATE_ADVISORY_LOCK_KEY)
            .execute(&mut admin)
            .await;
        let _ = admin.close().await;
        clone_result?;

        let store = PostgresStore::connect_and_migrate(&database_url).await?;
        Ok(Self {
            admin_url: base_url.to_owned(),
            db_name,
            database_url,
            store,
        })
    }

    pub fn database_url(&self) -> &str {
        &self.database_url
    }

    pub fn store(&self) -> &PostgresStore {
        &self.store
    }

    pub fn pool(&self) -> &PgPool {
        self.store.pool()
    }

    /// Closes the test pool and drops the temporary database cleanly.
    pub async fn cleanup(self) {
        self.store.pool().close().await;
        if let Ok(mut admin) = PgConnection::connect(&self.admin_url).await {
            let drop_sql = format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.db_name);
            let _ = sqlx::query(AssertSqlSafe(drop_sql))
                .execute(&mut admin)
                .await;
            let _ = admin.close().await;
        }
    }
}

async fn ensure_template_and_clone(
    admin: &mut PgConnection,
    template_url: &str,
    db_name: &str,
) -> Result<(), StoreError> {
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname = $1)",
    )
    .bind(TEMPLATE_DB_NAME)
    .fetch_one(&mut *admin)
    .await?;

    if !exists {
        let create_tpl = format!("CREATE DATABASE \"{TEMPLATE_DB_NAME}\"");
        sqlx::query(AssertSqlSafe(create_tpl))
            .execute(&mut *admin)
            .await?;
        let tpl_store = PostgresStore::connect_and_migrate(template_url).await?;
        tpl_store.pool().close().await;
    }

    let create_clone =
        format!("CREATE DATABASE \"{db_name}\" TEMPLATE \"{TEMPLATE_DB_NAME}\" STRATEGY FILE_COPY");
    sqlx::query(AssertSqlSafe(create_clone))
        .execute(&mut *admin)
        .await?;
    Ok(())
}

fn make_db_name(tag: &str) -> String {
    let clean_tag: String = tag
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .take(20)
        .collect();
    let seq = DB_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let raw = format!("lt_t_{clean_tag}_{pid}_{seq}_{nanos:08x}");
    raw.chars().take(63).collect()
}

fn replace_db_name(url: &str, new_db: &str) -> Result<String, StoreError> {
    if new_db.is_empty()
        || new_db.len() > 63
        || !new_db
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(StoreError::Database(sqlx::Error::Protocol(format!(
            "invalid test database identifier: {new_db}"
        ))));
    }
    let Some(scheme_end) = url.find("://") else {
        return Err(StoreError::Database(sqlx::Error::Protocol(
            "invalid postgres url: missing scheme".to_owned(),
        )));
    };
    let after_scheme = scheme_end + 3;
    let rest = &url[after_scheme..];
    let query_start = rest.find('?').unwrap_or(rest.len());
    let before_query = &rest[..query_start];
    let query = &rest[query_start..];
    let prefix = match before_query.find('/') {
        Some(slash) => &url[..after_scheme + slash],
        None => &url[..after_scheme + query_start],
    };
    Ok(format!("{prefix}/{new_db}{query}"))
}

#[cfg(test)]
mod tests {
    use super::{make_db_name, replace_db_name};

    /// Risk: malformed database URL rewriting or overly long identifiers would break
    /// parallel test isolation against PostgreSQL.
    #[test]
    fn rewrites_postgres_database_name_and_bounds_identifiers() {
        let rewritten = replace_db_name(
            "postgres://labtether:pw@127.0.0.1:5432/labtether_test?sslmode=disable",
            "lt_t_core_1",
        )
        .expect("rewrite with query");
        assert_eq!(
            rewritten,
            "postgres://labtether:pw@127.0.0.1:5432/lt_t_core_1?sslmode=disable"
        );

        let no_db = replace_db_name("postgres://labtether:pw@127.0.0.1:5432", "lt_t_core_2")
            .expect("rewrite without path");
        assert_eq!(no_db, "postgres://labtether:pw@127.0.0.1:5432/lt_t_core_2");

        assert!(replace_db_name("postgres://u:p@127.0.0.1/db", "bad;name").is_err());

        let name = make_db_name("Telemetry-Ops-Very-Long-Tag-Name");
        assert!(name.len() <= 63);
        assert!(
            name.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        );
    }
}
