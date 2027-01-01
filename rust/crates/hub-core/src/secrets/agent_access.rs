//! Lets an agent join with an enrollment token and come back with its own credential.
//!
//! The first device to register with an unused token takes it. The Hub then gives the
//! device a credential of its own. The first connection with that credential ends the
//! token, so a token left in a shell history is of no use to anyone.

use std::collections::BTreeMap;
use std::fmt;

use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use labtether_protocol::canonical_enrollment_asset_id;
use serde::{Deserialize, Serialize};

use super::enrollment::{
    EnrollmentManager, EnrollmentState, find_by_hash, normalize_fingerprint_sha256, random_bytes,
};
use super::{EnrollmentTokenRecord, SecretsError, sha256_bytes};

/// What the Hub knows about a device's own credential. Never holds the credential.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCredentialRecord {
    #[serde(skip_serializing, default)]
    pub id: String,
    #[serde(skip_serializing, default)]
    pub credential_hash: String,
    pub asset_id: String,
    /// The enrollment token that this credential replaces.
    #[serde(skip_serializing, default)]
    pub token_id: String,
    pub created_unix: i64,
    /// When the device first came back with it.
    pub first_used_unix: Option<i64>,
    pub revoked: bool,
    pub revoked_unix: Option<i64>,
}

impl fmt::Debug for DeviceCredentialRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceCredentialRecord")
            .field("id", &self.id)
            .field("credential_hash", &"[REDACTED]")
            .field("asset_id", &self.asset_id)
            .field("first_used_unix", &self.first_used_unix)
            .field("revoked", &self.revoked)
            .finish_non_exhaustive()
    }
}

impl DeviceCredentialRecord {
    /// Whether the enrollment token behind this credential must no longer be accepted.
    fn ends_token(&self) -> bool {
        self.first_used_unix.is_some() || self.revoked
    }

    pub(super) fn revoke(&mut self, now: i64) {
        if !self.revoked {
            self.revoked = true;
            self.revoked_unix = Some(now);
        }
    }
}

pub(super) struct StoredCredential {
    hash_bytes: [u8; 32],
    record: DeviceCredentialRecord,
}

/// Whether a device has access of its own, apart from the token that all devices share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnAccess {
    /// It never had a credential, and no certificate of it was revoked.
    None,
    /// The Hub gave it a credential that is still good.
    Active,
    /// An admin took its access away and it did not join again since.
    Revoked,
}

/// How [`EnrollmentManager::admit_device`] recognised a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceAdmission {
    /// It joins with an enrollment token and needs a credential.
    Joining {
        token_id: String,
        /// `true` when this call bound the token to the device.
        newly_bound: bool,
    },
    /// It showed its own credential.
    Known {
        credential_id: String,
        /// `true` until [`EnrollmentManager::confirm_credential`] ran for it.
        first_use: bool,
    },
}

impl EnrollmentManager {
    /// Every device credential starts with this; enrollment tokens never do.
    pub const CREDENTIAL_PREFIX: &str = "ltd_";

    /// Checks a token or credential before the device has said who it is.
    pub fn check_agent_token(&self, plaintext: &str, now: i64) -> Result<(), SecretsError> {
        let candidate = hash_of(plaintext)?;
        let guard = self.inner.read().map_err(|_| SecretsError::LockPoisoned)?;
        if let Some(credential) = find_credential(&guard, &candidate) {
            return check_credential(credential);
        }
        let token = find_token(&guard, &candidate)?;
        check_token(&guard, &token, now)
    }

    /// Admits `asset_id` with this token or credential, binding an unused token to it.
    pub fn admit_device(
        &self,
        plaintext: &str,
        asset_id: &str,
        now: i64,
    ) -> Result<DeviceAdmission, SecretsError> {
        let asset_id = canonical_enrollment_asset_id(asset_id);
        if asset_id.is_empty() {
            return Err(SecretsError::InvalidInput("asset_id must not be empty"));
        }
        let candidate = hash_of(plaintext)?;
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        if let Some(credential) = find_credential(&guard, &candidate) {
            check_credential(credential)?;
            if credential.asset_id != asset_id {
                return Err(SecretsError::CredentialOfOtherDevice);
            }
            return Ok(DeviceAdmission::Known {
                credential_id: credential.id.clone(),
                first_use: credential.first_used_unix.is_none(),
            });
        }

        let token = find_token(&guard, &candidate)?;
        check_token(&guard, &token, now)?;
        check_device(&guard, &token, &asset_id)?;
        // A revoked certificate also ends the token the device joined with.
        let revoked_unix = guard
            .certificates
            .get(&asset_id)
            .filter(|cert| cert.revoked)
            .and_then(|cert| cert.revoked_unix);
        if let (Some(used), Some(revoked)) = (token.used_unix, revoked_unix)
            && used <= revoked
        {
            return Err(SecretsError::CertificateRevoked);
        }
        let newly_bound = token.used_unix.is_none();
        if newly_bound && let Some(stored) = guard.tokens.get_mut(&token.id) {
            stored.record.used_unix = Some(now);
            stored.record.used_by_asset_id = Some(asset_id);
        }
        Ok(DeviceAdmission::Joining {
            token_id: token.id,
            newly_bound,
        })
    }

    /// Undoes a binding that could not be saved, so the token stays unused.
    pub fn release_binding(&self, token_id: &str) {
        let mut guard = self.inner.write().unwrap_or_else(|err| err.into_inner());
        if let Some(token) = guard.tokens.get_mut(token_id) {
            token.record.used_unix = None;
            token.record.used_by_asset_id = None;
        }
    }

    /// Makes a credential for the device that joined with `token_id`, without storing it.
    pub fn new_credential(
        token_id: &str,
        asset_id: &str,
        now: i64,
    ) -> Result<(String, DeviceCredentialRecord), SecretsError> {
        let secret = BASE64URL_NOPAD.encode(&random_bytes::<32>()?);
        let plaintext = format!("{}{secret}", Self::CREDENTIAL_PREFIX);
        let record = DeviceCredentialRecord {
            id: HEXLOWER.encode(&random_bytes::<16>()?),
            credential_hash: HEXLOWER.encode(&sha256_bytes(plaintext.as_bytes())),
            asset_id: canonical_enrollment_asset_id(asset_id),
            token_id: token_id.to_owned(),
            created_unix: now,
            first_used_unix: None,
            revoked: false,
            revoked_unix: None,
        };
        Ok((plaintext, record))
    }

    /// Accepts a new credential. It replaces one from the same token that was never used.
    pub fn store_credential(&self, record: DeviceCredentialRecord) -> Result<(), SecretsError> {
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        let token = guard.tokens.get(&record.token_id);
        let token = token.ok_or(SecretsError::InvalidToken)?;
        if token.record.revoked {
            return Err(SecretsError::TokenRevoked);
        }
        check_device(&guard, &token.record, &record.asset_id)?;
        if token_was_swapped(&guard, &record.token_id) {
            return Err(SecretsError::TokenAlreadyUsed);
        }
        guard
            .credentials
            .retain(|_, known| known.record.token_id != record.token_id);
        insert_credential(&mut guard, record)
    }

    /// Hydrates a persisted credential record.
    pub fn import_credential(&self, record: DeviceCredentialRecord) -> Result<(), SecretsError> {
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        insert_credential(&mut guard, record)
    }

    /// Notes that the device came back with its credential. Ends the enrollment token and
    /// every older credential of the same device.
    pub fn confirm_credential(&self, id: &str, now: i64) -> Result<(), SecretsError> {
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        let current = guard.credentials.get_mut(id);
        let current = &mut current.ok_or(SecretsError::InvalidToken)?.record;
        check_credential(current)?;
        if current.first_used_unix.is_some() {
            return Ok(());
        }
        current.first_used_unix = Some(now);
        let asset_id = current.asset_id.clone();
        for (other_id, other) in &mut guard.credentials {
            if other_id != id && other.record.asset_id == asset_id {
                other.record.revoke(now);
            }
        }
        Ok(())
    }

    /// Revokes every credential of a device and returns the current one.
    pub fn revoke_device(
        &self,
        asset_id: &str,
        now: i64,
    ) -> Result<DeviceCredentialRecord, SecretsError> {
        let asset_id = canonical_enrollment_asset_id(asset_id);
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        let mut records: Vec<&mut DeviceCredentialRecord> = guard
            .credentials
            .values_mut()
            .map(|stored| &mut stored.record)
            .filter(|record| record.asset_id == asset_id)
            .collect();
        records.sort_by_key(|record| rank(record));
        for record in &mut records {
            record.revoke(now);
        }
        let current = records.pop().map(|record| record.clone());
        current.ok_or(SecretsError::NotFound(asset_id))
    }

    /// Whether this device has access of its own.
    pub fn own_access(&self, asset_id: &str) -> OwnAccess {
        let asset_id = canonical_enrollment_asset_id(asset_id);
        let guard = self.inner.read().unwrap_or_else(|err| err.into_inner());
        let certificate = guard.certificates.get(&asset_id);
        let mut revoked = certificate.is_some_and(|cert| cert.revoked);
        for stored in guard.credentials.values() {
            if stored.record.asset_id == asset_id {
                if !stored.record.revoked {
                    return OwnAccess::Active;
                }
                revoked = true;
            }
        }
        if revoked {
            OwnAccess::Revoked
        } else {
            OwnAccess::None
        }
    }

    /// Returns the current credential of each device, by `asset_id`.
    pub fn list_devices(&self) -> Vec<DeviceCredentialRecord> {
        let guard = self.inner.read().unwrap_or_else(|err| err.into_inner());
        let mut devices = BTreeMap::new();
        for stored in guard.credentials.values() {
            let record = &stored.record;
            let known = devices.entry(&record.asset_id).or_insert(record);
            if rank(known) < rank(record) {
                *known = record;
            }
        }
        devices.into_values().cloned().collect()
    }
}

/// Revokes the credentials that replaced `token_id`.
pub(super) fn revoke_credentials_of_token(state: &mut EnrollmentState, token_id: &str, now: i64) {
    for stored in state.credentials.values_mut() {
        if stored.record.token_id == token_id {
            stored.record.revoke(now);
        }
    }
}

/// The credential in use comes before an unused one, and a revoked one comes last.
fn rank(record: &DeviceCredentialRecord) -> (bool, bool, i64) {
    (
        !record.revoked,
        record.first_used_unix.is_some(),
        record.created_unix,
    )
}

fn hash_of(plaintext: &str) -> Result<[u8; 32], SecretsError> {
    if plaintext.is_empty() {
        return Err(SecretsError::InvalidToken);
    }
    Ok(sha256_bytes(plaintext.as_bytes()))
}

fn insert_credential(
    state: &mut EnrollmentState,
    record: DeviceCredentialRecord,
) -> Result<(), SecretsError> {
    let (_, hash_bytes) = normalize_fingerprint_sha256(&record.credential_hash)?;
    let stored = StoredCredential { hash_bytes, record };
    state.credentials.insert(stored.record.id.clone(), stored);
    Ok(())
}

fn find_credential<'a>(
    state: &'a EnrollmentState,
    candidate: &[u8; 32],
) -> Option<&'a DeviceCredentialRecord> {
    let all = state.credentials.values();
    find_by_hash(
        all.map(|stored| (&stored.record, &stored.hash_bytes)),
        candidate,
    )
}

fn find_token(
    state: &EnrollmentState,
    candidate: &[u8; 32],
) -> Result<EnrollmentTokenRecord, SecretsError> {
    let all = state.tokens.values();
    find_by_hash(
        all.map(|stored| (&stored.record, &stored.hash_bytes)),
        candidate,
    )
    .cloned()
    .ok_or(SecretsError::InvalidToken)
}

fn token_was_swapped(state: &EnrollmentState, token_id: &str) -> bool {
    let mut all = state.credentials.values();
    all.any(|stored| stored.record.token_id == token_id && stored.record.ends_token())
}

fn check_token(
    state: &EnrollmentState,
    token: &EnrollmentTokenRecord,
    now: i64,
) -> Result<(), SecretsError> {
    if token.revoked {
        Err(SecretsError::TokenRevoked)
    } else if token_was_swapped(state, &token.id) {
        Err(SecretsError::TokenAlreadyUsed)
    } else if now >= token.expires_unix {
        Err(SecretsError::TokenExpired)
    } else {
        Ok(())
    }
}

/// Whether `asset_id` may use this token. The agent chooses its own `asset_id`, so without
/// this check any token could take over a device that already has access.
pub(super) fn check_device(
    state: &EnrollmentState,
    token: &EnrollmentTokenRecord,
    asset_id: &str,
) -> Result<(), SecretsError> {
    let owner = token.used_by_asset_id.as_ref().or(token.asset_id.as_ref());
    if owner.is_some_and(|owner| owner != asset_id) {
        return Err(SecretsError::TokenOfOtherDevice);
    }
    let mut others = state.credentials.values().map(|stored| &stored.record);
    let has_access = others
        .any(|known| known.asset_id == asset_id && !known.revoked && known.token_id != token.id);
    if has_access && token.asset_id.is_none() {
        return Err(SecretsError::DeviceExists(asset_id.to_owned()));
    }
    Ok(())
}

fn check_credential(record: &DeviceCredentialRecord) -> Result<(), SecretsError> {
    if record.revoked {
        Err(SecretsError::DeviceRevoked)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{DeviceAdmission, EnrollmentManager, SecretsError};

    fn join(manager: &EnrollmentManager, token: &str, asset: &str, now: i64) -> String {
        let DeviceAdmission::Joining { token_id, .. } =
            manager.admit_device(token, asset, now).unwrap()
        else {
            panic!("an enrollment token joins");
        };
        let (credential, record) =
            EnrollmentManager::new_credential(&token_id, asset, now).unwrap();
        manager.store_credential(record).unwrap();
        credential
    }

    fn come_back(
        manager: &EnrollmentManager,
        credential: &str,
        now: i64,
    ) -> Result<(), SecretsError> {
        match manager.admit_device(credential, "nas01", now)? {
            DeviceAdmission::Known { credential_id, .. } => {
                manager.confirm_credential(&credential_id, now)
            }
            DeviceAdmission::Joining { .. } => panic!("a credential is not an enrollment token"),
        }
    }

    /// Risk: a leaked enrollment token lets a second device in, works after its expiry,
    /// or still works once the device has its own credential.
    #[test]
    fn token_only_joins_one_device_until_the_credential_is_used() {
        let manager = EnrollmentManager::new();
        let (token, _) = manager.issue_token("nas01", "demo", 60, 1_000).unwrap();
        let lost = join(&manager, &token, "NAS01", 1_010);
        assert!(matches!(
            manager.admit_device(&token, "nas02", 1_011),
            Err(SecretsError::TokenOfOtherDevice)
        ));

        // The first message was lost, so the device joins again and gets another one.
        let credential = join(&manager, &token, "nas01", 1_020);
        assert!(manager.check_agent_token(&lost, 1_021).is_err());
        assert!(matches!(
            manager.admit_device(&credential, "nas02", 1_022),
            Err(SecretsError::CredentialOfOtherDevice)
        ));
        come_back(&manager, &credential, 1_030).unwrap();
        assert!(matches!(
            manager.admit_device(&token, "nas01", 1_031),
            Err(SecretsError::TokenAlreadyUsed)
        ));
        assert!(manager.check_agent_token(&token, 1_031).is_err());
        come_back(&manager, &credential, 900_000).unwrap();

        let (late, _) = manager.issue_token("nas03", "demo", 60, 1_000).unwrap();
        assert!(matches!(
            manager.admit_device(&late, "nas03", 1_060),
            Err(SecretsError::TokenExpired)
        ));
        let (slow, _) = manager.issue_token("nas04", "demo", 60, 1_000).unwrap();
        join(&manager, &slow, "nas04", 1_010);
        assert!(matches!(
            manager.admit_device(&slow, "nas04", 1_060),
            Err(SecretsError::TokenExpired)
        ));
        assert!(manager.check_agent_token("made-up", 1_001).is_err());
    }

    /// Risk: a device that an admin removed comes back with its credential or its token.
    #[test]
    fn revoking_ends_the_credential_and_its_token() {
        let manager = EnrollmentManager::new();
        let (token, _) = manager.issue_token("nas01", "demo", 60, 1_000).unwrap();
        let credential = join(&manager, &token, "nas01", 1_010);
        assert!(manager.revoke_device("nas01", 1_015).unwrap().revoked);
        assert!(matches!(
            come_back(&manager, &credential, 1_016),
            Err(SecretsError::DeviceRevoked)
        ));
        assert!(manager.admit_device(&token, "nas01", 1_016).is_err());
        assert!(manager.revoke_device("nas02", 1_016).is_err());

        let (second, record) = manager.issue_token("nas01", "demo", 60, 1_020).unwrap();
        let credential = join(&manager, &second, "nas01", 1_021);
        come_back(&manager, &credential, 1_022).unwrap();
        manager.revoke_token(&record.id, 1_030).unwrap();
        assert!(come_back(&manager, &credential, 1_031).is_err());
    }

    /// Risk: the agent chooses its own id, so any valid token could take over a device.
    #[test]
    fn token_for_a_new_device_cannot_take_over_a_known_one() {
        let manager = EnrollmentManager::new();
        let (first, _) = manager.issue_token("nas01", "demo", 60, 1_000).unwrap();
        let credential = join(&manager, &first, "nas01", 1_010);
        come_back(&manager, &credential, 1_011).unwrap();

        let (other, _) = manager.issue_token("nas02", "demo", 60, 1_020).unwrap();
        assert!(matches!(
            manager.admit_device(&other, "NAS01", 1_021),
            Err(SecretsError::DeviceExists(name)) if name == "nas01"
        ));
        // The refusal did not use the token up.
        join(&manager, &other, "nas02", 1_022);

        let made_for = manager.issue_token_for("again", "demo", 60, 1_030, Some("NAS01"));
        let (made_for, _) = made_for.unwrap();
        assert!(matches!(
            manager.admit_device(&made_for, "nas03", 1_031),
            Err(SecretsError::TokenOfOtherDevice)
        ));
        let credential = join(&manager, &made_for, "nas01", 1_032);
        come_back(&manager, &credential, 1_033).unwrap();

        manager.revoke_device("nas01", 1_040).unwrap();
        let (again, _) = manager.issue_token("nas01", "demo", 60, 1_050).unwrap();
        let credential = join(&manager, &again, "nas01", 1_051);
        come_back(&manager, &credential, 1_052).unwrap();
    }

    /// Risk: after a device joins again, a copy of its old credential still works, or a
    /// join that was never finished throws the working device out.
    #[test]
    fn new_credential_replaces_the_old_one_when_it_is_first_used() {
        let manager = EnrollmentManager::new();
        let (first, _) = manager.issue_token("nas01", "demo", 60, 1_000).unwrap();
        let old = join(&manager, &first, "nas01", 1_010);
        come_back(&manager, &old, 1_011).unwrap();
        let second = manager.issue_token_for("nas01", "demo", 60, 1_020, Some("nas01"));
        let (second, _) = second.unwrap();
        let new = join(&manager, &second, "nas01", 1_021);
        come_back(&manager, &old, 1_022).unwrap();
        come_back(&manager, &new, 1_023).unwrap();
        assert!(come_back(&manager, &old, 1_024).is_err());
        assert_eq!(manager.list_devices().len(), 1);
        assert!(!manager.list_devices()[0].revoked);
    }

    /// Risk: a database failure while joining burns the token.
    #[test]
    fn released_binding_can_be_used_again() {
        let manager = EnrollmentManager::new();
        let (token, record) = manager.issue_token("nas01", "demo", 60, 1_000).unwrap();
        manager.admit_device(&token, "nas01", 1_010).unwrap();
        manager.release_binding(&record.id);
        assert!(manager.admit_device(&token, "nas02", 1_020).is_ok());
    }
}
