//! The certificates the Hub makes for itself with `LABTETHER_TLS_MODE=auto`.
//!
//! An ECDSA P-256 CA and a server certificate under `${LABTETHER_DATA_DIR:-/data}/certs`.
//! The server certificate is made again when `LABTETHER_EXTERNAL_URL` changes and before it
//! runs out, also while the Hub runs. `ca.crt` is copied into `LABTETHER_CA_SHARE_DIR` with
//! mode `0600`.

use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use labtether_pq_crypto::{ServerIdentity, load_pem_certs};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, SanType, date_time_ymd,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use url::Url;
use x509_parser::certificate::X509Certificate;
use x509_parser::oid_registry::OID_X509_EXT_AUTHORITY_KEY_IDENTIFIER;
use x509_parser::parse_x509_certificate;

use crate::env_bootstrap::load_pair;

const DAY: i64 = 24 * 60 * 60;
/// Apple systems refuse a server certificate that starts after June 2019 and is valid for more
/// than 825 days.
const LONGEST: i64 = 825 * DAY;
const VALID_FOR: i64 = 820 * DAY;
const RENEW_BEFORE_END: i64 = 365 * DAY;
/// 2026-12-01, when this rule was written. A clock before it is not set yet, as on a board
/// without a battery that has not reached a time server.
const CLOCK_FLOOR: i64 = 1_796_083_200;
const CHECK_EVERY: Duration = Duration::from_secs(60);
const RETRY_AFTER: Duration = Duration::from_secs(60 * 60);

/// The clock of this machine in seconds since 1970.
pub fn system_clock() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |time| time.as_secs().cast_signed())
}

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

fn leaf_params(sans: &[String], clock: i64) -> Result<CertificateParams, String> {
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
    // A day in the past, for clients with a clock that is behind.
    let start = clock.max(CLOCK_FLOOR) - DAY;
    params.not_before = date_time_ymd(1970, 1, 1) + Duration::from_secs(start.cast_unsigned());
    params.not_after = params.not_before + Duration::from_secs(VALID_FOR.cast_unsigned());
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

/// Whether the Hub must sign this certificate again. One that another CA signed is not the
/// Hub's to replace, so the answer is no.
fn must_sign_again(
    leaf: &CertificateDer<'_>,
    ca: &CertificateDer<'_>,
    names_changed: bool,
    clock: i64,
) -> bool {
    let (Ok((_, leaf)), Ok((_, ca))) = (parse_x509_certificate(leaf), parse_x509_certificate(ca))
    else {
        return false;
    };
    leaf.issuer().as_raw() == ca.subject().as_raw()
        && leaf.verify_signature(Some(ca.public_key())).is_ok()
        && (names_changed || is_outdated(&leaf, clock))
}

/// Hubs up to v3.0.0-alpha.1 did not name the CA's key and made the certificate valid from
/// 1975 to 4096. Apple systems accept that only because it starts before July 2019.
///
/// A certificate from the future was made while the clock was ahead. Making it again lets
/// clients in as soon as the clock is right. While the clock is not set, a certificate that
/// starts later than the clock is fine and stays.
fn is_outdated(leaf: &X509Certificate<'_>, clock: i64) -> bool {
    let start = leaf.validity().not_before.timestamp();
    let end = leaf.validity().not_after.timestamp();
    let mut extensions = leaf.extensions().iter();
    !extensions.any(|item| item.oid == OID_X509_EXT_AUTHORITY_KEY_IDENTIFIER)
        || end - start > LONGEST
        || end - clock.max(CLOCK_FLOOR) < RENEW_BEFORE_END
        || (clock >= CLOCK_FLOOR && start > clock)
}

fn read_text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|err| format!("failed to read '{}': {err}", path.display()))
}

/// Where the Hub keeps its own certificates, and what it needs to make them.
pub struct AutoCerts {
    pub dir: PathBuf,
    pub external_url: Option<String>,
    pub ca_share_dir: Option<PathBuf>,
}

impl AutoCerts {
    pub fn ca_path(&self) -> PathBuf {
        self.dir.join("ca.crt")
    }

    /// Loads the CA and the server certificate of the Hub, and makes what is missing. The CA
    /// and the server's key stay the same for good, because clients trust or pin them.
    pub fn load(
        &self,
        clock: i64,
    ) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
        fs::create_dir_all(&self.dir)
            .map_err(|err| format!("failed to create '{}': {err}", self.dir.display()))?;
        let ca_cert_path = self.ca_path();
        let ca_key_path = self.dir.join("ca.key");
        let server_cert_path = self.dir.join("server.crt");
        let server_key_path = self.dir.join("server.key");
        let sans_marker_path = self.dir.join("server.sans");

        let (ca_cert_pem, ca_key_pem) = if ca_cert_path.is_file() && ca_key_path.is_file() {
            (read_text(&ca_cert_path)?, read_text(&ca_key_path)?)
        } else {
            let (cert, key) = generate_ca()?;
            write_file_mode(&ca_cert_path, cert.as_bytes(), 0o644)?;
            write_file_mode(&ca_key_path, key.as_bytes(), 0o600)?;
            (cert, key)
        };
        let ca_certs = load_pem_certs(ca_cert_pem.as_bytes())
            .map_err(|err| format!("invalid cert '{}': {err}", ca_cert_path.display()))?;

        let sans = collect_sans(self.external_url.as_deref());
        let sans_marker = sans.join("\n");
        let names_changed = !server_key_path.is_file()
            || fs::read_to_string(&sans_marker_path)
                .unwrap_or_default()
                .trim()
                != sans_marker;
        let is_new = !server_cert_path.is_file();
        let sign = is_new || {
            let pem = fs::read(&server_cert_path).unwrap_or_default();
            let chain = load_pem_certs(&pem).unwrap_or_default();
            chain
                .first()
                .is_some_and(|leaf| must_sign_again(leaf, &ca_certs[0], names_changed, clock))
        };
        if sign {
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
            let params = leaf_params(&sans, clock)?;
            let leaf_cert = sign_leaf(&params, &leaf_key, &ca_cert_pem, &ca_key_pem)?;
            // Under another name first, so a power cut leaves a whole certificate.
            let new_cert_path = self.dir.join("server.crt.new");
            write_file_mode(&new_cert_path, leaf_cert.as_bytes(), 0o644)?;
            fs::rename(&new_cert_path, &server_cert_path).map_err(|err| {
                format!("failed to write '{}': {err}", server_cert_path.display())
            })?;
            write_file_mode(&sans_marker_path, sans_marker.as_bytes(), 0o600)?;
            if !is_new {
                let end = params.not_after.date();
                eprintln!("labtether-hub: renewed the server certificate, valid until {end}");
            }
        }

        if let Some(share_dir) = &self.ca_share_dir {
            write_file_mode(&share_dir.join("ca.crt"), ca_cert_pem.as_bytes(), 0o600)?;
        }

        let (mut certs, key) = load_pair(&server_cert_path, &server_key_path)?;
        // Sent along so an app can show the CA's fingerprint and ask to trust it.
        certs.extend(ca_certs);
        Ok((certs, key))
    }

    /// Renews the certificate of the running Hub before it runs out. New connections get the
    /// new one, and open connections stay open.
    pub async fn keep_fresh(self, identity: Arc<ServerIdentity>) {
        loop {
            tokio::time::sleep(CHECK_EVERY).await;
            if let Err(err) = self.renew_if_due(&identity, system_clock()) {
                eprintln!("labtether-hub: could not renew the server certificate: {err}");
                tokio::time::sleep(RETRY_AFTER).await;
            }
        }
    }

    fn renew_if_due(&self, identity: &ServerIdentity, clock: i64) -> Result<(), String> {
        let chain = identity.certs();
        let is_due = chain.split_first().is_some_and(|(leaf, issuers)| {
            let mut issuers = issuers.iter();
            issuers.any(|ca| must_sign_again(leaf, ca, false, clock))
        });
        if !is_due {
            return Ok(());
        }
        let (certs, key) = self.load(clock)?;
        identity.replace(certs, key).map_err(|err| err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use rcgen::KeyIdMethod;
    use x509_parser::extensions::ParsedExtension;

    use super::*;

    const NOW: i64 = CLOCK_FLOOR + 100 * DAY;

    fn auto_certs(dir: &Path) -> AutoCerts {
        AutoCerts {
            dir: dir.to_owned(),
            external_url: Some("https://192.0.2.10:8443".to_owned()),
            ca_share_dir: None,
        }
    }

    /// First and last second of a certificate, in days from `NOW`.
    fn valid_days(der: &CertificateDer<'_>) -> (i64, i64) {
        let (_, cert) = parse_x509_certificate(der).expect("certificate");
        let valid = cert.validity();
        let [start, end] = [valid.not_before, valid.not_after].map(|time| time.timestamp() - NOW);
        (start / DAY, end / DAY)
    }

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

    /// Risk: Python 3.13 and newer, and so Home Assistant, refuse the Hub's certificate, or
    /// Safari and iOS do because it is valid for too long. Or an update makes a new CA or key, and every client that trusts the old
    /// one is locked out.
    #[test]
    fn clients_accept_the_server_certificate_and_keep_their_trust() {
        let dir = std::env::temp_dir().join(format!("lt-auto-certs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (fresh, old) = (auto_certs(&dir.join("fresh")), auto_certs(&dir.join("old")));
        let (chain, _) = fresh.load(NOW).expect("fresh");
        let (issuer, key_id, _) = server_parts(&fresh.dir);
        assert_eq!((issuer, key_id), ca_parts(&fresh.dir));
        assert_eq!(valid_days(&chain[0]), (-1, 819));

        // A folder of an older Hub, with a CA that has another name and kind of identifier.
        let mut ca = ca_cert_params();
        ca.distinguished_name
            .push(DnType::CommonName, "LabTether CA");
        ca.key_identifier_method = KeyIdMethod::Sha384;
        let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("CA key");
        let ca_pem = ca.self_signed(&ca_key).expect("CA").pem();
        let sans = collect_sans(old.external_url.as_deref());
        let mut params = leaf_params(&sans, NOW).expect("params");
        params.not_before = ca.not_before;
        params.not_after = ca.not_after;
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("key");
        let ca_key_pem = ca_key.serialize_pem();
        let too_long = sign_leaf(&params, &key, &ca_pem, &ca_key_pem).expect("sign");
        for (name, text) in [
            ("ca.crt", &ca_pem),
            ("ca.key", &ca_key_pem),
            ("server.crt", &too_long),
            ("server.key", &key.serialize_pem()),
            ("server.sans", &sans.join("\n")),
        ] {
            write_file_mode(&old.dir.join(name), text.as_bytes(), 0o600).expect(name);
        }
        let read = |name: &str| fs::read(old.dir.join(name)).expect("file");
        let kept = ["ca.crt", "ca.key", "server.key"].map(read);
        let (_, _, public_key) = server_parts(&old.dir);

        let (chain, _) = old.load(NOW).expect("update");
        assert_eq!(valid_days(&chain[0]), (-1, 819));
        let updated = read("server.crt");
        old.load(NOW).expect("next start");
        assert_eq!(read("server.crt"), updated, "made once");

        let mut params = leaf_params(&sans, NOW).expect("params");
        params.use_authority_key_identifier_extension = false;
        let no_key_id = sign_leaf(&params, &key, &ca_pem, &ca_key_pem).expect("sign");
        fs::write(old.dir.join("server.crt"), &no_key_id).expect("no key identifier");
        let (chain, server_key) = old.load(NOW).expect("update");
        let (issuer, key_id, _) = server_parts(&old.dir);
        assert_eq!((issuer, key_id), ca_parts(&old.dir));

        // The Hub keeps running, and its clock is wrong for a while.
        let identity = ServerIdentity::new(chain, server_key).expect("identity");
        for (what, clock, want) in [
            ("a year and a day left", NOW + 453 * DAY, (-1, 819)),
            ("less than a year left", NOW + 455 * DAY, (454, 1274)),
            ("years ahead", NOW + 9000 * DAY, (8999, 9819)),
            ("right again", NOW + 456 * DAY, (455, 1275)),
            ("not set", 0, (455, 1275)),
        ] {
            old.renew_if_due(&identity, clock).expect(what);
            assert_eq!(valid_days(&identity.certs()[0]), want, "{what}");
        }
        let (_, _, same_public_key) = server_parts(&old.dir);
        assert_eq!(same_public_key, public_key);
        assert_eq!(["ca.crt", "ca.key", "server.key"].map(read), kept);

        // The owner put a certificate from another CA there. It stays, whatever it lacks.
        let [other_ca, other_key] = ["ca.crt", "ca.key"].map(|name| fresh.dir.join(name));
        let [other_ca, other_key] = [other_ca, other_key].map(|path| read_text(&path));
        let (other_ca, other_key) = (other_ca.expect("CA"), other_key.expect("CA key"));
        let own = sign_leaf(&params, &key, &other_ca, &other_key).expect("sign");
        fs::write(old.dir.join("server.crt"), &own).expect("own certificate");
        fs::write(old.dir.join("server.sans"), "localhost").expect("other names");
        old.load(NOW + 9000 * DAY).expect("own");
        assert_eq!(read("server.crt"), own.as_bytes());
        let _ = fs::remove_dir_all(&dir);
    }
}
