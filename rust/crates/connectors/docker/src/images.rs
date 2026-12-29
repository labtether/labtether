//! Images: which ones are there, a newer one from the registry, and removal.

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use data_encoding::BASE64;
use http::Method;
use http::header::{HeaderName, HeaderValue};
use http_body_util::BodyExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::docker::DockerClient;
use crate::{ConnectorError, access, decode_list, format_error_message, open_with_headers};

const REGISTRY_AUTH_HEADER: HeaderName = HeaderName::from_static("x-registry-auth");
const DEFAULT_REGISTRY: &str = "index.docker.io";

/// Longest time for one image to arrive.
const PULL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// A pull that says nothing for this long has stopped.
const PULL_QUIET_TIMEOUT: Duration = Duration::from_secs(120);
/// Longest line of progress. Docker writes a few hundred bytes.
const MAX_PROGRESS_LINE: usize = 64 * 1024;
const MAX_REFERENCE: usize = 255;

/// The name of an image as a person writes it, such as `nginx`, `nginx:1.29` or
/// `ghcr.io/example/app@sha256:…`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageReference {
    repository: String,
    /// A tag, or a digest that starts with `sha256:`.
    version: String,
}

impl ImageReference {
    /// Without a tag, Docker's own `latest` is meant.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() || text.len() > MAX_REFERENCE {
            return None;
        }
        let (repository, version) = match text.split_once('@') {
            Some((name, digest)) => {
                let hex = digest.strip_prefix("sha256:")?;
                if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return None;
                }
                (split_tag(name).0, digest)
            }
            None => split_tag(text),
        };
        let is_part = |part: &str| {
            part.starts_with(|c: char| c.is_ascii_alphanumeric())
                && part.ends_with(|c: char| c.is_ascii_alphanumeric())
        };
        let (registry, path) = match repository.split_once('/') {
            Some((first, path)) if first.contains(['.', ':']) || first == "localhost" => {
                (Some(first), path)
            }
            _ => (None, repository),
        };
        let registry_ok = registry.is_none_or(|registry| {
            let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':');
            is_part(registry) && registry.chars().all(allowed)
        });
        let path_ok = path.split('/').all(is_part)
            && path.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-' | '/')
            });
        let version_ok = version.starts_with("sha256:")
            || (!version.is_empty()
                && version.len() <= 128
                && !version.starts_with(['.', '-'])
                && version
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')));
        (registry_ok && path_ok && version_ok).then(|| Self {
            repository: repository.to_owned(),
            version: version.to_owned(),
        })
    }

    /// It names one exact image, so there is never a newer one.
    pub fn is_pinned(&self) -> bool {
        self.version.starts_with("sha256:")
    }

    /// Normalized registry host for this image (`index.docker.io` when implicit).
    pub fn registry(&self) -> String {
        let host = match self.repository.split_once('/') {
            Some((first, _)) if first.contains(['.', ':']) || first == "localhost" => {
                first.to_ascii_lowercase()
            }
            _ => return DEFAULT_REGISTRY.to_owned(),
        };
        if matches!(host.as_str(), "docker.io" | "registry-1.docker.io") {
            DEFAULT_REGISTRY.to_owned()
        } else {
            host
        }
    }
}

/// Private registry credentials passed to Docker Engine's `X-Registry-Auth` header.
#[derive(Clone, PartialEq, Eq)]
pub struct RegistryCredentials {
    pub server: String,
    pub username: String,
    pub password: String,
}

impl fmt::Debug for RegistryCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryCredentials")
            .field("server", &self.server)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Serialize)]
struct DockerRegistryAuthPayload<'a> {
    username: &'a str,
    password: &'a str,
    serveraddress: &'a str,
}

impl RegistryCredentials {
    /// Encodes the standard Docker Engine `X-Registry-Auth` header (base64 JSON, marked sensitive).
    pub(crate) fn header_value(&self) -> Result<HeaderValue, ConnectorError> {
        let payload = DockerRegistryAuthPayload {
            username: &self.username,
            password: &self.password,
            serveraddress: &self.server,
        };
        let encoded = BASE64.encode(&serde_json::to_vec(&payload)?);
        let mut value = HeaderValue::from_str(&encoded).map_err(|_| {
            ConnectorError::InvalidCredential("invalid registry auth header".to_owned())
        })?;
        value.set_sensitive(true);
        Ok(value)
    }
}

/// A colon before the last slash belongs to the port of the registry.
fn split_tag(name: &str) -> (&str, &str) {
    match name.rsplit_once(':') {
        Some((repository, tag)) if !tag.contains('/') => (repository, tag),
        _ => (name, "latest"),
    }
}

impl fmt::Display for ImageReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mark = if self.is_pinned() { '@' } else { ':' };
        write!(f, "{}{mark}{}", self.repository, self.version)
    }
}

/// An image that a container can be made from.
#[derive(Debug, Clone)]
pub struct ImageDetails {
    pub id: String,
    /// What the image decides for its containers.
    pub config: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct NetworkSummary {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Driver", default)]
    pub driver: String,
}

/// Layers of an image that is on its way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PullProgress {
    pub layers_done: usize,
    pub layers: usize,
}

/// Accepts `sha256:` and 64 hex characters, as Docker lists images.
pub fn validate_image_id(id: &str) -> Result<&str, ConnectorError> {
    let hex = id.strip_prefix("sha256:").unwrap_or_default();
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(ConnectorError::InvalidResourceId(
            "This is not an image ID.".to_owned(),
        ));
    }
    Ok(id)
}

impl DockerClient {
    /// Finds an image on the host, by name or ID.
    pub async fn image(&self, name: &str) -> Result<Option<ImageDetails>, ConnectorError> {
        let target = self.target(&format!("images/{name}/json"), &[])?;
        let body = match self.call(Method::GET, &target, None).await {
            Ok(body) => body,
            Err(ConnectorError::HttpStatus { status: 404, .. }) => return Ok(None),
            Err(err) => return Err(err),
        };
        let raw: Value = serde_json::from_slice(&body)?;
        let id = raw["Id"].as_str().unwrap_or_default().to_owned();
        let config = raw["Config"].clone();
        Ok(Some(ImageDetails { id, config }))
    }

    /// Fetches an image from its registry. `said` hears how many layers have arrived.
    pub async fn pull_image(
        &self,
        image: &ImageReference,
        said: impl FnMut(PullProgress) + Send,
    ) -> Result<(), ConnectorError> {
        self.pull_image_with_auth(image, None, said).await
    }

    /// Fetches an image from its registry, sending `X-Registry-Auth` when `auth` is provided.
    pub async fn pull_image_with_auth(
        &self,
        image: &ImageReference,
        auth: Option<&RegistryCredentials>,
        said: impl FnMut(PullProgress) + Send,
    ) -> Result<(), ConnectorError> {
        tokio::time::timeout(PULL_TIMEOUT, self.pull(image, auth, said))
            .await
            .map_err(|_| ConnectorError::Timeout)?
    }

    async fn pull(
        &self,
        image: &ImageReference,
        auth: Option<&RegistryCredentials>,
        mut said: impl FnMut(PullProgress) + Send,
    ) -> Result<(), ConnectorError> {
        let query = [
            ("fromImage", image.repository.as_str()),
            ("tag", image.version.as_str()),
        ];
        let target = self.target("images/create", &query)?;
        let extra = match auth {
            Some(creds) => vec![(REGISTRY_AUTH_HEADER, creds.header_value()?)],
            None => Vec::new(),
        };
        let quiet = |_| ConnectorError::Timeout;
        // Docker asks the registry before it answers.
        let answer = open_with_headers(&self.http, Method::POST, &target, self.key(), &extra, None);
        let answer = tokio::time::timeout(PULL_QUIET_TIMEOUT, answer);
        let mut body = answer.await.map_err(quiet)??.into_body();
        let mut reader = PullReader::default();
        loop {
            let frame = tokio::time::timeout(PULL_QUIET_TIMEOUT, body.frame());
            let Some(frame) = frame.await.map_err(quiet)? else {
                return Ok(());
            };
            let frame = frame.map_err(|err| access::connection_error(&err))?;
            if let Ok(data) = frame.into_data()
                && let Some(progress) = reader.take(&data)?
            {
                said(progress);
            }
        }
    }

    /// Removes an image by ID, or takes one name away from it.
    pub async fn remove_image(&self, name: &str) -> Result<(), ConnectorError> {
        let target = self.target(&format!("images/{name}"), &[])?;
        self.call(Method::DELETE, &target, None).await?;
        Ok(())
    }

    pub async fn list_networks(&self) -> Result<Vec<NetworkSummary>, ConnectorError> {
        let target = self.target("networks", &[])?;
        decode_list(&self.call(Method::GET, &target, None).await?)
    }
}

/// Reads the lines of a pull. Docker answers 200 before it knows whether the pull works, so a
/// failure is one of the lines.
#[derive(Default)]
struct PullReader {
    line: Vec<u8>,
    /// Whether each layer has arrived.
    layers: HashMap<String, bool>,
    last: PullProgress,
}

#[derive(Deserialize)]
struct PullLine {
    #[serde(default)]
    id: String,
    #[serde(default)]
    status: String,
    error: Option<String>,
}

impl PullReader {
    /// Returns the progress when it changed.
    fn take(&mut self, data: &[u8]) -> Result<Option<PullProgress>, ConnectorError> {
        for part in data.split_inclusive(|byte| *byte == b'\n') {
            if self.line.len() + part.len() > MAX_PROGRESS_LINE {
                return Err(ConnectorError::ResponseTooLarge);
            }
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.line);
                self.line(&line)?;
            }
        }
        // The last line of a refusal can come without a line end.
        if self.line.ends_with(b"}") && self.line.windows(8).any(|part| part == b"\"error\":") {
            let line = std::mem::take(&mut self.line);
            self.line(&line)?;
        }
        let progress = PullProgress {
            layers_done: self.layers.values().filter(|done| **done).count(),
            layers: self.layers.len(),
        };
        let changed = progress != self.last;
        self.last = progress;
        Ok(changed.then_some(progress))
    }

    fn line(&mut self, line: &[u8]) -> Result<(), ConnectorError> {
        let Ok(line) = serde_json::from_slice::<PullLine>(line) else {
            return Ok(());
        };
        if let Some(message) = line.error {
            let message = format_error_message(message.as_bytes());
            let status = 500;
            return Err(ConnectorError::HttpStatus { status, message });
        }
        let done = matches!(line.status.as_str(), "Pull complete" | "Already exists");
        let is_layer = done || line.status == "Pulling fs layer";
        if is_layer && !line.id.is_empty() {
            self.layers.insert(line.id, done);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{ImageReference, PullProgress, PullReader};
    use crate::ConnectorError;

    /// Risk: Docker answers 200 and says in the last line that the pull failed, and the Hub
    /// reports success.
    #[test]
    fn a_failed_pull_is_an_error_with_dockers_reason() {
        let mut reader = PullReader::default();
        let start = br#"{"status":"Pulling fs layer","id":"a"}
{"status":"Pulling fs layer","id":"b"}
{"status":"Pull complete","id":"a"}
{"status":"Downlo"#;
        let progress = reader.take(start).expect("progress");
        let expected = PullProgress {
            layers_done: 1,
            layers: 2,
        };
        assert_eq!(progress, Some(expected));
        let end = br#"ading","id":"b"}
{"errorDetail":{"message":"manifest unknown"},"error":"manifest unknown"}"#;
        let failed = reader.take(end).expect_err("failed");
        assert!(matches!(
            failed,
            ConnectorError::HttpStatus { message, .. } if message == "manifest unknown"
        ));
    }

    /// Risk: a name from a form changes the path or the query of the request to Docker, or a
    /// registry with a port is read as a tag.
    #[test]
    fn only_image_names_are_accepted() {
        let read = |text: &str| ImageReference::parse(text).map(|image| image.to_string());
        for (text, expected) in [
            ("nginx", "nginx:latest"),
            (" nginx:1.29 ", "nginx:1.29"),
            ("nas01:5000/home/app", "nas01:5000/home/app:latest"),
            ("ghcr.io/example/app:v2", "ghcr.io/example/app:v2"),
        ] {
            assert_eq!(read(text).as_deref(), Some(expected));
        }
        let digest = "a".repeat(64);
        let pinned = ImageReference::parse(&format!("nginx:1.29@sha256:{digest}"));
        assert!(pinned.is_some_and(|image| image.is_pinned()));
        for text in [
            "",
            "Nginx",
            "../version",
            "nginx:",
            "nginx:a b",
            "nginx?tag=x",
            "a//b",
            "/nginx",
            "nginx@sha256:12",
            "nginx/..",
            "-nginx",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
