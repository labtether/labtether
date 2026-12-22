//! The certificates the Hub makes for itself with `LABTETHER_TLS_MODE=auto`.
//!
//! An ECDSA P-256 CA and a server certificate under `${LABTETHER_DATA_DIR:-/data}/certs`.
//! The server certificate is made again when `LABTETHER_EXTERNAL_URL` changes, and `ca.crt`
//! is copied into `LABTETHER_CA_SHARE_DIR` with mode `0600`.

use std::fs;
use std::net::IpAddr;
use std::path::Path;

use labtether_pq_crypto::load_pem_certs;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, SanType,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use url::Url;
use x509_parser::oid_registry::OID_X509_EXT_AUTHORITY_KEY_IDENTIFIER;
use x509_parser::parse_x509_certificate;

use crate::env_bootstrap::load_pair;

fn write_file_mode(path: &Path, contents: &[u8], mode: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create '{}': {err}", parent.display()))?;
    }
    fs::write(path, contents)
        .map_err(|err| format!("failed to write '{}': {err}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|err| format!("failed to chmod '{}': {err}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

fn collect_sans(external_url: Option<&str>) -> Vec<String> {
    let mut sans = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    if let Some(raw) = external_url
        && let Ok(parsed) = Url::parse(raw)
        && let Some(host) = parsed.host_str()
    {
        let normalized = host.trim_matches(['[', ']']).to_ascii_lowercase();
        if !normalized.is_empty() && !sans.iter().any(|s| s == &normalized) {
            sans.push(normalized);
        }
    }
    sans
}

fn san_entry(value: &str) -> Result<SanType, String> {
    if let Ok(ip) = value.parse::<IpAddr>() {
        Ok(SanType::IpAddress(ip))
    } else {
        let dns = value
            .to_owned()
            .try_into()
            .map_err(|err| format!("invalid DNS SAN '{value}': {err}"))?;
        Ok(SanType::DnsName(dns))
    }
}

fn ca_cert_params() -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, "LabTether Local Hub CA");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    params
}

fn generate_ca() -> Result<(String, String), String> {
    let params = ca_cert_params();
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|err| format!("failed to generate CA key: {err}"))?;
    let cert = params
        .self_signed(&key)
        .map_err(|err| format!("failed to self-sign CA cert: {err}"))?;
    Ok((cert.pem(), key.serialize_pem()))
}

fn leaf_params(sans: &[String]) -> Result<CertificateParams, String> {
    let mut params = CertificateParams::new(Vec::<String>::new())
        .map_err(|err| format!("failed to build leaf cert params: {err}"))?;
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, "LabTether Hub");
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.subject_alt_names = sans
        .iter()
        .map(|s| san_entry(s))
        .collect::<Result<_, _>>()?;
    // Python 3.13 and newer refuse a server certificate without it.
    params.use_authority_key_identifier_extension = true;
    Ok(params)
}

fn sign_leaf(
    params: &CertificateParams,
    key: &KeyPair,
    ca_cert_pem: &str,
    ca_key_pem: &str,
) -> Result<String, String> {
    let ca_key = KeyPair::from_pem(ca_key_pem)
        .map_err(|err| format!("failed to parse persisted CA key: {err}"))?;
    // Name and key identifier come from the CA on disk, which another version may have made.
    let issuer = Issuer::from_ca_cert_pem(ca_cert_pem, &ca_key)
        .map_err(|err| format!("failed to parse persisted CA cert: {err}"))?;
    let cert = params
        .signed_by(key, &issuer)
        .map_err(|err| format!("failed to sign server cert: {err}"))?;
    Ok(cert.pem())
}

/// Whether the Hub's CA issued this server certificate without naming the CA's key, as Hubs
/// up to v3.0.0-alpha.1 did. A certificate from anybody else is not the Hub's to replace.
fn lacks_authority_key_id(server_cert: &Path, ca_cert_pem: &str) -> bool {
    let first = |pem: &[u8]| load_pem_certs(pem).ok()?.into_iter().next();
    let server = fs::read(server_cert).ok().and_then(|pem| first(&pem));
    let (Some(server), Some(ca)) = (server, first(ca_cert_pem.as_bytes())) else {
        return false;
    };
    let (Ok((_, server)), Ok((_, ca))) =
        (parse_x509_certificate(&server), parse_x509_certificate(&ca))
    else {
        return false;
    };
    server.issuer().as_raw() == ca.subject().as_raw()
        && server
            .extensions()
            .iter()
            .all(|item| item.oid != OID_X509_EXT_AUTHORITY_KEY_IDENTIFIER)
}

/// Loads the CA and the server certificate of the Hub, and makes what is missing. The CA and
/// the server's key stay the same for good, because clients trust or pin them.
pub fn ensure_auto_certs(
    certs_dir: &Path,
    external_url: Option<&str>,
    ca_share_dir: Option<&Path>,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    fs::create_dir_all(certs_dir)
        .map_err(|err| format!("failed to create '{}': {err}", certs_dir.display()))?;
    let ca_cert_path = certs_dir.join("ca.crt");
    let ca_key_path = certs_dir.join("ca.key");
    let server_cert_path = certs_dir.join("server.crt");
    let server_key_path = certs_dir.join("server.key");
    let sans_marker_path = certs_dir.join("server.sans");

    let (ca_cert_pem, ca_key_pem) = if ca_cert_path.is_file() && ca_key_path.is_file() {
        (
            fs::read_to_string(&ca_cert_path)
                .map_err(|err| format!("failed to read '{}': {err}", ca_cert_path.display()))?,
            fs::read_to_string(&ca_key_path)
                .map_err(|err| format!("failed to read '{}': {err}", ca_key_path.display()))?,
        )
    } else {
        let (cert, key) = generate_ca()?;
        write_file_mode(&ca_cert_path, cert.as_bytes(), 0o644)?;
        write_file_mode(&ca_key_path, key.as_bytes(), 0o600)?;
        (cert, key)
    };

    let sans = collect_sans(external_url);
    let sans_marker = sans.join("\n");
    let existing_marker = fs::read_to_string(&sans_marker_path).unwrap_or_default();
    if !server_cert_path.is_file()
        || !server_key_path.is_file()
        || existing_marker.trim() != sans_marker
        || lacks_authority_key_id(&server_cert_path, &ca_cert_pem)
    {
        let saved_key = fs::read_to_string(&server_key_path).ok();
        let leaf_key = match saved_key.and_then(|pem| KeyPair::from_pem(&pem).ok()) {
            Some(key) => key,
            None => {
                let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
                    .map_err(|err| format!("failed to generate server key: {err}"))?;
                write_file_mode(&server_key_path, key.serialize_pem().as_bytes(), 0o600)?;
                key
            }
        };
        let leaf_cert = sign_leaf(&leaf_params(&sans)?, &leaf_key, &ca_cert_pem, &ca_key_pem)?;
        // Under another name first, so a power cut leaves a whole certificate.
        let new_cert_path = certs_dir.join("server.crt.new");
        write_file_mode(&new_cert_path, leaf_cert.as_bytes(), 0o644)?;
        fs::rename(&new_cert_path, &server_cert_path)
            .map_err(|err| format!("failed to write '{}': {err}", server_cert_path.display()))?;
        write_file_mode(&sans_marker_path, sans_marker.as_bytes(), 0o600)?;
    }

    if let Some(share_dir) = ca_share_dir {
        write_file_mode(&share_dir.join("ca.crt"), ca_cert_pem.as_bytes(), 0o600)?;
    }

    let (mut certs, key) = load_pair(&server_cert_path, &server_key_path)?;
    // Sent along so an app can show the CA's fingerprint and ask to trust it.
    certs.extend(
        load_pem_certs(ca_cert_pem.as_bytes())
            .map_err(|err| format!("invalid cert '{}': {err}", ca_cert_path.display()))?,
    );
    Ok((certs, key))
}

#[cfg(test)]
mod tests {
    use rcgen::KeyIdMethod;
    use x509_parser::extensions::ParsedExtension;

    use super::*;

    const URL: Option<&str> = Some("https://192.0.2.10:8443");

    /// Issuer, key identifier of the issuer and public key of the server certificate.
    fn server_parts(certs: &Path) -> (Vec<u8>, Option<Vec<u8>>, Vec<u8>) {
        let pem = fs::read(certs.join("server.crt")).expect("server.crt");
        let der = load_pem_certs(&pem).expect("pem").remove(0);
        let (_, cert) = parse_x509_certificate(&der).expect("server certificate");
        let mut extensions = cert.extensions().iter();
        let key_id = extensions.find_map(|item| match item.parsed_extension() {
            ParsedExtension::AuthorityKeyIdentifier(id) => Some(id.key_identifier.as_ref()?.0),
            _ => None,
        });
        (
            cert.issuer().as_raw().to_vec(),
            key_id.map(<[u8]>::to_vec),
            cert.public_key().raw.to_vec(),
        )
    }

    /// Subject and key identifier of the CA, which must pass a strict check itself.
    fn ca_parts(certs: &Path) -> (Vec<u8>, Option<Vec<u8>>) {
        let pem = fs::read(certs.join("ca.crt")).expect("ca.crt");
        let der = load_pem_certs(&pem).expect("pem").remove(0);
        let (_, ca) = parse_x509_certificate(&der).expect("CA");
        let limits = ca.basic_constraints().expect("one").expect("constraints");
        assert!(limits.critical && limits.value.ca);
        let usage = ca.key_usage().expect("one").expect("key usage");
        assert!(usage.value.key_cert_sign());
        let mut extensions = ca.extensions().iter();
        let key_id = extensions.find_map(|item| match item.parsed_extension() {
            ParsedExtension::SubjectKeyIdentifier(id) => Some(id.0.to_vec()),
            _ => None,
        });
        assert!(key_id.is_some());
        (ca.subject().as_raw().to_vec(), key_id)
    }

    /// Risk: Python 3.13 and newer, and so Home Assistant, refuse the Hub's certificate. Or an
    /// update makes a new CA or key, and every client that trusts the old one is locked out.
    #[test]
    fn server_certificates_name_the_key_of_their_ca() {
        let dir = std::env::temp_dir().join(format!("lt-auto-certs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (fresh, old) = (dir.join("fresh"), dir.join("old"));
        ensure_auto_certs(&fresh, URL, None).expect("fresh");
        let (issuer, key_id, _) = server_parts(&fresh);
        assert_eq!((issuer, key_id), ca_parts(&fresh));

        // A folder of an older Hub, with a CA that has another name and kind of identifier.
        let mut ca = ca_cert_params();
        ca.distinguished_name
            .push(DnType::CommonName, "LabTether CA");
        ca.key_identifier_method = KeyIdMethod::Sha384;
        let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("CA key");
        let ca_pem = ca.self_signed(&ca_key).expect("CA").pem();
        let sans = collect_sans(URL);
        let mut params = leaf_params(&sans).expect("params");
        params.use_authority_key_identifier_extension = false;
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("key");
        let ca_key_pem = ca_key.serialize_pem();
        let leaf = sign_leaf(&params, &key, &ca_pem, &ca_key_pem).expect("sign");
        for (name, text) in [
            ("ca.crt", ca_pem),
            ("ca.key", ca_key_pem),
            ("server.crt", leaf),
            ("server.key", key.serialize_pem()),
            ("server.sans", sans.join("\n")),
        ] {
            write_file_mode(&old.join(name), text.as_bytes(), 0o600).expect(name);
        }
        let read = |name: &str| fs::read(old.join(name)).expect("file");
        let kept = ["ca.crt", "ca.key", "server.key"].map(read);
        let (_, no_key_id, public_key) = server_parts(&old);
        assert_eq!(no_key_id, None);

        ensure_auto_certs(&old, URL, None).expect("update");
        let (issuer, key_id, same_public_key) = server_parts(&old);
        assert_eq!((issuer, key_id), ca_parts(&old));
        assert_eq!(same_public_key, public_key);
        assert_eq!(["ca.crt", "ca.key", "server.key"].map(read), kept);
        let updated = read("server.crt");
        ensure_auto_certs(&old, URL, None).expect("next start");
        assert_eq!(read("server.crt"), updated, "made once");

        // The owner put a certificate from another CA there.
        let other_ca = fs::read_to_string(fresh.join("ca.crt")).expect("other CA");
        let other_key = fs::read_to_string(fresh.join("ca.key")).expect("other CA key");
        let own = sign_leaf(&params, &key, &other_ca, &other_key).expect("sign");
        fs::write(old.join("server.crt"), &own).expect("own certificate");
        ensure_auto_certs(&old, URL, None).expect("own");
        assert_eq!(read("server.crt"), own.as_bytes());
        let _ = fs::remove_dir_all(&dir);
    }
}
