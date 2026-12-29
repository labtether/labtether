//! Pure-Rust ECDSA P-256 (`ES256`) JWS signing and RFC 7638 JWK thumbprints for ACME v2
//! backed exclusively by `aws-lc-rs`.

use std::fmt;

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use labtether_pq_crypto::load_pem_private_key;
use rustls_pki_types::PrivateKeyDer;
use serde_json::{Value, json};

/// ECDSA P-256 account key used to authenticate RFC 8555 ACME requests.
///
/// `Debug` redacts all private key bytes.
pub struct AcmeAccountKey {
    pkcs8_der: Vec<u8>,
    pair: EcdsaKeyPair,
    x_b64: String,
    y_b64: String,
    thumbprint: String,
}

impl fmt::Debug for AcmeAccountKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeAccountKey")
            .field("alg", &"ES256")
            .field("thumbprint", &self.thumbprint)
            .field("private_key", &"[REDACTED]")
            .finish()
    }
}

impl AcmeAccountKey {
    /// Generates a fresh ECDSA P-256 ACME account key using the system CSPRNG.
    pub fn generate() -> Result<Self, String> {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| "failed to generate ACME P-256 account key".to_owned())?;
        Self::from_pkcs8_der(pkcs8.as_ref())
    }

    /// Loads an ACME account key from PKCS#8 DER bytes.
    pub fn from_pkcs8_der(pkcs8_der: &[u8]) -> Result<Self, String> {
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8_der)
            .map_err(|_| "invalid PKCS#8 P-256 ACME account key".to_owned())?;
        let pub_bytes = pair.public_key().as_ref();
        if pub_bytes.len() != 65 || pub_bytes[0] != 0x04 {
            return Err("unexpected P-256 uncompressed public key length".to_owned());
        }
        let x_b64 = BASE64URL_NOPAD.encode(&pub_bytes[1..33]);
        let y_b64 = BASE64URL_NOPAD.encode(&pub_bytes[33..65]);
        // RFC 7638 canonical JSON order for EC keys: crv, kty, x, y with no whitespace.
        let canonical_jwk = format!(r#"{{"crv":"P-256","kty":"EC","x":"{x_b64}","y":"{y_b64}"}}"#);
        let thumbprint = BASE64URL_NOPAD.encode(digest(&SHA256, canonical_jwk.as_bytes()).as_ref());
        Ok(Self {
            pkcs8_der: pkcs8_der.to_vec(),
            pair,
            x_b64,
            y_b64,
            thumbprint,
        })
    }

    /// Loads an ACME account key from PKCS#8 PEM bytes.
    pub fn from_pkcs8_pem(pem: &[u8]) -> Result<Self, String> {
        let parsed = load_pem_private_key(pem)
            .map_err(|err| format!("failed to parse ACME account key PEM: {err}"))?;
        match parsed {
            PrivateKeyDer::Pkcs8(der) => Self::from_pkcs8_der(der.secret_pkcs8_der()),
            _ => Err("ACME account key must be PKCS#8 PEM".to_owned()),
        }
    }

    /// Encodes the private key as standard PKCS#8 PEM for mode `0600` disk storage.
    pub fn to_pkcs8_pem(&self) -> String {
        const LABEL: &str = "PRIVATE KEY";
        let b64 = BASE64.encode(&self.pkcs8_der);
        let mut out = format!("-----BEGIN {LABEL}-----\n");
        for chunk in b64.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
            out.push('\n');
        }
        out.push_str(&format!("-----END {LABEL}-----\n"));
        out
    }

    /// RFC 7638 SHA-256 JWK thumbprint (base64url without padding).
    pub fn thumbprint(&self) -> &str {
        &self.thumbprint
    }

    /// HTTP-01 key authorization string (`<token>.<thumbprint>`, RFC 8555 §8.1).
    pub fn key_authorization(&self, token: &str) -> String {
        format!("{token}.{}", self.thumbprint)
    }

    /// Public EC JWK JSON object included in `newAccount` protected headers.
    pub fn public_jwk(&self) -> Value {
        json!({
            "kty": "EC",
            "crv": "P-256",
            "x": self.x_b64,
            "y": self.y_b64,
        })
    }

    /// Signs an RFC 8555 Flattened JWS request body.
    ///
    /// Pass `payload = None` for POST-as-GET requests (RFC 8555 §6.3) and `kid = None`
    /// only when registering or looking up an account with `jwk`.
    pub fn sign_jws(
        &self,
        url: &str,
        nonce: &str,
        kid: Option<&str>,
        payload: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        let protected = match kid {
            Some(kid) => json!({
                "alg": "ES256",
                "kid": kid,
                "nonce": nonce,
                "url": url,
            }),
            None => json!({
                "alg": "ES256",
                "jwk": self.public_jwk(),
                "nonce": nonce,
                "url": url,
            }),
        };
        let protected_json = serde_json::to_vec(&protected)
            .map_err(|err| format!("failed to serialize JWS header: {err}"))?;
        let protected_b64 = BASE64URL_NOPAD.encode(&protected_json);
        let payload_b64 = match payload {
            Some(bytes) => BASE64URL_NOPAD.encode(bytes),
            None => String::new(),
        };
        let signing_input = format!("{protected_b64}.{payload_b64}");
        let rng = SystemRandom::new();
        let signature = self
            .pair
            .sign(&rng, signing_input.as_bytes())
            .map_err(|_| "failed to sign ACME JWS request".to_owned())?;
        let sig_b64 = BASE64URL_NOPAD.encode(signature.as_ref());
        let body = json!({
            "protected": protected_b64,
            "payload": payload_b64,
            "signature": sig_b64,
        });
        serde_json::to_vec(&body).map_err(|err| format!("failed to serialize JWS body: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};

    use super::*;

    /// Risk: malformed ES256 JWS framing, invalid R||S encoding, or wrong JWK thumbprint breaks
    /// every Let's Encrypt account registration and HTTP-01 challenge.
    #[test]
    fn generates_reloads_signs_and_verifies_es256_jws() {
        let key = AcmeAccountKey::generate().expect("generate key");
        let pem = key.to_pkcs8_pem();
        let reloaded = AcmeAccountKey::from_pkcs8_pem(pem.as_bytes()).expect("reload key");
        assert_eq!(key.thumbprint(), reloaded.thumbprint());
        assert_eq!(
            reloaded.key_authorization("tok123"),
            format!("tok123.{}", key.thumbprint())
        );
        assert!(format!("{reloaded:?}").contains("[REDACTED]"));

        // Verify newAccount (jwk) signature cryptographically.
        let body = reloaded
            .sign_jws(
                "https://acme.example.test/new-acct",
                "nonce-abc",
                None,
                Some(br#"{"termsOfServiceAgreed":true}"#),
            )
            .expect("sign");
        let parsed: Value = serde_json::from_slice(&body).expect("json");
        let protected = parsed["protected"].as_str().expect("protected");
        let payload = parsed["payload"].as_str().expect("payload");
        let sig_b64 = parsed["signature"].as_str().expect("signature");
        let sig_bytes = BASE64URL_NOPAD.decode(sig_b64.as_bytes()).expect("sig b64");
        assert_eq!(sig_bytes.len(), 64, "ES256 JWS signature must be 64B R||S");

        let verifier = UnparsedPublicKey::new(
            &ECDSA_P256_SHA256_FIXED,
            reloaded.pair.public_key().as_ref(),
        );
        verifier
            .verify(format!("{protected}.{payload}").as_bytes(), &sig_bytes)
            .expect("valid ES256 signature");

        // Verify POST-as-GET produces an empty payload string and uses kid.
        let post_as_get = reloaded
            .sign_jws(
                "https://acme.example.test/order/1",
                "nonce-2",
                Some("https://acme.example.test/acct/1"),
                None,
            )
            .expect("sign post-as-get");
        let parsed_get: Value = serde_json::from_slice(&post_as_get).expect("json");
        assert_eq!(parsed_get["payload"], "");
        let hdr_bytes = BASE64URL_NOPAD
            .decode(parsed_get["protected"].as_str().unwrap().as_bytes())
            .unwrap();
        let hdr: Value = serde_json::from_slice(&hdr_bytes).unwrap();
        assert_eq!(hdr["kid"], "https://acme.example.test/acct/1");
        assert!(hdr.get("jwk").is_none());
    }
}
