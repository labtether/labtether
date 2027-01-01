//! Docker hosts that an admin adds: check, save, connect, list and remove.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::docker_hosts::{DockerHostRecord, DockerHostTest, NewDockerHost};
use labtether_connector_docker::{ClientIdentity, ConnectorError, DockerAddress, DockerClient};
use labtether_hub_db::pg_docker_hosts::{DOCKER_HOST_SCOPE, PgDockerHostRow};
use labtether_hub_db::unix_now;
use labtether_pq_crypto::root_cert_store_from_pem;
use tokio::sync::Mutex as AsyncMutex;

use super::containers::list_error;
use super::errors::ApiError;
use super::{ConnectorsApiState, MAX_REQUEST_BYTES, read_json_body, require_bearer};
use crate::access;
use crate::daemons::collector::{CollectorSupervisor, ConnectorTarget, docker_asset_id};
use crate::data_key::KeySlot;

/// Longest wait for one answer when a host is checked or asked for its containers.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_NAME_CHARS: usize = 64;

/// A saved host, and why the Hub cannot use it, if so.
#[derive(Debug, Clone)]
struct SavedHost {
    row: PgDockerHostRow,
    problem: Option<String>,
}

#[derive(Clone, Default)]
pub(super) struct DockerHosts {
    collector: Option<CollectorSupervisor>,
    key: KeySlot,
    saved: Arc<RwLock<BTreeMap<String, SavedHost>>>,
    /// Hosts are added and removed one at a time.
    changes: Arc<AsyncMutex<()>>,
}

impl DockerHosts {
    fn all(&self) -> Vec<SavedHost> {
        let saved = self.saved.read().unwrap_or_else(PoisonError::into_inner);
        saved.values().cloned().collect()
    }

    fn find(&self, id: &str) -> Result<SavedHost, ApiError> {
        let saved = self.saved.read().unwrap_or_else(PoisonError::into_inner);
        let host = saved.get(id).cloned();
        host.ok_or_else(|| ApiError::not_found("This Docker host does not exist."))
    }

    fn put(&self, host: SavedHost) {
        let mut saved = self.saved.write().unwrap_or_else(PoisonError::into_inner);
        saved.insert(host.row.id.clone(), host);
    }
}

/// How to reach a host, read from a request or from the database.
struct Access {
    address: DockerAddress,
    ca_pem: Option<String>,
    identity: Option<ClientIdentity>,
}

impl Access {
    fn new(
        address: &str,
        ca_pem: Option<String>,
        identity: Option<ClientIdentity>,
    ) -> Result<Self, ConnectorError> {
        Ok(Self {
            address: DockerAddress::parse(address, ca_pem.is_some() || identity.is_some())?,
            ca_pem,
            identity,
        })
    }

    fn client(&self) -> Result<DockerClient, ConnectorError> {
        if let Some(ca_pem) = &self.ca_pem {
            root_cert_store_from_pem(ca_pem.as_bytes()).map_err(|_| {
                ConnectorError::InvalidCredential(
                    "The CA certificate is not a PEM file.".to_owned(),
                )
            })?;
        }
        let client = DockerClient::with_identity(
            &self.address.base_url(),
            self.ca_pem.as_deref().map(str::as_bytes),
            self.identity.as_ref(),
            false,
        )?;
        Ok(client.with_timeout(ANSWER_TIMEOUT))
    }
}

impl ConnectorsApiState {
    /// The name of the Docker host that is this device.
    pub(crate) fn docker_host_of(&self, asset_id: &str) -> Option<String> {
        let mut hosts = self.hosts.all().into_iter();
        let host = hosts.find(|host| docker_asset_id(&host.row.id) == asset_id)?;
        Some(host.row.name)
    }

    /// Keeps the hosts in step with the workers that ask them every minute.
    /// The client keys of the hosts are encrypted with `key`.
    pub fn with_docker_hosts(mut self, collector: CollectorSupervisor, key: KeySlot) -> Self {
        self.hosts.collector = Some(collector);
        self.hosts.key = key.clone();
        self.registries.set_key(key);
        self
    }

    /// Connects the saved hosts again after a start.
    pub(super) async fn load_docker_hosts(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let rows = pg.secrets.list_docker_hosts().await;
        for row in rows.map_err(|err| format!("hydrate Docker hosts: {err}"))? {
            let access = self.saved_access(&row).await?;
            let problem = match access.and_then(|access| self.connect(&row, &access)) {
                Ok(()) => None,
                Err(problem) => {
                    eprintln!("labtether-hub: Docker host {}: {problem}", row.id);
                    Some(problem)
                }
            };
            self.hosts.put(SavedHost { row, problem });
        }
        Ok(())
    }

    /// The outer error is a database that did not answer, the inner one a host that
    /// cannot be used.
    async fn saved_access(&self, row: &PgDockerHostRow) -> Result<Result<Access, String>, String> {
        let identity = match (&self.pg, &row.client_cert_pem) {
            (Some(pg), Some(cert_pem)) => {
                let sealed = pg.secrets.get_secret(DOCKER_HOST_SCOPE, &row.id).await;
                let sealed = sealed.map_err(|err| format!("hydrate Docker hosts: {err}"))?;
                let key_pem = sealed.and_then(|sealed| {
                    let key = self.hosts.key.get();
                    key.open(DOCKER_HOST_SCOPE, &row.id, &sealed.ciphertext)
                });
                let Some(key_pem) = key_pem else {
                    return Ok(Err(format!(
                        "The saved client key of {} cannot be read, because the Hub's encryption key is missing or has changed. Put the old key back and restart the Hub, or remove the host and add it again.",
                        row.name
                    )));
                };
                Some(ClientIdentity {
                    cert_pem: cert_pem.clone(),
                    key_pem,
                })
            }
            _ => None,
        };
        let access = Access::new(&row.address, row.ca_cert_pem.clone(), identity);
        Ok(access.map_err(|err| check_error(&row.name, &err)))
    }

    /// Makes the containers of a host available and has it asked every minute.
    fn connect(&self, row: &PgDockerHostRow, access: &Access) -> Result<(), String> {
        let client = access
            .client()
            .map_err(|err| check_error(&row.name, &err))?;
        self.register_docker(&row.id, &row.name, client)?;
        if let Some(collector) = &self.hosts.collector {
            let target = ConnectorTarget::Docker {
                id: row.id.clone(),
                name: row.name.clone(),
                base_url: access.address.base_url(),
                ca_pem: access.ca_pem.clone(),
                identity: access.identity.clone(),
                strict_pq: false,
            };
            let registered = collector.register_target(target);
            registered.map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    async fn add_docker_host(&self, new: NewDockerHost) -> Result<DockerHostRecord, ApiError> {
        let _one_at_a_time = self.hosts.changes.lock().await;
        let name = checked_name(&new.name)?;
        let access = requested_access(&new)?;
        let address = access.address.to_string();
        let known = self.hosts.all();
        if let Some(same) = known
            .iter()
            .find(|host| host.row.name.eq_ignore_ascii_case(&name) || host.row.address == address)
        {
            return Err(ApiError::conflict(format!(
                "{} at {} was already added.",
                same.row.name, same.row.address
            )));
        }
        let id = free_id(&name, &known);
        let sealed = access.identity.as_ref().map(|identity| {
            let key = self.hosts.key.get();
            key.seal(DOCKER_HOST_SCOPE, &id, &identity.key_pem)
        });
        let sealed = sealed.transpose().map_err(ApiError::conflict)?;
        let client = access.client().map_err(|err| refused(&name, &err))?;
        ask(&client).await.map_err(|err| refused(&name, &err))?;

        let row = PgDockerHostRow {
            id,
            name,
            address,
            ca_cert_pem: access.ca_pem.clone(),
            client_cert_pem: access.identity.as_ref().map(|pair| pair.cert_pem.clone()),
            created_by: access::actor(),
            created_unix: unix_now(),
        };
        if let Some(pg) = &self.pg {
            let saved = pg.secrets.insert_docker_host(&row, sealed.as_deref()).await;
            saved.map_err(|err| not_saved(&row.id, err))?;
        }
        self.connect(&row, &access).map_err(ApiError::internal)?;
        self.hosts.put(SavedHost {
            row: row.clone(),
            problem: None,
        });
        if let Some(collector) = &self.hosts.collector {
            collector.poll_target(&row.id, unix_now()).await;
        }
        self.audit
            .record("docker.host.added", &row.name, "applied", &row.address)
            .await;
        Ok(self.record(SavedHost { row, problem: None }))
    }

    async fn remove_docker_host(&self, id: &str) -> Result<(), ApiError> {
        let _one_at_a_time = self.hosts.changes.lock().await;
        let host = self.hosts.find(id)?;
        if let Some(pg) = &self.pg {
            let deleted = pg.secrets.delete_docker_host(id).await;
            deleted.map_err(|err| not_saved(id, err))?;
        }
        self.write_registry(|reg| {
            reg.docker.remove(id);
        })
        .map_err(ApiError::internal)?;
        {
            let mut saved = self
                .hosts
                .saved
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            saved.remove(id);
        }
        self.clear_pending_swaps_for_host(id).await;
        if let Some(collector) = &self.hosts.collector {
            let removed = collector.remove_docker_target(id).await;
            removed.map_err(|err| not_saved(id, err))?;
        }
        self.audit
            .record(
                "docker.host.removed",
                &host.row.name,
                "applied",
                &host.row.address,
            )
            .await;
        Ok(())
    }

    /// Hosts that were saved but cannot be used, with the reason.
    pub(super) fn unusable_docker_hosts(&self) -> Vec<(String, String, String)> {
        let hosts = self.hosts.all().into_iter();
        hosts
            .filter_map(|host| Some((host.row.id, host.row.name, host.problem?)))
            .collect()
    }

    fn record(&self, host: SavedHost) -> DockerHostRecord {
        let last = self.hosts.collector.as_ref().and_then(|collector| {
            let mut all = collector.list_statuses().into_iter();
            all.find(|status| status.id == host.row.id)
        });
        let has_certificates = host.row.ca_cert_pem.is_some() || host.row.client_cert_pem.is_some();
        let address = DockerAddress::parse(&host.row.address, has_certificates);
        DockerHostRecord {
            id: host.row.id,
            name: host.row.name,
            tls: address.is_ok_and(|address| address.uses_tls()),
            address: host.row.address,
            has_client_certificate: host.row.client_cert_pem.is_some(),
            created_by: host.row.created_by,
            created_unix: host.row.created_unix,
            reachable: match &host.problem {
                Some(_) => Some(false),
                None => last.as_ref().map(|last| last.ok),
            },
            checked_unix: last.as_ref().map(|last| last.checked_unix),
            error: host
                .problem
                .or_else(|| last.and_then(|last| last.last_error)),
        }
    }
}

fn clean(pem: &Option<String>) -> Option<String> {
    let pem = pem.as_deref().map(str::trim);
    pem.filter(|pem| !pem.is_empty()).map(str::to_owned)
}

fn requested_access(new: &NewDockerHost) -> Result<Access, ApiError> {
    let identity = match (clean(&new.client_cert_pem), clean(&new.client_key_pem)) {
        (Some(cert_pem), Some(key_pem)) => Some(ClientIdentity { cert_pem, key_pem }),
        (None, None) => None,
        _ => {
            return Err(ApiError::bad_request(
                "The client certificate and the client key belong together. Add both.",
            ));
        }
    };
    let access = Access::new(&new.address, clean(&new.ca_cert_pem), identity);
    access.map_err(|err| refused(&new.name, &err))
}

fn checked_name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request("Give the Docker host a name."));
    }
    if name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(ApiError::bad_request(format!(
            "The name can have at most {MAX_NAME_CHARS} characters, on one line."
        )));
    }
    Ok(name.to_owned())
}

/// Makes an id for addresses out of the name: `Docker 01` becomes `docker-01`.
fn free_id(name: &str, known: &[SavedHost]) -> String {
    let words = name.split(|c: char| !c.is_ascii_alphanumeric());
    let words: Vec<String> = words
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let base = if words.is_empty() {
        "docker".to_owned()
    } else {
        words.join("-")
    };
    // `/api/v2/connectors/docker/test` is a route of its own.
    let taken = |id: &str| id == "test" || known.iter().any(|host| host.row.id == id);
    if !taken(&base) {
        return base;
    }
    let mut numbered = (2_u32..).map(|number| format!("{base}-{number}"));
    numbered.find(|id| !taken(id)).unwrap_or(base)
}

/// Asks for the version first: any web server can answer, only Docker answers this.
async fn ask(client: &DockerClient) -> Result<(String, usize), ConnectorError> {
    let version = client.version().await?;
    let containers = client.list_containers(true).await?;
    Ok((version.version, containers.len()))
}

async fn test(name: &str, client: Result<DockerClient, ConnectorError>) -> DockerHostTest {
    let result = match client {
        Ok(client) => ask(&client).await,
        Err(err) => Err(err),
    };
    match result {
        Ok((version, containers)) => DockerHostTest {
            ok: true,
            docker_version: Some(version),
            container_count: Some(containers),
            error: None,
        },
        Err(err) => DockerHostTest {
            error: Some(check_error(name, &err)),
            ..DockerHostTest::default()
        },
    }
}

fn check_error(name: &str, err: &ConnectorError) -> String {
    match err {
        ConnectorError::InvalidUrl(message) | ConnectorError::InvalidCredential(message) => {
            message.clone()
        }
        ConnectorError::Decode(_)
        | ConnectorError::HttpStatus { .. }
        | ConnectorError::ResponseTooLarge => {
            format!("{name} answered, but not as Docker. Check the address and the port.")
        }
        ConnectorError::Tls(_) => {
            format!("No secure connection to {name}. Check the address and the certificates.")
        }
        _ => list_error(name, err),
    }
}

fn refused(name: &str, err: &ConnectorError) -> ApiError {
    let message = check_error(name.trim(), err);
    match err {
        ConnectorError::InvalidUrl(_) | ConnectorError::InvalidCredential(_) => {
            ApiError::bad_request(message)
        }
        ConnectorError::Timeout => ApiError::gateway_timeout(message),
        _ => ApiError::bad_gateway(message),
    }
}

fn not_saved(id: &str, err: impl std::fmt::Display) -> ApiError {
    eprintln!("labtether-hub: Docker host {id} not saved: {err}");
    ApiError::internal("The Hub could not save this. Try again.")
}

pub(super) async fn list(
    State(state): State<ConnectorsApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<DockerHostRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    if let Some(demo) = state.demo_data() {
        return Ok(Json(demo.docker_hosts.clone()));
    }
    let hosts = state.hosts.all().into_iter();
    Ok(Json(hosts.map(|host| state.record(host)).collect()))
}

pub(super) async fn add(
    State(state): State<ConnectorsApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<DockerHostRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let new = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let added = state.add_docker_host(new).await?;
    Ok((StatusCode::CREATED, Json(added)))
}

pub(super) async fn test_new(
    State(state): State<ConnectorsApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<DockerHostTest>, ApiError> {
    require_bearer(&state, &headers)?;
    let new: NewDockerHost = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let access = requested_access(&new)?;
    let name = match new.name.trim() {
        "" => access.address.to_string(),
        name => name.to_owned(),
    };
    Ok(Json(test(&name, access.client()).await))
}

pub(super) async fn test_saved(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<DockerHostTest>, ApiError> {
    require_bearer(&state, &headers)?;
    let host = state.hosts.find(&id)?;
    if let Some(problem) = host.problem {
        return Ok(Json(DockerHostTest {
            error: Some(problem),
            ..DockerHostTest::default()
        }));
    }
    let client =
        state.read_registry(|reg| reg.docker.get(&id).map(|entry| entry.client.clone()))?;
    let client = client.ok_or_else(|| ApiError::not_found("This Docker host does not exist."))?;
    let result = test(&host.row.name, Ok(client)).await;
    if let Some(collector) = &state.hosts.collector {
        collector.poll_target(&id, unix_now()).await;
    }
    Ok(Json(result))
}

pub(super) async fn remove(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    state.remove_docker_host(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
