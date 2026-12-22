//! The files of a release folder: names, the manifest made from them, signing and checking.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};

use crate::signing::ReleaseKey;
use crate::{
    AgentFile, AgentManifest, MANIFEST_NAME, MAX_MANIFEST_BYTES, SIGNATURE_NAME, SignatureFile,
    System, TrustedKeys, plain_version, verify,
};

const NAME_PREFIX: &str = "labtether-agent-rs";

/// `labtether-agent-rs-3.0.1-linux-amd64`, with `.exe` for Windows.
pub fn program_name(version: &str, system: System, arch: &str) -> String {
    let version = plain_version(version);
    let (system, end) = match system {
        System::Linux => ("linux", ""),
        System::MacOs => ("macos", ""),
        System::Windows => ("windows", ".exe"),
    };
    format!("{NAME_PREFIX}-{version}-{system}-{arch}{end}")
}

fn system_and_arch(name: &str, version: &str) -> Option<(System, String)> {
    let start = format!("{NAME_PREFIX}-{}-", plain_version(version));
    let rest = name.strip_prefix(&start)?;
    let rest = rest.strip_suffix(".exe").unwrap_or(rest);
    let (system, arch) = rest.split_once('-')?;
    let system = System::parse(system)?;
    (program_name(version, system, arch) == name).then(|| (system, arch.to_owned()))
}

/// Lists the agent programs of `version` in `folder`. Other files are not touched.
pub fn make_manifest(folder: &Path, version: &str) -> Result<AgentManifest, String> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).map_err(|err| at(folder, &err))? {
        let entry = entry.map_err(|err| at(folder, &err))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if let Some((system, arch)) = system_and_arch(&name, version) {
            let (size, sha256) = measure(&entry.path())?;
            files.push(AgentFile {
                system,
                arch,
                name,
                size,
                sha256,
            });
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    AgentManifest::new(version, files).map_err(|err| err.to_string())
}

fn measure(path: &Path) -> Result<(u64, String), String> {
    let kind = fs::symlink_metadata(path).map_err(|err| at(path, &err))?;
    if !kind.is_file() {
        return Err(format!("{} is not a regular file.", path.display()));
    }
    let mut file = File::open(path).map_err(|err| at(path, &err))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut size = 0;
    loop {
        let read = file.read(&mut buffer).map_err(|err| at(path, &err))?;
        if read == 0 {
            return Ok((size, HEXLOWER.encode(&hash.finalize())));
        }
        hash.update(&buffer[..read]);
        size += read as u64;
    }
}

/// Signs the manifest in `folder` with each of `keys`, after checking that it describes the
/// programs beside it, that agents trust the keys, and that every program trusts them too.
pub fn sign_folder(
    folder: &Path,
    version: &str,
    keys: &[ReleaseKey],
    trusted: &TrustedKeys,
) -> Result<SignatureFile, String> {
    if keys.is_empty() {
        return Err("No private key was given.".to_owned());
    }
    let bytes = checked_manifest(folder, version)?;
    let programs = make_manifest(folder, version)?;
    let mut file = SignatureFile::default();
    for key in keys {
        let id = key.public().id();
        if !trusted.iter().any(|known| known == key.public()) {
            return Err(format!("Key {id} is not in trusted-keys.txt."));
        }
        for program in programs.files() {
            let content = fs::read(folder.join(&program.name)).map_err(|err| at(folder, &err))?;
            if !contains(&content, key.public().line().as_bytes()) {
                return Err(format!("{} was built without key {id}.", program.name));
            }
        }
        file.signatures.push(key.sign(&bytes)?);
    }
    Ok(file)
}

/// Checks the signature in `folder` and every program that the manifest lists.
pub fn check_folder(folder: &Path, version: &str, trusted: &TrustedKeys) -> Result<String, String> {
    let bytes = checked_manifest(folder, version)?;
    let path = folder.join(SIGNATURE_NAME);
    let signature = fs::read(&path).map_err(|err| at(&path, &err))?;
    let release = verify(&bytes, &signature, trusted).map_err(|err| err.to_string())?;
    Ok(release.key_id)
}

/// The manifest's bytes, when they are what [`make_manifest`] makes from the programs now.
fn checked_manifest(folder: &Path, version: &str) -> Result<Vec<u8>, String> {
    let path = folder.join(MANIFEST_NAME);
    let bytes = fs::read(&path).map_err(|err| at(&path, &err))?;
    if bytes.len() > MAX_MANIFEST_BYTES || bytes != make_manifest(folder, version)?.to_json() {
        return Err(format!(
            "{MANIFEST_NAME} does not describe the programs of {version} beside it."
        ));
    }
    Ok(bytes)
}

fn contains(content: &[u8], wanted: &[u8]) -> bool {
    content
        .windows(wanted.len())
        .any(|window| window[0] == wanted[0] && window == wanted)
}

fn at(path: &Path, err: &std::io::Error) -> String {
    format!("{}: {err}", path.display())
}
