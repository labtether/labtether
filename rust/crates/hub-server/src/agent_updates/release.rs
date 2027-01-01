//! The signed agent release that belongs to this Hub: fetched once, checked, and kept in the
//! Hub's data folder for the devices.
//!
//! The Hub checks the signature so that it offers nothing the devices would refuse. The devices
//! check it again with the keys in their own program.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::Duration;

use data_encoding::HEXLOWER;
use http::{StatusCode, Uri, header};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use labtether_client_core::agent_updates::AgentRelease;
use labtether_hub_db::unix_now;
use labtether_release_trust::{
    AgentFile, Kind, MANIFEST_NAME, MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES, SIGNATURE_NAME,
    SignedRelease, System, TrustError, TrustedKeys, parse_version, plain_version, verify,
};
use sha2::{Digest, Sha256};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::http_util::{PqHttpClient, build_pq_https_client};

const ANSWER_WITHIN: Duration = Duration::from_secs(30);
/// A download that gives nothing for this long has stopped.
const STALL: Duration = Duration::from_secs(30);
const PROGRAM_WITHIN: Duration = Duration::from_secs(20 * 60);
const MAX_REDIRECTS: usize = 5;
const NO_KEY: &str = "This Hub was built without the LabTether release key, so it cannot check \
                      agent releases.";

/// Where releases come from and where the Hub keeps them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseSource {
    /// The address of the folder that holds the release files, without a final slash.
    pub address: String,
    pub folder: PathBuf,
    /// The certificate authority for a private release server.
    pub ca_pem: Option<String>,
}

impl ReleaseSource {
    /// The release of this Hub's own version, kept in `data_folder`. `address` replaces the
    /// public one. It may be plain `http`, because the signature decides and not the address.
    pub fn new(data_folder: &Path, address: Option<String>, ca_pem: Option<String>) -> Self {
        let public = || {
            let version = plain_version(crate::VERSION);
            format!("https://github.com/labtether/labtether/releases/download/v{version}")
        };
        Self {
            address: address.map_or_else(public, |text| text.trim_end_matches('/').to_owned()),
            folder: data_folder.join("agent-release"),
            ca_pem,
        }
    }
}

#[derive(Default)]
struct State {
    release: Option<Arc<SignedRelease>>,
    checking: bool,
    problem: Option<String>,
    checked_unix: Option<i64>,
}

struct Inner {
    version: String,
    keys: Result<TrustedKeys, TrustError>,
    source: OnceLock<ReleaseSource>,
    state: RwLock<State>,
    /// One download at a time, so that many devices cause only one.
    loading: Mutex<()>,
}

/// Shared by the routes, the updates and the check that runs in the background.
#[derive(Clone)]
pub struct ReleaseStore(Arc<Inner>);

impl ReleaseStore {
    pub fn new(version: &str, keys: Result<TrustedKeys, TrustError>) -> Self {
        Self(Arc::new(Inner {
            version: plain_version(version).to_owned(),
            keys,
            source: OnceLock::new(),
            state: RwLock::default(),
            loading: Mutex::default(),
        }))
    }

    /// Without this the Hub never looks for a release.
    pub fn set_source(&self, source: ReleaseSource) {
        // Set once, by the program at its start.
        let _ = self.0.source.set(source);
    }

    /// Whether a look for a release can have a result at all.
    pub fn can_look(&self) -> bool {
        self.0.keys.is_ok() && self.0.source.get().is_some()
    }

    pub fn version(&self) -> &str {
        &self.0.version
    }

    pub fn ready(&self) -> Option<Arc<SignedRelease>> {
        self.read(|state| state.release.clone())
    }

    pub fn describe(&self) -> AgentRelease {
        let no_key = self.0.keys.as_ref().err().map(|err| match err {
            TrustError::NoKey => NO_KEY.to_owned(),
            other => other.to_string(),
        });
        self.read(|state| AgentRelease {
            version: self.0.version.clone(),
            ready: state.release.is_some(),
            checking: state.checking,
            can_check: self.can_look(),
            problem: no_key.or_else(|| state.problem.clone()),
            checked_unix: state.checked_unix,
        })
    }

    /// Gets the signed list of this version, from the Hub's folder or from the source.
    pub async fn check(&self) -> Result<Arc<SignedRelease>, String> {
        let _one = self.0.loading.lock().await;
        if let Some(release) = self.ready() {
            return Ok(release);
        }
        self.write(|state| state.checking = true);
        let found = self.find().await.map(Arc::new);
        self.write(|state| {
            state.checking = false;
            state.checked_unix = Some(unix_now());
            state.problem = found.as_ref().err().cloned();
            state.release = found.as_ref().ok().cloned();
        });
        found
    }

    async fn find(&self) -> Result<SignedRelease, String> {
        let keys = self.0.keys.as_ref().map_err(|err| match err {
            // No request is sent for something that could not be used.
            TrustError::NoKey => NO_KEY.to_owned(),
            other => other.to_string(),
        })?;
        let (source, folder) = self.source()?;
        let paths = [folder.join(MANIFEST_NAME), folder.join(SIGNATURE_NAME)];
        if let (Ok(manifest), Ok(signature)) =
            (fs::read(&paths[0]).await, fs::read(&paths[1]).await)
            && let Ok(release) = self.accept(&manifest, &signature, keys)
        {
            return Ok(release);
        }
        let web = Web::new(source)?;
        let manifest = web.whole(MANIFEST_NAME, MAX_MANIFEST_BYTES).await?;
        let signature = web.whole(SIGNATURE_NAME, MAX_SIGNATURE_BYTES).await?;
        let release = self.accept(&manifest, &signature, keys)?;
        remove_other_versions(&source.folder, &self.0.version).await;
        let saved = async {
            fs::create_dir_all(&folder).await?;
            fs::write(&paths[0], &manifest).await?;
            fs::write(&paths[1], &signature).await
        };
        saved.await.map_err(|err| cannot_write(&folder, &err))?;
        Ok(release)
    }

    fn accept(
        &self,
        manifest: &[u8],
        signature: &[u8],
        keys: &TrustedKeys,
    ) -> Result<SignedRelease, String> {
        let release = verify(manifest, signature, keys).map_err(|err| err.to_string())?;
        let version = release.manifest.version();
        if version == self.0.version {
            Ok(release)
        } else {
            Err(format!(
                "The release is for {version}, and this Hub is {}.",
                self.0.version
            ))
        }
    }

    /// Makes the programs for `system` ready to hand out. Which processor a device has is known
    /// only to the device, so there can be more than one.
    pub async fn prepare(&self, system: System) -> Result<(), String> {
        let release = self.check().await?;
        let files = release.manifest.files().iter();
        let files: Vec<_> = files.filter(|file| file.system == system).collect();
        // With the helpers for Remote View, which a device asks for when it has one.
        if !files.iter().any(|file| file.kind == Kind::Agent) {
            return Err(format!(
                "Release {} has no agent for {system}.",
                self.0.version
            ));
        }
        for file in files {
            self.program(file).await?;
        }
        Ok(())
    }

    /// The program called `name`, when the release lists it.
    pub async fn program_named(&self, name: &str) -> Result<Option<(PathBuf, u64)>, String> {
        let Some(release) = self.ready() else {
            return Ok(None);
        };
        let file = release.manifest.files().iter().find(|f| f.name == name);
        match file {
            Some(file) => Ok(Some((self.program(file).await?, file.size))),
            None => Ok(None),
        }
    }

    /// Returns where the checked program is, and downloads it first when it is not there.
    async fn program(&self, file: &AgentFile) -> Result<PathBuf, String> {
        let _one = self.0.loading.lock().await;
        let (source, folder) = self.source()?;
        let path = folder.join(&file.name);
        if is_the_signed_one(&path, file).await {
            return Ok(path);
        }
        let part = folder.join(format!("{}.part", file.name));
        let written = async {
            let failed = |err: std::io::Error| cannot_write(&folder, &err);
            fs::create_dir_all(&folder).await.map_err(failed)?;
            Web::new(source)?.save(file, &part, &folder).await?;
            fs::rename(&part, &path).await.map_err(failed)
        };
        let written = timeout(PROGRAM_WITHIN, written).await;
        let written = written.unwrap_or_else(|_| Err("The download took too long.".to_owned()));
        if written.is_err() {
            let _ = fs::remove_file(&part).await;
        }
        written.map(|()| path)
    }

    fn source(&self) -> Result<(&ReleaseSource, PathBuf), String> {
        let source = self.0.source.get();
        let source = source.ok_or("This Hub does not look for agent releases.")?;
        Ok((source, source.folder.join(&self.0.version)))
    }

    fn read<T>(&self, look: impl FnOnce(&State) -> T) -> T {
        look(&self.0.state.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn write(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.0.state.write().unwrap_or_else(PoisonError::into_inner));
    }
}

fn cannot_write(folder: &Path, err: &std::io::Error) -> String {
    format!("The Hub cannot write to {}: {err}.", folder.display())
}

/// Only folders that are named like a version were made by the Hub.
async fn remove_other_versions(folder: &Path, keep: &str) {
    let Ok(mut entries) = fs::read_dir(folder).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let old = name
            .to_str()
            .is_some_and(|name| name != keep && parse_version(name).is_some());
        let is_folder = entry.file_type().await.is_ok_and(|kind| kind.is_dir());
        if old && is_folder {
            let _ = fs::remove_dir_all(entry.path()).await;
        }
    }
}

async fn is_the_signed_one(path: &Path, file: &AgentFile) -> bool {
    let right_size = fs::metadata(path)
        .await
        .is_ok_and(|found| found.is_file() && found.len() == file.size);
    if !right_size {
        return false;
    }
    let Ok(mut content) = fs::File::open(path).await else {
        return false;
    };
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 256 * 1024];
    loop {
        match content.read(&mut buffer).await {
            Ok(0) => return HEXLOWER.encode(&hash.finalize()) == file.sha256,
            Ok(read) => hash.update(&buffer[..read]),
            Err(_) => return false,
        }
    }
}

/// The server that has the release.
struct Web<'a> {
    http: PqHttpClient,
    source: &'a ReleaseSource,
}

impl<'a> Web<'a> {
    fn new(source: &'a ReleaseSource) -> Result<Self, String> {
        let plain = source.address.starts_with("http://");
        // Not strict: a public server may not have the post-quantum key exchange yet. The files
        // are public, and their signature is what counts.
        let http = build_pq_https_client(false, plain, source.ca_pem.as_deref())
            .map_err(|_| "The Hub could not set up a secure connection.".to_owned())?;
        Ok(Self { http, source })
    }

    async fn open(&self, name: &str) -> Result<Incoming, String> {
        let mut address = format!("{}/{name}", self.source.address);
        for _ in 0..=MAX_REDIRECTS {
            let uri: Uri = address
                .parse()
                .map_err(|_| "The address of the releases is not valid.".to_owned())?;
            let host = uri.host().unwrap_or("the release server").to_owned();
            let request = http::Request::get(uri)
                .header(header::USER_AGENT, "labtether-hub")
                .body(Full::<Bytes>::default())
                .map_err(|_| "The address of the releases is not valid.".to_owned())?;
            let answer = timeout(ANSWER_WITHIN, self.http.request(request)).await;
            let Ok(Ok(answer)) = answer else {
                return Err(format!("No answer from {host}."));
            };
            let status = answer.status();
            if status.is_redirection() {
                let next = answer.headers().get(header::LOCATION);
                let next = next.and_then(|value| value.to_str().ok());
                // Only full addresses: that is what release servers send.
                address = next
                    .filter(|next| next.contains("://"))
                    .ok_or_else(|| format!("{host} gave no usable answer."))?
                    .to_owned();
                continue;
            }
            return match status {
                StatusCode::OK => Ok(answer.into_body()),
                StatusCode::NOT_FOUND => Err(format!(
                    "{host} has no agent release for {}.",
                    plain_version(crate::VERSION)
                )),
                _ => Err(format!("{host} did not hand out the release.")),
            };
        }
        Err("The release server sent the Hub in a circle.".to_owned())
    }

    async fn whole(&self, name: &str, limit: usize) -> Result<Vec<u8>, String> {
        let mut body = self.open(name).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = next(&mut body).await? {
            if bytes.len() + chunk.len() > limit {
                return Err(format!("{name} is too long."));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    /// Writes the program to `part` and checks it against the signed list on the way.
    async fn save(&self, file: &AgentFile, part: &Path, folder: &Path) -> Result<(), String> {
        let failed = |err: std::io::Error| cannot_write(folder, &err);
        let mut body = self.open(&file.name).await?;
        let mut out = fs::File::create(part).await.map_err(failed)?;
        let mut hash = Sha256::new();
        let mut size = 0_u64;
        while let Some(chunk) = next(&mut body).await? {
            size += chunk.len() as u64;
            if size > file.size {
                break;
            }
            hash.update(&chunk);
            out.write_all(&chunk).await.map_err(failed)?;
        }
        out.sync_all().await.map_err(failed)?;
        if size == file.size && HEXLOWER.encode(&hash.finalize()) == file.sha256 {
            Ok(())
        } else {
            Err(format!("{} is not the program that was signed.", file.name))
        }
    }
}

async fn next(body: &mut Incoming) -> Result<Option<Bytes>, String> {
    let broken = || "The connection broke while the Hub got the release.".to_owned();
    loop {
        match timeout(STALL, body.frame()).await {
            Ok(None) => return Ok(None),
            Ok(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data() {
                    return Ok(Some(data));
                }
            }
            Ok(Some(Err(_))) | Err(_) => return Err(broken()),
        }
    }
}
