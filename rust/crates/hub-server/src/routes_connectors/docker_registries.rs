//! Private Docker registries saved on the Hub: list, add, update, remove, and lookup for
//! image pulls and Compose stacks. Passwords are sealed with AES-256-GCM and never returned.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::container_spec::registry_server;
use labtether_client_core::docker_registries::{DockerRegistryRecord, NewDockerRegistry};
use labtether_connector_docker::{ImageReference, RegistryCredentials};
use labtether_hub_db::pg_docker_registries::{DOCKER_REGISTRY_SCOPE, PgDockerRegistryRow};
use labtether_hub_db::unix_now;
use labtether_protocol::{MAX_STACK_REGISTRIES, RegistryAuth};
use tokio::sync::Mutex as AsyncMutex;

use super::errors::ApiError;
use super::{ConnectorsApiState, MAX_REQUEST_BYTES, read_json_body, require_bearer};
use crate::access;
use crate::data_key::KeySlot;

const MAX_NAME_CHARS: usize = 64;
const MAX_USERNAME_CHARS: usize = 128;
const MAX_PASSWORD_BYTES: usize = 8 * 1024;

#[derive(Clone)]
struct SavedRegistry {
    row: PgDockerRegistryRow,
    password: Option<String>,
    problem: Option<String>,
}

impl fmt::Debug for SavedRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedRegistry")
            .field("row", &self.row)
            .field("has_password", &self.password.is_some())
            .field("problem", &self.problem)
            .finish()
    }
}

#[derive(Clone, Default)]
pub(super) struct DockerRegistries {
    key: KeySlot,
    saved: Arc<RwLock<BTreeMap<String, SavedRegistry>>>,
    /// Registries are added, updated and removed one at a time.
    changes: Arc<AsyncMutex<()>>,
}

impl DockerRegistries {
    pub(super) fn set_key(&mut self, key: KeySlot) {
        self.key = key;
    }

    fn all(&self) -> Vec<SavedRegistry> {
        let saved = self.saved.read().unwrap_or_else(PoisonError::into_inner);
        saved.values().cloned().collect()
    }

    fn find(&self, id: &str) -> Result<SavedRegistry, ApiError> {
        let saved = self.saved.read().unwrap_or_else(PoisonError::into_inner);
        saved
            .get(id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("This Docker registry does not exist."))
    }

    fn put(&self, entry: SavedRegistry) {
        let mut saved = self.saved.write().unwrap_or_else(PoisonError::into_inner);
        saved.insert(entry.row.id.clone(), entry);
    }

    fn delete(&self, id: &str) {
        let mut saved = self.saved.write().unwrap_or_else(PoisonError::into_inner);
        saved.remove(id);
    }
}

impl ConnectorsApiState {
    /// Loads saved Docker registries and unseals their passwords after a Hub start.
    pub(super) async fn load_docker_registries(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let rows = pg
            .secrets
            .list_docker_registries()
            .await
            .map_err(|err| format!("hydrate Docker registries: {err}"))?;
        for row in rows {
            let sealed = pg
                .secrets
                .get_secret(DOCKER_REGISTRY_SCOPE, &row.id)
                .await
                .map_err(|err| format!("hydrate Docker registries: {err}"))?;
            let password = sealed.and_then(|sealed| {
                self.registries
                    .key
                    .get()
                    .open(DOCKER_REGISTRY_SCOPE, &row.id, &sealed.ciphertext)
            });
            let problem = if password.is_none() {
                let message = format!(
                    "The saved password of {} cannot be read, because the Hub's encryption key is \
                     missing or has changed. Put the old key back and restart the Hub, or save \
                     the password again.",
                    row.name
                );
                eprintln!("labtether-hub: Docker registry {}: {message}", row.id);
                Some(message)
            } else {
                None
            };
            self.registries.put(SavedRegistry {
                row,
                password,
                problem,
            });
        }
        Ok(())
    }

    /// Returns credentials for the registry that owns `image`, if one is saved and readable.
    pub(crate) fn registry_auth_for_image(
        &self,
        image: &ImageReference,
    ) -> Option<RegistryCredentials> {
        let server = image.registry();
        let saved = self
            .registries
            .saved
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        saved.values().find_map(|entry| {
            let password = entry.password.as_ref()?;
            (entry.row.server == server).then(|| RegistryCredentials {
                server: entry.row.server.clone(),
                username: entry.row.username.clone(),
                password: password.clone(),
            })
        })
    }

    /// Returns all readable saved registry credentials for ephemeral Compose runs on an agent.
    pub(crate) fn stack_registry_auth(&self) -> Vec<RegistryAuth> {
        let saved = self
            .registries
            .saved
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        saved
            .values()
            .filter_map(|entry| {
                let password = entry.password.as_ref()?;
                Some(RegistryAuth {
                    server: entry.row.server.clone(),
                    username: entry.row.username.clone(),
                    password: password.clone(),
                })
            })
            .take(MAX_STACK_REGISTRIES)
            .collect()
    }

    async fn add_docker_registry(
        &self,
        new: NewDockerRegistry,
    ) -> Result<DockerRegistryRecord, ApiError> {
        let _one_at_a_time = self.registries.changes.lock().await;
        let name = checked_name(&new.name)?;
        let server = registry_server(&new.server).map_err(ApiError::bad_request)?;
        let username = checked_username(&new.username)?;
        let password = checked_password(new.password.as_deref())?;
        let known = self.registries.all();
        if known.len() >= MAX_STACK_REGISTRIES {
            return Err(ApiError::conflict(format!(
                "You can save at most {MAX_STACK_REGISTRIES} Docker registries."
            )));
        }
        if let Some(same) = known
            .iter()
            .find(|item| item.row.name.eq_ignore_ascii_case(&name) || item.row.server == server)
        {
            return Err(ApiError::conflict(format!(
                "{} for {} was already added.",
                same.row.name, same.row.server
            )));
        }
        let id = free_id(&name, &known);
        let sealed = self
            .registries
            .key
            .get()
            .seal(DOCKER_REGISTRY_SCOPE, &id, &password)
            .map_err(ApiError::conflict)?;
        let row = PgDockerRegistryRow {
            id,
            name,
            server,
            username,
            created_by: access::actor(),
            created_unix: unix_now(),
        };
        if let Some(pg) = &self.pg {
            pg.secrets
                .insert_docker_registry(&row, &sealed)
                .await
                .map_err(|err| not_saved(&row.id, err))?;
        }
        let entry = SavedRegistry {
            row: row.clone(),
            password: Some(password),
            problem: None,
        };
        self.registries.put(entry.clone());
        self.audit
            .record("docker.registry.added", &row.name, "applied", &row.server)
            .await;
        Ok(record(entry))
    }

    async fn update_docker_registry(
        &self,
        id: &str,
        update: NewDockerRegistry,
    ) -> Result<DockerRegistryRecord, ApiError> {
        let _one_at_a_time = self.registries.changes.lock().await;
        let current = self.registries.find(id)?;
        let name = checked_name(&update.name)?;
        let server = registry_server(&update.server).map_err(ApiError::bad_request)?;
        let username = checked_username(&update.username)?;
        let known = self.registries.all();
        if let Some(same) = known.iter().find(|item| {
            item.row.id != id
                && (item.row.name.eq_ignore_ascii_case(&name) || item.row.server == server)
        }) {
            return Err(ApiError::conflict(format!(
                "{} for {} was already added.",
                same.row.name, same.row.server
            )));
        }
        let (password, sealed, problem) = match update.password.as_deref() {
            Some(raw) if !raw.is_empty() => {
                let checked = checked_password(Some(raw))?;
                let sealed = self
                    .registries
                    .key
                    .get()
                    .seal(DOCKER_REGISTRY_SCOPE, id, &checked)
                    .map_err(ApiError::conflict)?;
                (Some(checked), Some(sealed), None)
            }
            _ => {
                if current.password.is_none() {
                    return Err(ApiError::bad_request("Enter a password or access token."));
                }
                (current.password, None, current.problem)
            }
        };
        let row = PgDockerRegistryRow {
            id: current.row.id,
            name,
            server,
            username,
            created_by: current.row.created_by,
            created_unix: current.row.created_unix,
        };
        if let Some(pg) = &self.pg {
            pg.secrets
                .update_docker_registry(&row, sealed.as_deref(), unix_now())
                .await
                .map_err(|err| not_saved(&row.id, err))?;
        }
        let entry = SavedRegistry {
            row: row.clone(),
            password,
            problem,
        };
        self.registries.put(entry.clone());
        self.audit
            .record("docker.registry.updated", &row.name, "applied", &row.server)
            .await;
        Ok(record(entry))
    }

    async fn remove_docker_registry(&self, id: &str) -> Result<(), ApiError> {
        let _one_at_a_time = self.registries.changes.lock().await;
        let entry = self.registries.find(id)?;
        if let Some(pg) = &self.pg {
            pg.secrets
                .delete_docker_registry(id)
                .await
                .map_err(|err| not_saved(id, err))?;
        }
        self.registries.delete(id);
        self.audit
            .record(
                "docker.registry.removed",
                &entry.row.name,
                "applied",
                &entry.row.server,
            )
            .await;
        Ok(())
    }
}

fn record(entry: SavedRegistry) -> DockerRegistryRecord {
    DockerRegistryRecord {
        id: entry.row.id,
        name: entry.row.name,
        server: entry.row.server,
        username: entry.row.username,
        created_by: entry.row.created_by,
        created_unix: entry.row.created_unix,
        problem: entry.problem,
    }
}

fn checked_name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request("Give the Docker registry a name."));
    }
    if name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(ApiError::bad_request(format!(
            "The name can have at most {MAX_NAME_CHARS} characters, on one line."
        )));
    }
    Ok(name.to_owned())
}

fn checked_username(username: &str) -> Result<String, ApiError> {
    let username = username.trim();
    if username.is_empty() {
        return Err(ApiError::bad_request("Enter a username for this registry."));
    }
    if username.chars().count() > MAX_USERNAME_CHARS || username.chars().any(char::is_control) {
        return Err(ApiError::bad_request(format!(
            "The username can have at most {MAX_USERNAME_CHARS} characters, on one line."
        )));
    }
    Ok(username.to_owned())
}

fn checked_password(password: Option<&str>) -> Result<String, ApiError> {
    let Some(password) = password.filter(|raw| !raw.trim().is_empty()) else {
        return Err(ApiError::bad_request("Enter a password or access token."));
    };
    if password.len() > MAX_PASSWORD_BYTES || password.contains('\0') {
        return Err(ApiError::bad_request(
            "The password or access token is too long or invalid.",
        ));
    }
    Ok(password.to_owned())
}

fn free_id(name: &str, known: &[SavedRegistry]) -> String {
    let words: Vec<String> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let base = if words.is_empty() {
        "registry".to_owned()
    } else {
        words.join("-")
    };
    let taken = |id: &str| known.iter().any(|entry| entry.row.id == id);
    if !taken(&base) {
        return base;
    }
    (2_u32..)
        .map(|number| format!("{base}-{number}"))
        .find(|id| !taken(id))
        .unwrap_or(base)
}

fn not_saved(id: &str, err: impl fmt::Display) -> ApiError {
    eprintln!("labtether-hub: Docker registry {id} not saved: {err}");
    ApiError::internal("The Hub could not save this. Try again.")
}

pub(super) async fn list(
    State(state): State<ConnectorsApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<DockerRegistryRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    if state.demo_data().is_some() {
        return Ok(Json(Vec::new()));
    }
    let items = state.registries.all().into_iter().map(record).collect();
    Ok(Json(items))
}

pub(super) async fn add(
    State(state): State<ConnectorsApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<DockerRegistryRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let new = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let added = state.add_docker_registry(new).await?;
    Ok((StatusCode::CREATED, Json(added)))
}

pub(super) async fn update(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<DockerRegistryRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    let changed = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let updated = state.update_docker_registry(&id, changed).await?;
    Ok(Json(updated))
}

pub(super) async fn remove(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    state.remove_docker_registry(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
