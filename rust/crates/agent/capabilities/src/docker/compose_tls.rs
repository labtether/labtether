//! Temporary verified-root PEM bundle for HTTPS Docker Compose CLI runs.
//! Ported from Go's `internal/agentcore/docker/compose_tls.go`.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;

use data_encoding::BASE64;
use labtether_agent_core::fsutil;
use sha2::{Digest, Sha256};

use super::engine::block_on_once;
use super::transport::EngineEndpoint;

const MAX_ROOT_CHAINS: usize = 16;
const MAX_ROOT_CERT_BYTES: usize = 48 * 1024;
const MAX_TOTAL_PEM_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    dev: u64,
    ino: u64,
}

impl FileIdentity {
    fn from_meta(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            Self {
                dev: meta.dev(),
                ino: meta.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                dev: 0,
                ino: meta.len(),
            }
        }
    }
}

/// Ephemeral CA bundle written into a private `0700` temp directory for one
/// HTTPS `docker compose` execution. Cleanup checks `(dev, ino)` identity and
/// never deletes recursively.
pub(crate) struct ComposeTlsMaterial {
    dir: PathBuf,
    file: PathBuf,
    dir_id: FileIdentity,
    file_id: FileIdentity,
    file_gone: bool,
    dir_gone: bool,
}

impl ComposeTlsMaterial {
    /// Probes `endpoint` over a fresh verified TLS connection and writes its
    /// verified root CA anchors to a private temporary `ca.pem` file.
    pub fn prepare(endpoint: &EngineEndpoint) -> Result<Self, String> {
        let roots = block_on_once(endpoint.probe_https_tls_roots())??;
        let pem_bytes = encode_verified_roots(&roots)?;
        Self::from_pem(&pem_bytes)
    }

    pub fn from_pem(certificates: &[u8]) -> Result<Self, String> {
        let dir = fsutil::create_temp_dir(&std::env::temp_dir(), "labtether-compose-ca-")
            .map_err(|_| "could not create private Compose TLS trust directory".to_owned())?;
        let dir_meta = fs::symlink_metadata(&dir)
            .map_err(|_| "could not capture Compose TLS trust directory".to_owned())?;
        let dir_id = FileIdentity::from_meta(&dir_meta);
        let file_path = dir.join("ca.pem");

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let opened = opts.open(&file_path);
        let mut file = match opened {
            Ok(f) => f,
            Err(_) => {
                let _ = fs::remove_dir(&dir);
                return Err("could not create Compose TLS trust file".to_owned());
            }
        };
        if file.write_all(certificates).is_err() || file.sync_all().is_err() {
            drop(file);
            let _ = fs::remove_file(&file_path);
            let _ = fs::remove_dir(&dir);
            return Err("could not write Compose TLS trust file".to_owned());
        }
        let file_meta = match file.metadata() {
            Ok(m) => m,
            Err(_) => {
                drop(file);
                let _ = fs::remove_file(&file_path);
                let _ = fs::remove_dir(&dir);
                return Err("could not write Compose TLS trust file".to_owned());
            }
        };
        let file_id = FileIdentity::from_meta(&file_meta);
        Ok(Self {
            dir,
            file: file_path,
            dir_id,
            file_id,
            file_gone: false,
            dir_gone: false,
        })
    }

    pub fn flags(&self) -> Vec<String> {
        vec![
            "--tlsverify=true".to_owned(),
            format!("--tlscacert={}", self.file.display()),
            "--tlscert=".to_owned(),
            "--tlskey=".to_owned(),
        ]
    }

    /// Verifies inode/device identity of both `ca.pem` and its temp directory
    /// before removing them one by one.
    pub fn close(&mut self) -> Result<(), String> {
        if self.dir_gone {
            return Ok(());
        }
        let dir_meta = fs::symlink_metadata(&self.dir)
            .map_err(|_| "Compose TLS trust directory identity changed".to_owned())?;
        if !dir_meta.file_type().is_dir() || FileIdentity::from_meta(&dir_meta) != self.dir_id {
            return Err("Compose TLS trust directory identity changed".to_owned());
        }
        if !self.file_gone {
            let file_meta = fs::symlink_metadata(&self.file)
                .map_err(|_| "Compose TLS trust file identity changed".to_owned())?;
            if !file_meta.file_type().is_file()
                || FileIdentity::from_meta(&file_meta) != self.file_id
            {
                return Err("Compose TLS trust file identity changed".to_owned());
            }
            fs::remove_file(&self.file).map_err(|e| e.to_string())?;
            self.file_gone = true;
        }
        fs::remove_dir(&self.dir).map_err(|e| e.to_string())?;
        self.dir_gone = true;
        Ok(())
    }
}

impl Drop for ComposeTlsMaterial {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

pub(crate) fn encode_verified_roots(roots: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    if roots.len() > MAX_ROOT_CHAINS {
        return Err("HTTPS Compose verified chain count exceeded its limit".to_owned());
    }
    let mut seen: HashSet<[u8; 32]> = HashSet::new();
    let mut out = Vec::new();
    for der in roots {
        if der.len() > MAX_ROOT_CERT_BYTES {
            return Err("HTTPS Compose verified root exceeded its limit".to_owned());
        }
        let digest: [u8; 32] = Sha256::digest(der).into();
        if !seen.insert(digest) {
            continue;
        }
        encode_pem_cert(der, &mut out);
        if out.len() > MAX_TOTAL_PEM_BYTES {
            return Err("HTTPS Compose verified trust roots exceeded their limit".to_owned());
        }
    }
    if out.is_empty() {
        return Err("HTTPS Compose has no verified trust roots".to_owned());
    }
    Ok(out)
}

fn encode_pem_cert(der: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(b"-----BEGIN CERTIFICATE-----\n");
    let b64 = BASE64.encode(der);
    for chunk in b64.as_bytes().chunks(64) {
        out.extend_from_slice(chunk);
        out.push(b'\n');
    }
    out.extend_from_slice(b"-----END CERTIFICATE-----\n");
}
