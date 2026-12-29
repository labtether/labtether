//! Post-quantum HTTPS GraphQL client for Unraid OS (`unraid-api` `/graphql`).

use std::fmt;
use std::time::Duration;

use http::Method;
use http::header::HeaderName;
use rustls::ClientConfig;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use url::Url;

use crate::unraid_models::{
    CoreData, DockerData, GraphQlEnvelope, GraphQlError, UnraidArrayCapacity, UnraidArrayDisk,
    UnraidContainer, UnraidContainerAction, UnraidContainerPort, UnraidPhysicalDisk,
    UnraidSnapshot, UnraidVm, UnraidVmAction, VmsData, WireArrayDisk,
};
use crate::{HttpTransport, StorageError, load_root_cert_store, validate_credential};

const UNRAID_API_SUFFIX: &str = "/graphql";
const API_KEY_HEADER: HeaderName = HeaderName::from_static("x-api-key");

const CORE_QUERY: &str = "query { \
    info { os { hostname distro release } versions { core { unraid } } } \
    array { state capacity { kilobytes { free used total } } \
      disks { name device status temp numErrors fsUsed fsSize type } \
      caches { name device status temp numErrors fsUsed fsSize type } \
      parities { name device status temp numErrors type } } \
    disks { device name vendor size temperature smartStatus interfaceType } \
}";

const DOCKER_QUERY: &str = "query { \
    docker { containers { id names image state status ports { privatePort publicPort type } } } \
}";

const VMS_QUERY: &str = "query { \
    vms { domains { id name state } } \
}";

/// Validated Unraid `PrefixedID` (e.g. `container:plex`, `vm:uuid`, or hex container ID).
pub fn validate_unraid_id(id: &str) -> Result<&str, StorageError> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_' | b'.'))
    {
        return Err(StorageError::InvalidInput(
            "invalid Unraid resource identifier".to_owned(),
        ));
    }
    Ok(trimmed)
}

/// Authenticated Unraid GraphQL API client. Its `Debug` output redacts the API key.
#[derive(Clone)]
pub struct UnraidClient {
    transport: HttpTransport,
    api_key: String,
}

impl fmt::Debug for UnraidClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnraidClient")
            .field("base_url", &self.transport.base_url().as_str())
            .field("api_key", &"[REDACTED]")
            .finish()
    }
}

#[derive(Serialize)]
struct GraphQlRequest<'a> {
    query: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    variables: Option<Value>,
}

impl UnraidClient {
    pub fn new(base_url: &str, api_key: &str, strict_pq: bool) -> Result<Self, StorageError> {
        Self::with_ca_pem(base_url, api_key, None, strict_pq)
    }

    pub fn with_ca_pem(
        base_url: &str,
        api_key: &str,
        ca_pem: Option<&str>,
        strict_pq: bool,
    ) -> Result<Self, StorageError> {
        let roots = load_root_cert_store(ca_pem)?;
        let api_key = validate_credential(api_key, "Unraid API key", true)?;
        let transport =
            HttpTransport::with_root_certs(base_url, UNRAID_API_SUFFIX, roots, strict_pq)?;
        Ok(Self { transport, api_key })
    }

    /// Connects using a prepared TLS configuration (for example, a pinned certificate or CA).
    pub fn with_tls_config(
        base_url: &str,
        api_key: &str,
        tls_config: ClientConfig,
    ) -> Result<Self, StorageError> {
        let api_key = validate_credential(api_key, "Unraid API key", true)?;
        let transport = HttpTransport::with_tls_config(base_url, UNRAID_API_SUFFIX, tls_config)?;
        Ok(Self { transport, api_key })
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.transport.set_timeout(timeout);
        self
    }

    pub fn base_url(&self) -> &Url {
        self.transport.base_url()
    }

    /// Queries server info, array/pool capacity, physical SMART disks, Docker containers, and VMs.
    ///
    /// Docker and VM sections are optional so scoped API keys or servers with Docker/VM services
    /// turned off still return array and SMART health cleanly.
    pub async fn snapshot(&self) -> Result<UnraidSnapshot, StorageError> {
        let core: CoreData = self.query_data(CORE_QUERY, None, true).await?;
        let (docker_res, vms_res) = tokio::join!(
            self.query_data::<DockerData>(DOCKER_QUERY, None, false),
            self.query_data::<VmsData>(VMS_QUERY, None, false),
        );
        let containers = docker_res
            .ok()
            .and_then(|d| d.docker)
            .and_then(|d| d.containers)
            .unwrap_or_default()
            .into_iter()
            .map(|c| UnraidContainer {
                id: c.id,
                names: c.names,
                image: c.image.unwrap_or_default(),
                state: c.state.unwrap_or_default(),
                status: c.status.unwrap_or_default(),
                ports: c
                    .ports
                    .unwrap_or_default()
                    .into_iter()
                    .map(|p| UnraidContainerPort {
                        private_port: p.private_port.unwrap_or(0),
                        public_port: p.public_port.unwrap_or(0),
                        port_type: p.port_type.unwrap_or_else(|| "tcp".to_owned()),
                    })
                    .collect(),
            })
            .collect();

        let vms = vms_res
            .ok()
            .and_then(|v| v.vms)
            .and_then(|v| v.domains)
            .unwrap_or_default()
            .into_iter()
            .map(|vm| UnraidVm {
                name: vm
                    .name
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| vm.id.clone()),
                id: vm.id,
                state: vm.state.unwrap_or_default(),
            })
            .collect();

        let info = core.info.unwrap_or_default();
        let os = info.os.unwrap_or_default();
        let version = info
            .versions
            .and_then(|v| v.core)
            .and_then(|c| c.unraid)
            .or(os.release)
            .unwrap_or_default();
        let array = core.array.unwrap_or_default();
        let array_capacity =
            array
                .capacity
                .and_then(|c| c.kilobytes)
                .map(|kb| UnraidArrayCapacity {
                    used_bytes: kb.used.map(|v| v.saturating_mul(1024)),
                    total_bytes: kb.total.map(|v| v.saturating_mul(1024)),
                    free_bytes: kb.free.map(|v| v.saturating_mul(1024)),
                });
        let physical_disks = core
            .disks
            .unwrap_or_default()
            .into_iter()
            .map(|d| UnraidPhysicalDisk {
                device: d.device.unwrap_or_default(),
                name: d.name.unwrap_or_default(),
                vendor: d.vendor.unwrap_or_default(),
                size_bytes: d.size,
                temperature_c: d.temperature,
                smart_status: d.smart_status.unwrap_or_default(),
                interface_type: d.interface_type.unwrap_or_default(),
            })
            .collect();

        Ok(UnraidSnapshot {
            hostname: os.hostname.unwrap_or_default(),
            version,
            array_state: array.state.unwrap_or_default(),
            array_capacity,
            array_disks: map_array_disks(array.disks),
            cache_disks: map_array_disks(array.caches),
            parity_disks: map_array_disks(array.parities),
            physical_disks,
            containers,
            vms,
        })
    }

    /// Starts, stops, reboots, or force-stops an Unraid VM by its `PrefixedID`.
    pub async fn vm_action(&self, id: &str, action: UnraidVmAction) -> Result<(), StorageError> {
        let id = validate_unraid_id(id)?;
        let field = action.field();
        let query = format!("mutation($id: PrefixedID!) {{ vm {{ {field}(id: $id) }} }}");
        let _: Value = self
            .query_data(&query, Some(json!({"id": id})), true)
            .await?;
        Ok(())
    }

    /// Starts, stops, or restarts an Unraid Docker container by its `PrefixedID`.
    pub async fn container_action(
        &self,
        id: &str,
        action: UnraidContainerAction,
    ) -> Result<(), StorageError> {
        let id = validate_unraid_id(id)?;
        let field = action.field();
        let query = format!(
            "mutation($id: PrefixedID!) {{ docker {{ {field}(id: $id) {{ id state }} }} }}"
        );
        let _: Value = self
            .query_data(&query, Some(json!({"id": id})), true)
            .await?;
        Ok(())
    }

    /// Starts or stops the Unraid array via GraphQL `mutation { array { setState(...) } }`.
    pub async fn set_array_state(&self, start: bool) -> Result<String, StorageError> {
        let desired = if start { "START" } else { "STOP" };
        let query =
            "mutation($input: ArrayStateInput!) { array { setState(input: $input) { state } } }";
        let data: Value = self
            .query_data(
                query,
                Some(json!({"input": {"desiredState": desired}})),
                true,
            )
            .await?;
        let state = data
            .pointer("/array/setState/state")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        Ok(state)
    }

    async fn query_data<T: DeserializeOwned>(
        &self,
        query: &str,
        variables: Option<Value>,
        strict_errors: bool,
    ) -> Result<T, StorageError> {
        let request = GraphQlRequest { query, variables };
        let envelope: GraphQlEnvelope<T> = self
            .transport
            .send_json_with_header(
                Method::POST,
                "graphql",
                API_KEY_HEADER,
                &self.api_key,
                Some(&request),
            )
            .await?;
        if envelope.errors.iter().any(is_auth_error) {
            return Err(StorageError::Unauthorized);
        }
        if let Some(data) = envelope.data {
            if strict_errors && !envelope.errors.is_empty() && is_fatal_data(&envelope.errors) {
                return Err(StorageError::HttpStatus {
                    status: 500,
                    message: first_error(&envelope.errors),
                });
            }
            return Ok(data);
        }
        if !envelope.errors.is_empty() {
            return Err(StorageError::HttpStatus {
                status: 500,
                message: first_error(&envelope.errors),
            });
        }
        Err(StorageError::EmptyResponse)
    }
}

fn map_array_disks(raw: Option<Vec<WireArrayDisk>>) -> Vec<UnraidArrayDisk> {
    raw.unwrap_or_default()
        .into_iter()
        .map(|d| UnraidArrayDisk {
            name: d.name.unwrap_or_default(),
            device: d.device.unwrap_or_default(),
            status: d.status.unwrap_or_default(),
            temp_c: d.temp,
            num_errors: d.num_errors.unwrap_or(0),
            fs_used_bytes: d.fs_used.map(|v| v.saturating_mul(1024)),
            fs_size_bytes: d.fs_size.map(|v| v.saturating_mul(1024)),
            kind: d.kind.unwrap_or_default(),
        })
        .collect()
}

fn is_auth_error(err: &GraphQlError) -> bool {
    let code = err
        .extensions
        .as_ref()
        .and_then(|ext| ext.get("code"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if matches!(
        code,
        "UNAUTHENTICATED" | "FORBIDDEN" | "AUTH_ERROR" | "INVALID_API_KEY"
    ) {
        return true;
    }
    let msg = err.message.to_ascii_lowercase();
    msg.contains("unauthorized")
        || msg.contains("unauthenticated")
        || msg.contains("invalid api key")
        || msg.contains("api key") && msg.contains("missing")
}

fn is_fatal_data(errors: &[GraphQlError]) -> bool {
    errors.iter().any(|err| {
        let msg = err.message.to_ascii_lowercase();
        !msg.contains("not allowed") && !msg.contains("forbidden")
    })
}

fn first_error(errors: &[GraphQlError]) -> String {
    errors
        .first()
        .map(|err| err.message.trim().to_owned())
        .filter(|msg| !msg.is_empty())
        .unwrap_or_else(|| "Unraid GraphQL returned an error".to_owned())
}
