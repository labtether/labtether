//! PostgreSQL write-through persistence and startup hydration for `AuthApiState`.

use std::sync::RwLock;

use labtether_hub_core::auth::{AuthService, Role, UserRecord};
use labtether_hub_core::secrets::{
    AgentCertificateRecord, EnrollmentManager, EnrollmentTokenRecord,
};
use labtether_hub_db::pg_auth::PgSessionRow;
use labtether_hub_db::pg_secrets::PgEnrollmentTokenRow;

use crate::pg_backing::PgHubRepos;

pub(super) async fn hydrate_auth(
    pg: &PgHubRepos,
    auth: &RwLock<AuthService>,
    enrollment: &RwLock<EnrollmentManager>,
) -> Result<(), String> {
    let users = pg
        .auth
        .list_users()
        .await
        .map_err(|e| format!("hydrate auth users: {e}"))?;
    {
        let guard = auth.write().map_err(|_| "auth lock poisoned".to_owned())?;
        for u in users {
            let role = match u.role.as_str() {
                "admin" => Role::Admin,
                "operator" => Role::Operator,
                _ => Role::Viewer,
            };
            let record = UserRecord {
                id: u.id,
                username: u.username,
                display_name: u.display_name,
                role,
                disabled: u.disabled,
                created_unix: u.created_unix,
                updated_unix: u.updated_unix,
            };
            let _ = guard.import_user_with_hash(record, &u.password_hash);
        }
    }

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

pub(super) async fn persist_enrollment_token(pg: &PgHubRepos, record: &EnrollmentTokenRecord) {
    let _ = pg
        .secrets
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
        })
        .await;
}
