//! Mutating, exec, log, and Compose-selection Docker Engine API calls on
//! [`EngineEndpoint`].

use std::collections::BTreeMap;
use std::time::Duration;

use http::Method;
use hyper::body::Incoming;
use serde::Deserialize;
use serde_json::{Value, json};

use super::compose::PROJECT_LABEL;
use super::engine::{
    BODY_LIMIT, ComposeLookupError, EngineError, REQUEST_TIMEOUT, path_segment, query_escape,
};
use super::raw;
use super::transport::{Connection, EngineEndpoint, read_limited};

const CREATE_BODY_LIMIT: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct PortBinding {
    pub host_port: String,
    pub container_port: String,
    pub protocol: String,
}

#[derive(Debug, Clone)]
pub(crate) struct CreateContainerRequest {
    pub name: String,
    pub image: String,
    pub command: Vec<String>,
    pub environment: Vec<String>,
    pub port_bindings: Vec<PortBinding>,
}

impl EngineEndpoint {
    pub async fn start_container(&self, id: &str, timeout: Duration) -> Result<(), EngineError> {
        let path = format!("/containers/{}/start", path_segment(id.trim()));
        self.post(&path, timeout).await.map(|_| ())
    }

    pub async fn stop_container(
        &self,
        id: &str,
        stop_secs: i64,
        timeout: Duration,
    ) -> Result<(), EngineError> {
        let path = format!("/containers/{}/stop?t={stop_secs}", path_segment(id.trim()));
        self.post(&path, timeout).await.map(|_| ())
    }

    pub async fn restart_container(
        &self,
        id: &str,
        stop_secs: i64,
        timeout: Duration,
    ) -> Result<(), EngineError> {
        let path = format!(
            "/containers/{}/restart?t={stop_secs}",
            path_segment(id.trim())
        );
        self.post(&path, timeout).await.map(|_| ())
    }

    pub async fn kill_container(
        &self,
        id: &str,
        signal: &str,
        timeout: Duration,
    ) -> Result<(), EngineError> {
        let mut path = format!("/containers/{}/kill", path_segment(id.trim()));
        if !signal.is_empty() {
            path.push_str("?signal=");
            path.push_str(&query_escape(signal));
        }
        self.post(&path, timeout).await.map(|_| ())
    }

    pub async fn remove_container(
        &self,
        id: &str,
        force: bool,
        timeout: Duration,
    ) -> Result<(), EngineError> {
        let path = format!("/containers/{}?force={force}", path_segment(id.trim()));
        self.delete(&path, timeout).await
    }

    pub async fn pause_container(&self, id: &str, timeout: Duration) -> Result<(), EngineError> {
        let path = format!("/containers/{}/pause", path_segment(id.trim()));
        self.post(&path, timeout).await.map(|_| ())
    }

    pub async fn unpause_container(&self, id: &str, timeout: Duration) -> Result<(), EngineError> {
        let path = format!("/containers/{}/unpause", path_segment(id.trim()));
        self.post(&path, timeout).await.map(|_| ())
    }

    pub async fn pull_image(&self, image_ref: &str, timeout: Duration) -> Result<(), EngineError> {
        let path = format!(
            "/images/create?fromImage={}",
            query_escape(image_ref.trim())
        );
        self.post(&path, timeout).await.map(|_| ())
    }

    pub async fn remove_image(
        &self,
        image_ref: &str,
        force: bool,
        timeout: Duration,
    ) -> Result<(), EngineError> {
        let path = format!("/images/{}?force={force}", path_segment(image_ref.trim()));
        self.delete(&path, timeout).await
    }

    pub async fn create_container(
        &self,
        req: &CreateContainerRequest,
        timeout: Duration,
    ) -> Result<String, String> {
        let image = req.image.trim();
        if image.is_empty() {
            return Err("image is required".to_owned());
        }
        let mut body = serde_json::Map::new();
        body.insert("Image".to_owned(), json!(image));
        if !req.command.is_empty() {
            body.insert("Cmd".to_owned(), json!(req.command));
        }
        if !req.environment.is_empty() {
            body.insert("Env".to_owned(), json!(req.environment));
        }
        if !req.port_bindings.is_empty() {
            let mut exposed: BTreeMap<String, Value> = BTreeMap::new();
            let mut bindings: BTreeMap<String, Vec<Value>> = BTreeMap::new();
            for b in &req.port_bindings {
                let cport = b.container_port.trim();
                let hport = b.host_port.trim();
                if cport.is_empty() || hport.is_empty() {
                    continue;
                }
                let proto = if b.protocol.trim().is_empty() {
                    "tcp".to_owned()
                } else {
                    b.protocol.trim().to_ascii_lowercase()
                };
                let key = format!("{cport}/{proto}");
                exposed.insert(key.clone(), json!({}));
                bindings
                    .entry(key)
                    .or_default()
                    .push(json!({"HostPort": hport}));
            }
            if !exposed.is_empty() {
                body.insert("ExposedPorts".to_owned(), json!(exposed));
            }
            if !bindings.is_empty() {
                body.insert("HostConfig".to_owned(), json!({"PortBindings": bindings}));
            }
        }
        let json_bytes = serde_json::to_vec(&Value::Object(body)).map_err(|e| e.to_string())?;
        let mut path = "/containers/create".to_owned();
        if !req.name.trim().is_empty() {
            path.push_str("?name=");
            path.push_str(&query_escape(req.name.trim()));
        }
        let resp = self
            .post_json(&path, json_bytes, CREATE_BODY_LIMIT, timeout)
            .await
            .map_err(|err| match err {
                EngineError::Status { code, body, .. } => {
                    format!("container create returned {code}: {body}")
                }
                other => other.to_string(),
            })?;
        #[derive(Deserialize)]
        struct Created {
            #[serde(rename = "Id", default)]
            id: String,
        }
        let parsed: Created = serde_json::from_slice(&resp).map_err(|e| e.to_string())?;
        let id = parsed.id.trim().to_owned();
        if id.is_empty() {
            return Err("container create returned empty container id".to_owned());
        }
        Ok(id)
    }

    pub async fn create_exec(
        &self,
        container_id: &str,
        command: &[String],
        tty: bool,
        timeout: Duration,
    ) -> Result<String, String> {
        let payload = json!({
            "AttachStdin": true,
            "AttachStdout": true,
            "AttachStderr": true,
            "Tty": tty,
            "Cmd": command,
        });
        let body = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
        let path = format!("/containers/{}/exec", path_segment(container_id.trim()));
        let resp = self
            .post_json(&path, body, CREATE_BODY_LIMIT, timeout)
            .await
            .map_err(|err| match err {
                EngineError::Status { code, body, .. } => {
                    format!("exec create returned {code}: {body}")
                }
                other => other.to_string(),
            })?;
        #[derive(Deserialize)]
        struct ExecId {
            #[serde(rename = "Id", default)]
            id: String,
        }
        let parsed: ExecId = serde_json::from_slice(&resp).map_err(|e| e.to_string())?;
        Ok(parsed.id)
    }

    pub async fn resize_exec(
        &self,
        exec_id: &str,
        rows: i64,
        cols: i64,
        timeout: Duration,
    ) -> Result<(), EngineError> {
        let path = format!("/exec/{exec_id}/resize?h={rows}&w={cols}");
        self.post(&path, timeout).await.map(|_| ())
    }

    pub async fn container_log_tty(&self, id: &str) -> Result<bool, String> {
        let path = format!("/containers/{}/json", path_segment(id.trim()));
        let raw = self.get(&path).await.map_err(|e| e.to_string())?;
        #[derive(Deserialize)]
        struct Inspected {
            #[serde(rename = "Config")]
            config: Option<InspectedConfig>,
        }
        #[derive(Deserialize)]
        struct InspectedConfig {
            #[serde(rename = "Tty")]
            tty: Option<bool>,
        }
        let parsed: Inspected = serde_json::from_slice(&raw)
            .map_err(|e| format!("read container TTY configuration: {e}"))?;
        parsed
            .config
            .and_then(|c| c.tty)
            .ok_or_else(|| "container inspect did not include TTY configuration".to_owned())
    }

    pub async fn open_container_logs(
        &self,
        id: &str,
        tail: i64,
        follow: bool,
        timestamps: bool,
    ) -> Result<(Incoming, Connection), String> {
        let path = format!(
            "/containers/{}/logs?stdout=1&stderr=1&tail={tail}&follow={follow}&timestamps={timestamps}",
            path_segment(id.trim())
        );
        let (response, connection) = self
            .open_request(Method::GET, &path, None, None)
            .await
            .map_err(|e| e.to_string())?;
        let code = response.status().as_u16();
        if code >= 300 {
            let body = read_limited(response.into_body(), 1024)
                .await
                .unwrap_or_default();
            return Err(format!(
                "logs returned {code}: {}",
                String::from_utf8_lossy(&body)
            ));
        }
        Ok((response.into_body(), connection))
    }

    pub async fn compose_project_containers(
        &self,
        project: &str,
    ) -> Result<Vec<raw::Container>, ComposeLookupError> {
        let filters = json!({"label": [format!("{PROJECT_LABEL}={project}")]});
        let path = format!(
            "/containers/json?all=1&filters={}",
            query_escape(&filters.to_string())
        );
        let (response, _conn) = tokio::time::timeout(
            REQUEST_TIMEOUT,
            self.open_request(Method::GET, &path, None, None),
        )
        .await
        .map_err(|_| ComposeLookupError::Other("timed out".to_owned()))?
        .map_err(|e| ComposeLookupError::Other(e.to_string()))?;
        let code = response.status().as_u16();
        if code != 200 {
            return Err(ComposeLookupError::Other(format!(
                "Compose selection inventory returned HTTP {code}"
            )));
        }
        let data = tokio::time::timeout(
            REQUEST_TIMEOUT,
            read_limited(response.into_body(), BODY_LIMIT + 1),
        )
        .await
        .map_err(|_| ComposeLookupError::Other("timed out".to_owned()))?
        .map_err(|e| ComposeLookupError::Other(e.to_string()))?;
        if data.len() > BODY_LIMIT {
            return Err(ComposeLookupError::Other(
                "Compose selection inventory exceeds response bound".to_owned(),
            ));
        }
        let rows: Vec<raw::Container> =
            raw::parse_list(&data).map_err(|e| ComposeLookupError::Other(e.to_string()))?;
        if rows.is_empty() {
            return Err(ComposeLookupError::NoContainers);
        }
        if rows.len() > super::inventory::MAX_CONTAINERS {
            return Err(ComposeLookupError::Other(
                "Compose selection inventory is missing or incomplete".to_owned(),
            ));
        }
        for row in &rows {
            if row.labels.get(PROJECT_LABEL).map(String::as_str) != Some(project) {
                return Err(ComposeLookupError::Other(
                    "Compose selection inventory returned a different project".to_owned(),
                ));
            }
        }
        Ok(rows)
    }
}
