//! Keeps a removed device out.

use super::{DeviceCredentialRecord, EnrollmentManager, OwnAccess, SecretsError};

/// Stands for the enrollment token of a credential that no token was used for. The ids of real
/// tokens are hexadecimal.
const NO_TOKEN: &str = "none";

impl EnrollmentManager {
    /// A revoked credential for a device that never had access of its own, without storing it.
    /// With it the token that all devices share does not admit the device any more.
    pub fn shut_out(
        &self,
        asset_id: &str,
        now: i64,
    ) -> Result<Option<DeviceCredentialRecord>, SecretsError> {
        if self.own_access(asset_id) != OwnAccess::None {
            return Ok(None);
        }
        let (_, mut record) = Self::new_credential(NO_TOKEN, asset_id, now)?;
        record.revoke(now);
        Ok(Some(record))
    }
}
