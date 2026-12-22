//! Adding a device: enrollment tokens, the Hub's own CA, and the access that devices have.

use std::fmt;

use http::Method;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

const CA_PATH: &str = "/api/v1/ca.crt";
const MAX_CA_BYTES: usize = 64 * 1024;

/// A token to make for one new device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewEnrollmentToken {
    pub label: String,
    pub ttl_seconds: u64,
    /// Set to let a device join again that is already on the Hub.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
}

/// A new enrollment token. The Hub sends `token` this once.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct CreatedEnrollmentToken {
    pub id: String,
    pub token: String,
    pub expires_unix: i64,
}

impl fmt::Debug for CreatedEnrollmentToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedEnrollmentToken")
            .field("id", &self.id)
            .field("token", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

/// The access of a device from `GET /api/v2/enrollment/devices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCredentialSummary {
    pub asset_id: String,
    #[serde(default)]
    pub created_unix: i64,
    #[serde(default)]
    pub revoked: bool,
}

impl HubClient {
    pub async fn create_enrollment_token(
        &self,
        token: &NewEnrollmentToken,
    ) -> Result<CreatedEnrollmentToken, ClientError> {
        self.send_json(Method::POST, "api/v2/enrollment/tokens", Some(token))
            .await
    }

    pub async fn list_device_credentials(
        &self,
    ) -> Result<Vec<DeviceCredentialSummary>, ClientError> {
        self.get_list("api/v2/enrollment/devices").await
    }

    /// Ends the access of a device and disconnects it.
    pub async fn revoke_device_credential(
        &self,
        asset_id: &str,
    ) -> Result<DeviceCredentialSummary, ClientError> {
        let id = validate_path_segment(asset_id, "asset id")?;
        let path = format!("api/v2/enrollment/devices/{id}");
        self.send_json(Method::DELETE, &path, Option::<&()>::None)
            .await
    }

    /// The SHA-256 fingerprint of the CA that the Hub made for itself, in lowercase hex. `None`
    /// when the Hub has no CA of its own.
    pub async fn ca_fingerprint(&self) -> Result<Option<String>, ClientError> {
        let answer = self
            .send_raw_request("GET", CA_PATH, &[], None, MAX_CA_BYTES)
            .await?;
        match answer.status {
            200 => Ok(certificate_fingerprint(&answer.body)),
            404 => Ok(None),
            status => Err(ClientError::HttpStatus {
                status,
                message: String::from_utf8_lossy(&answer.body).into_owned(),
            }),
        }
    }
}

/// The SHA-256 of the first certificate in `pem`, as the Hub's log and the installers write it.
pub fn certificate_fingerprint(pem: &[u8]) -> Option<String> {
    let certificate = CertificateDer::pem_slice_iter(pem).find_map(Result::ok)?;
    let digest = Sha256::digest(certificate.as_ref());
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::certificate_fingerprint;

    /// Risk: the fingerprint is of the PEM text and not of the certificate, so every installer
    /// refuses the Hub.
    #[test]
    fn the_fingerprint_is_the_sha256_of_the_certificate_itself() {
        // The body is base64 of "abc"; its SHA-256 is the first example in FIPS 180-4.
        let pem = b"-----BEGIN CERTIFICATE-----\nYWJj\n-----END CERTIFICATE-----\n";
        assert_eq!(
            certificate_fingerprint(pem).as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(certificate_fingerprint(b"not a certificate"), None);
    }
}
