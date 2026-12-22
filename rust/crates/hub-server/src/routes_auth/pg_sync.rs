//! PostgreSQL write-through persistence and startup hydration for `AuthApiState`.

use std::sync::RwLock;

use labtether_hub_core::secrets::{
    AgentCertificateRecord, DeviceCredentialRecord, EnrollmentManager, EnrollmentTokenRecord,
};
use labtether_hub_db::pg_auth::PgSessionRow;
use labtether_hub_db::pg_secrets::PgEnrollmentTokenRow;

use crate::pg_backing::PgHubRepos;

pub(super) async fn hydrate_enrollment(
    pg: &PgHubRepos,
    enrollment: &RwLock<EnrollmentManager>,
) -> Result<(), String> {
    let tokens = pg
        .secrets
        .list_enrollment_tokens()
        .await
        .map_err(|e| format!("hydrate enrollment tokens: {e}"))?;
    let certs = pg
        .secrets
        .list_agent_certs()
        .await
        .map_err(|e| format!("hydrate agent certs: {e}"))?;
    let credentials = pg
        .secrets
        .list_device_credentials()
        .await
        .map_err(|e| format!("hydrate device credentials: {e}"))?;
    {
        let guard = enrollment
            .write()
            .map_err(|_| "enrollment lock poisoned".to_owned())?;
        for t in tokens {
            let _ = guard.import_token(EnrollmentTokenRecord {
                id: t.id,
                token_hash: t.token_hash,
                label: t.label,
                created_by: t.created_by,
                created_unix: t.created_unix,
                expires_unix: t.expires_unix,
                used_unix: t.used_unix,
                used_by_asset_id: t.used_by_asset_id,
                revoked: t.revoked,
                asset_id: t.asset_id,
            });
        }
        for c in certs {
            let _ = guard.import_certificate(AgentCertificateRecord {
                asset_id: c.asset_id,
                fingerprint_sha256: c.fingerprint_sha256,
                subject: c.subject,
                not_before_unix: c.not_before_unix,
                not_after_unix: c.not_after_unix,
                revoked: c.revoked,
                revoked_unix: c.revoked_unix,
            });
        }
        for row in credentials {
            let _ = guard.import_credential(DeviceCredentialRecord {
                id: row.id,
                credential_hash: row.credential_hash,
                asset_id: row.asset_id,
                token_id: row.token_id,
                created_unix: row.created_unix,
                first_used_unix: row.first_used_unix,
                revoked: row.revoked,
                revoked_unix: row.revoked_unix,
            });
        }
    }
    Ok(())
}

pub(super) async fn persist_session(
    pg: &PgHubRepos,
    token_hash: &str,
    user_id: &str,
    created_unix: i64,
    expires_unix: i64,
) {
    let _ = pg
        .auth
        .insert_session(&PgSessionRow {
            token_hash: token_hash.to_owned(),
            user_id: user_id.to_owned(),
            created_unix,
            expires_unix,
            revoked: false,
        })
        .await;
}

pub(super) async fn persist_enrollment_token(
    pg: &PgHubRepos,
    record: &EnrollmentTokenRecord,
) -> Result<(), String> {
    pg.secrets
        .insert_enrollment_token(&PgEnrollmentTokenRow {
            id: record.id.clone(),
            token_hash: record.token_hash.clone(),
            label: record.label.clone(),
            created_by: record.created_by.clone(),
            created_unix: record.created_unix,
            expires_unix: record.expires_unix,
            used_unix: record.used_unix,
            used_by_asset_id: record.used_by_asset_id.clone(),
            revoked: record.revoked,
            asset_id: record.asset_id.clone(),
        })
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}
