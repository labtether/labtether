//! Which secrets let an agent connect: the Hub's shared agent token, an enrollment
//! token for joining, or the device's own credential.

use std::sync::{Arc, PoisonError, RwLock};

use labtether_hub_core::TokenRegistry;
use labtether_hub_core::groups::{GroupManager, is_group_id};
use labtether_hub_core::secrets::{
    DeviceAdmission, DeviceCredentialRecord, EnrollmentManager, OwnAccess, SecretsError,
};
use labtether_hub_db::pg_device_credentials::PgDeviceCredentialRow;
use labtether_hub_db::{HubStore, unix_now};
use labtether_protocol::canonical_enrollment_asset_id;
use tokio::sync::{Mutex, MutexGuard};

use crate::audit_log::AuditLog;
use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;
use crate::sign_in_limit::{Client, SignInLimit};
use crate::ws_broker::{BrokerFrame, DeviceSecret};

/// Why a device was turned away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub message: String,
}

impl Refusal {
    fn not_saved() -> Self {
        Self {
            code: "not_saved",
            message: "The Hub could not save this device. Try again.".to_owned(),
        }
    }

    fn into_error(self) -> ApiError {
        let error = match self.code {
            "not_saved" => ApiError::unavailable(self.message),
            "name_in_use" => ApiError::conflict(self.message),
            _ => ApiError::unauthorized_msg(self.message),
        };
        error.with_code(self.code)
    }

    pub fn into_frame(self) -> BrokerFrame {
        BrokerFrame::Error {
            message: self.message,
            code: Some(self.code.to_owned()),
        }
    }
}

/// Checks agent secrets for the WebSocket and the HTTP heartbeat.
#[derive(Debug, Clone, Default)]
pub struct AgentAccess {
    shared: Arc<TokenRegistry>,
    enrollment: Arc<RwLock<EnrollmentManager>>,
    store: Option<Arc<dyn HubStore>>,
    pg: Option<Arc<PgHubRepos>>,
    audit: AuditLog,
    limit: SignInLimit,
    groups: Option<Arc<RwLock<GroupManager>>>,
    /// Keeps memory and database in step when two connections join at once.
    changes: Arc<Mutex<()>>,
}

impl AgentAccess {
    pub fn new(
        shared: Arc<TokenRegistry>,
        enrollment: Arc<RwLock<EnrollmentManager>>,
        store: Arc<dyn HubStore>,
        pg: Option<Arc<PgHubRepos>>,
        audit: AuditLog,
        limit: SignInLimit,
    ) -> Self {
        Self {
            shared,
            enrollment,
            store: Some(store),
            pg,
            audit,
            limit,
            groups: None,
            changes: Arc::default(),
        }
    }

    /// Refuses new devices that use the id or name of a group.
    pub fn with_groups(mut self, groups: Arc<RwLock<GroupManager>>) -> Self {
        self.groups = Some(groups);
        self
    }

    /// Access with the shared agent token only.
    pub fn shared_only(shared: Arc<TokenRegistry>) -> Self {
        Self {
            shared,
            ..Self::default()
        }
    }

    /// Refuses a secret that admits no device, and a client that tried too many of them.
    pub async fn check(&self, secret: &str, client: Client) -> Result<(), ApiError> {
        // The Hub makes these itself, so they cannot be guessed. A device that has one
        // comes back even while another client behind its address has to wait.
        let known_device = is_credential(secret) && self.knows(secret);
        if known_device {
            return Ok(());
        }
        self.limit.token(client)?;
        if self.knows(secret) {
            return Ok(());
        }
        self.limit.wrong_token(client, secret).await;
        Err(ApiError::unauthorized())
    }

    /// Whether the secret still admits a device that was admitted a moment ago.
    pub fn still_admits(&self, secret: &str, asset_id: &str) -> bool {
        self.knows(secret) && self.shared_refusal(secret, asset_id).is_none()
    }

    /// The shared token admits only devices without access of their own. Every device has
    /// it, so it must not let one pose as another, or bring back a revoked one.
    fn shared_refusal(&self, secret: &str, asset_id: &str) -> Option<Refusal> {
        self.shared.verify(secret).ok()?;
        let device = canonical_enrollment_asset_id(asset_id);
        let (code, message) = match self.with_enrollment(|manager| manager.own_access(&device)) {
            OwnAccess::None => return None,
            OwnAccess::Active => (
                "has_own_key",
                format!("{device} has its own key. Enroll it again with a new token."),
            ),
            OwnAccess::Revoked => (
                "enroll_again",
                format!("Access for {device} was revoked. Enroll it again with a new token."),
            ),
        };
        Some(Refusal { code, message })
    }

    /// Commands go to groups by name. A new device must not take such a name, or commands
    /// for the group would go to that device. Devices the Hub already has are left alone.
    pub async fn name_refusal(&self, asset_id: &str, name: &str) -> Option<Refusal> {
        let groups = self.groups.as_ref()?;
        let device = canonical_enrollment_asset_id(asset_id);
        let name = name.trim();
        let used = {
            let groups = groups.read().unwrap_or_else(PoisonError::into_inner);
            let mut groups = groups.list_groups().into_iter();
            let taken = groups.find(|group| {
                [&group.id, &group.name].into_iter().any(|used| {
                    used.eq_ignore_ascii_case(name) || canonical_enrollment_asset_id(used) == device
                })
            });
            match taken {
                Some(group) => format!("A group is called {}.", group.name),
                None if is_group_id(name) || is_group_id(&device) => {
                    "The Hub uses names like grp-1 for groups.".to_owned()
                }
                None => return None,
            }
        };
        let existing = match &self.store {
            Some(store) => store.get_asset(&device).await,
            None => return None,
        };
        match existing {
            Ok(Some(_)) => None,
            Ok(None) => Some(Refusal {
                code: "name_in_use",
                message: format!("{used} Give this device another name, then connect it again."),
            }),
            Err(_) => Some(Refusal::not_saved()),
        }
    }

    /// Whether `secret` could admit a device. Checked before the device says who it is.
    pub fn knows(&self, secret: &str) -> bool {
        self.shared.verify(secret).is_ok()
            || self
                .with_enrollment(|manager| manager.check_agent_token(secret, unix_now()))
                .is_ok()
    }

    /// Admits `asset_id`. A device that joins with an enrollment token gets its credential.
    pub async fn admit(
        &self,
        secret: &str,
        asset_id: &str,
    ) -> Result<Option<DeviceSecret>, Refusal> {
        if let Some(refusal) = self.shared_refusal(secret, asset_id) {
            return Err(refusal);
        }
        // Only a device with a valid secret may learn that a group has this name.
        if self.knows(secret)
            && let Some(refusal) = self.name_refusal(asset_id, "").await
        {
            return Err(refusal);
        }
        if self.shared.verify(secret).is_ok() {
            return Ok(None);
        }
        let _one_at_a_time = self.changes.lock().await;
        let now = unix_now();
        let device = canonical_enrollment_asset_id(asset_id);
        let admission = self.with_enrollment(|manager| manager.admit_device(secret, &device, now));
        match admission.map_err(refusal)? {
            DeviceAdmission::Known {
                credential_id,
                first_use,
            } => {
                if first_use {
                    self.confirm(&credential_id, now).await?;
                }
                Ok(None)
            }
            DeviceAdmission::Joining {
                token_id,
                newly_bound,
            } => {
                if newly_bound {
                    self.save_binding(&token_id, &device, now).await?;
                }
                self.give_credential(&token_id, &device, now)
                    .await
                    .map(Some)
            }
        }
    }

    /// Admits a device that has the shared token or its own credential already. The HTTP
    /// heartbeat has no way to hand a credential out, so it takes no enrollment tokens.
    pub async fn admit_known(
        &self,
        secret: &str,
        asset_id: &str,
        name: &str,
    ) -> Result<(), ApiError> {
        if self.shared.verify(secret).is_err() && !is_credential(secret) {
            return Err(ApiError::unauthorized());
        }
        let admitted = self.admit(secret, asset_id).await;
        admitted.map_err(Refusal::into_error)?;
        let refusal = self.name_refusal(asset_id, name).await;
        refusal.map_or(Ok(()), |refusal| Err(refusal.into_error()))
    }

    /// Held while a device is removed, so that it does not join in between.
    pub(crate) async fn hold_changes(&self) -> MutexGuard<'_, ()> {
        self.changes.lock().await
    }

    /// What keeps out a device that never had a key of its own. `None` for one that had.
    pub(crate) fn shut_out(
        &self,
        device: &str,
        now: i64,
    ) -> Result<Option<DeviceCredentialRecord>, SecretsError> {
        self.with_enrollment(|manager| manager.shut_out(device, now))
    }

    /// Takes the access of a removed device away. The caller saves the same.
    pub(crate) fn take_away(
        &self,
        device: &str,
        shut_out: Option<DeviceCredentialRecord>,
        now: i64,
    ) -> Result<(), SecretsError> {
        self.with_enrollment(|manager| {
            // Not found means that there is nothing to revoke.
            let _ = manager.revoke_device(device, now);
            let _ = manager.revoke_agent_cert(device, now);
            shut_out.map_or(Ok(()), |record| manager.import_credential(record))
        })
    }

    fn with_enrollment<T>(&self, look: impl FnOnce(&EnrollmentManager) -> T) -> T {
        let guard = self.enrollment.read();
        look(&guard.unwrap_or_else(PoisonError::into_inner))
    }

    async fn confirm(&self, credential_id: &str, now: i64) -> Result<(), Refusal> {
        if let Some(pg) = &self.pg {
            let saved = pg
                .secrets
                .confirm_device_credential(credential_id, now)
                .await;
            if !matches!(saved, Ok(true)) {
                eprintln!("labtether-hub: first use of a device credential not saved");
                return Err(Refusal::not_saved());
            }
        }
        self.with_enrollment(|manager| manager.confirm_credential(credential_id, now))
            .map_err(refusal)
    }

    async fn save_binding(&self, token_id: &str, device: &str, now: i64) -> Result<(), Refusal> {
        if let Some(pg) = &self.pg {
            let saved = pg
                .secrets
                .claim_enrollment_token(token_id, device, now)
                .await;
            if !matches!(saved, Ok(true)) {
                self.with_enrollment(|manager| manager.release_binding(token_id));
                eprintln!("labtether-hub: enrollment of {device} not saved");
                return Err(Refusal::not_saved());
            }
        }
        let (action, detail) = if self.used_shared_token(device).await {
            (
                "agent.moved_to_credential",
                "moved from the shared agent token to its own credential",
            )
        } else {
            ("agent.enrolled", "")
        };
        self.audit
            .record_for(device, action, device, "applied", detail)
            .await;
        Ok(())
    }

    /// Whether the Hub knows the device, but never gave it a credential.
    async fn used_shared_token(&self, device: &str) -> bool {
        let had_credential = self.with_enrollment(|manager| {
            let mut devices = manager.list_devices().into_iter();
            devices.any(|known| known.asset_id == device)
        });
        let Some(store) = self.store.as_ref().filter(|_| !had_credential) else {
            return false;
        };
        matches!(store.get_asset(device).await, Ok(Some(_)))
    }

    async fn give_credential(
        &self,
        token_id: &str,
        device: &str,
        now: i64,
    ) -> Result<DeviceSecret, Refusal> {
        let (secret, record) =
            EnrollmentManager::new_credential(token_id, device, now).map_err(refusal)?;
        if let Some(pg) = &self.pg {
            let saved = pg.secrets.insert_device_credential(&row(&record)).await;
            if !matches!(saved, Ok(true)) {
                eprintln!("labtether-hub: credential of {device} not saved");
                return Err(Refusal::not_saved());
            }
        }
        self.with_enrollment(|manager| manager.store_credential(record))
            .map_err(refusal)?;
        Ok(DeviceSecret(secret))
    }
}

fn is_credential(secret: &str) -> bool {
    secret.starts_with(EnrollmentManager::CREDENTIAL_PREFIX)
}

pub(crate) fn row(record: &DeviceCredentialRecord) -> PgDeviceCredentialRow {
    PgDeviceCredentialRow {
        id: record.id.clone(),
        credential_hash: record.credential_hash.clone(),
        asset_id: record.asset_id.clone(),
        token_id: record.token_id.clone(),
        created_unix: record.created_unix,
        first_used_unix: record.first_used_unix,
        revoked: record.revoked,
        revoked_unix: record.revoked_unix,
    }
}

fn refusal(err: SecretsError) -> Refusal {
    let (code, message) = match err {
        SecretsError::DeviceExists(device) => {
            return Refusal {
                code: "device_exists",
                message: format!(
                    "{device} is already connected to this hub. Revoke it there first."
                ),
            };
        }
        SecretsError::TokenOfOtherDevice => (
            "token_other_device",
            "This enrollment token belongs to another device.",
        ),
        SecretsError::TokenAlreadyUsed => ("token_used", "This enrollment token was already used."),
        SecretsError::TokenRevoked => ("token_revoked", "This enrollment token was revoked."),
        SecretsError::TokenExpired => ("token_expired", "This enrollment token has expired."),
        SecretsError::CredentialOfOtherDevice => (
            "credential_other_device",
            "This device credential belongs to another device.",
        ),
        SecretsError::DeviceRevoked | SecretsError::CertificateRevoked => {
            ("device_revoked", "Access for this device was revoked.")
        }
        SecretsError::InvalidInput(_) => ("not_valid", "The device sent no name."),
        _ => ("not_valid", "This token is not valid."),
    };
    Refusal {
        code,
        message: message.to_owned(),
    }
}
