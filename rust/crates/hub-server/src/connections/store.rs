//! The connections that an admin saved: in the database, in memory, and with the worker that
//! asks them every minute.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Instant;

use labtether_client_core::connections::{
    ConnectionDraft, ConnectionKind, ConnectionRecord, ConnectionTest,
};
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::groups::GroupManager;
use labtether_hub_db::pg_connections::{CONNECTION_SCOPE, PgConnectionRow};
use labtether_hub_db::unix_now;
use labtether_pq_crypto::{CertFingerprint, root_cert_store_from_pem};
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

use super::access::{Access, Trust, address_text, read_address};
use super::{Problem, discover};
use crate::audit_log::AuditLog;
use crate::daemons::collector::{CollectorSupervisor, ConnectionTarget};
use crate::data_key::KeySlot;
use crate::edits::{Editable, changed, changes, not_saved, optional, renamed, required};
use crate::http_util::{ApiError, random_id};
use crate::pg_backing::PgHubRepos;

const NOT_FOUND: &str = "This connection no longer exists.";
const APPLIED: &str = "applied";
const MAX_CONNECTIONS: usize = 100;
const MAX_NAME: usize = 64;
const MAX_ADDRESS: usize = 512;
const MAX_TOKEN_ID: usize = 200;
const MAX_SECRET: usize = 1_024;

impl Editable for PgConnectionRow {
    fn fields(&self) -> Value {
        json!([
            self.name,
            self.address,
            self.token_id,
            self.ca_cert_pem,
            self.fingerprint
        ])
    }
}

#[derive(Debug, Clone)]
struct Saved {
    row: PgConnectionRow,
    kind: ConnectionKind,
    /// Or why the Hub cannot use what it saved.
    access: Result<Access, String>,
}

impl Saved {
    fn target(&self, access: Access) -> ConnectionTarget {
        ConnectionTarget {
            id: self.row.id.clone(),
            name: self.row.name.clone(),
            access,
        }
    }
}

struct Inner {
    api_tokens: Arc<TokenRegistry>,
    pg: Option<Arc<PgHubRepos>>,
    audit: AuditLog,
    key: KeySlot,
    collector: CollectorSupervisor,
    groups: Arc<RwLock<GroupManager>>,
    saved: RwLock<BTreeMap<String, Saved>>,
    /// Connections are added, changed and removed one at a time.
    changes: AsyncMutex<()>,
}

/// Shared handle on every connection.
#[derive(Clone)]
pub struct Connections(Arc<Inner>);

impl Connections {
    pub fn new(
        api_tokens: Arc<TokenRegistry>,
        pg: Option<Arc<PgHubRepos>>,
        audit: AuditLog,
        key: KeySlot,
        collector: CollectorSupervisor,
        groups: Arc<RwLock<GroupManager>>,
    ) -> Self {
        Self(Arc::new(Inner {
            api_tokens,
            pg,
            audit,
            key,
            collector,
            groups,
            saved: RwLock::default(),
            changes: AsyncMutex::default(),
        }))
    }

    pub(super) fn api_tokens(&self) -> &TokenRegistry {
        &self.0.api_tokens
    }

    pub(super) fn audit(&self) -> &AuditLog {
        &self.0.audit
    }

    pub(super) fn collector(&self) -> &CollectorSupervisor {
        &self.0.collector
    }

    pub(super) fn groups(&self) -> &RwLock<GroupManager> {
        &self.0.groups
    }

    fn all(&self) -> Vec<Saved> {
        let saved = self.0.saved.read().unwrap_or_else(PoisonError::into_inner);
        saved.values().cloned().collect()
    }

    fn find(&self, id: &str) -> Result<Saved, ApiError> {
        let saved = self.0.saved.read().unwrap_or_else(PoisonError::into_inner);
        let found = saved.get(id).cloned();
        found.ok_or_else(|| ApiError::not_found(NOT_FOUND))
    }

    fn put(&self, item: Saved) {
        if let Ok(access) = &item.access {
            self.collector()
                .register_connection(item.target(access.clone()));
        }
        let mut saved = self.0.saved.write().unwrap_or_else(PoisonError::into_inner);
        saved.insert(item.row.id.clone(), item);
    }

    /// Name and access of a saved connection.
    pub(super) fn access(&self, id: &str) -> Result<(String, Access), ApiError> {
        let saved = self.find(id)?;
        let access = saved.access.map_err(ApiError::conflict)?;
        Ok((saved.row.name, access))
    }

    pub(super) fn list(&self) -> Vec<ConnectionRecord> {
        let mut records: Vec<_> = self.all().into_iter().map(|it| self.record(it)).collect();
        records.sort_by_cached_key(|it| (it.name.to_lowercase(), it.id.clone()));
        records
    }

    fn record(&self, saved: Saved) -> ConnectionRecord {
        let mut statuses = self.collector().list_statuses().into_iter();
        let last = statuses.find(|status| status.id == saved.row.id);
        let problem = saved.access.err();
        ConnectionRecord {
            version: saved.row.version(),
            kind: saved.kind,
            reachable: match &problem {
                Some(_) => Some(false),
                None => last.as_ref().map(|last| last.ok),
            },
            checked_unix: last.as_ref().map(|last| last.checked_unix),
            error: problem.or_else(|| last.and_then(|last| last.last_error)),
            found: self.collector().inventory().words(&saved.row.id),
            id: saved.row.id,
            name: saved.row.name,
            address: saved.row.address,
            token_id: saved.row.token_id,
            ca_cert_pem: saved.row.ca_cert_pem,
            fingerprint: saved.row.fingerprint,
            created_by: saved.row.created_by,
            created_unix: saved.row.created_unix,
        }
    }

    /// Loads the saved connections after a start.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.0.pg else {
            return Ok(());
        };
        let failed = |err| format!("hydrate connections: {err}");
        for row in pg.secrets.list_connections().await.map_err(failed)? {
            let Some(kind) = ConnectionKind::parse(&row.kind) else {
                eprintln!("labtether-hub: connection {}: unknown kind", row.id);
                continue;
            };
            let sealed = pg.secrets.get_secret(CONNECTION_SCOPE, &row.id).await;
            let sealed = sealed.map_err(failed)?;
            let secret = sealed.and_then(|sealed| {
                let key = self.0.key.get();
                key.open(CONNECTION_SCOPE, &row.id, &sealed.ciphertext)
            });
            let access = match secret {
                Some(secret) => saved_access(kind, &row, secret),
                None => Err(
                    "The saved credential cannot be read, because the Hub's encryption key is missing or has changed. Put the old key back and restart the Hub, or enter the credential again."
                        .to_owned(),
                ),
            };
            self.put(Saved { row, kind, access });
        }
        Ok(())
    }

    /// Tries a connection. Without a draft it asks the saved one again and keeps the answer.
    pub(super) async fn test(
        &self,
        id: Option<&str>,
        draft: ConnectionDraft,
    ) -> Result<ConnectionTest, ApiError> {
        let before = id.map(|id| self.find(id)).transpose()?;
        let again = !draft.changes_access();
        let access = match &before {
            Some(saved) if again => saved.access.clone().map_err(ApiError::conflict)?,
            _ => read_access(before.as_ref(), &draft)?,
        };
        let (started, now) = (Instant::now(), unix_now());
        let place = before.as_ref().map_or("", |saved| &saved.row.id);
        let name = match &before {
            Some(saved) => saved.row.name.clone(),
            None => access.host().to_owned(),
        };
        let answer = discover(&access, place, &name, now).await;
        let test = match &answer {
            Ok(discovery) => ConnectionTest {
                ok: true,
                found: Some(discovery.found.words.clone()),
                ..ConnectionTest::default()
            },
            Err(problem) => ConnectionTest {
                error: Some(problem.why.clone()),
                field: Some(problem.field.to_owned()),
                fingerprint: problem.shown.map(|shown| shown.to_string()),
                ..ConnectionTest::default()
            },
        };
        if let Some(saved) = before.filter(|_| again) {
            let (target, latency) = (saved.target(access), started.elapsed().as_millis());
            self.collector().keep(&target, answer, latency, now).await;
        }
        Ok(test)
    }

    /// Checks a new connection and saves it when it answers.
    pub(super) async fn add(
        &self,
        actor: &str,
        draft: ConnectionDraft,
    ) -> Result<ConnectionRecord, ApiError> {
        let _one_at_a_time = self.0.changes.lock().await;
        let name = read_name(draft.name.as_deref().unwrap_or_default())?;
        let access = read_access(None, &draft)?;
        let id = random_id("link");
        self.check_free(&id, &name, &access)?;
        if self.all().len() >= MAX_CONNECTIONS {
            let why = format!("The Hub can keep at most {MAX_CONNECTIONS} connections.");
            return Err(ApiError::conflict(why));
        }
        let sealed = self.seal(&id, &access)?;
        let saved = Saved {
            row: PgConnectionRow {
                id,
                kind: access.kind.slug().to_owned(),
                name,
                address: address_text(&access.address),
                created_by: actor.to_owned(),
                created_unix: unix_now(),
                token_id: access.token_id.clone(),
                ca_cert_pem: ca_of(&access.trust),
                fingerprint: pin_of(&access.trust),
            },
            kind: access.kind,
            access: Ok(access.clone()),
        };
        let started = Instant::now();
        let (id, name, now) = (&saved.row.id, &saved.row.name, unix_now());
        let answer = discover(&access, id, name, now).await.map_err(refusal)?;
        if let Some(pg) = &self.0.pg {
            let stored = pg.secrets.insert_connection(&saved.row, &sealed).await;
            stored.map_err(not_saved)?;
        }
        self.put(saved.clone());
        let (target, latency) = (saved.target(access), started.elapsed().as_millis());
        self.collector()
            .keep(&target, Ok(answer), latency, now)
            .await;
        let detail = format!("{} at {}", saved.kind.label(), saved.row.address);
        self.audit()
            .record_for(actor, "connection.added", &saved.row.name, APPLIED, &detail)
            .await;
        Ok(self.record(saved))
    }

    pub(super) async fn change(
        &self,
        actor: &str,
        id: &str,
        draft: ConnectionDraft,
    ) -> Result<ConnectionRecord, ApiError> {
        let _one_at_a_time = self.0.changes.lock().await;
        let before = self.find(id)?;
        let seen = draft.version.as_deref().unwrap_or_default();
        before.row.check_version(seen, "connection")?;
        let mut after = before.clone();
        if let Some(name) = &draft.name {
            after.row.name = read_name(name)?;
        }
        let mut answer = None;
        let mut sealed = None;
        if draft.changes_access() {
            let access = read_access(Some(&before), &draft)?;
            after.row.address = address_text(&access.address);
            after.row.token_id.clone_from(&access.token_id);
            after.row.ca_cert_pem = ca_of(&access.trust);
            after.row.fingerprint = pin_of(&access.trust);
            self.check_free(id, &after.row.name, &access)?;
            if draft.secret.is_some() {
                sealed = Some(self.seal(id, &access)?);
            }
            let (started, now) = (Instant::now(), unix_now());
            let found = discover(&access, id, &after.row.name, now).await;
            let found = found.map_err(refusal)?;
            answer = Some((found, started.elapsed().as_millis(), now));
            after.access = Ok(access);
        } else if after.row.name != before.row.name {
            self.check_name(id, &after.row.name)?;
        }
        if let Some(pg) = &self.0.pg {
            let secrets = &pg.secrets;
            let stored = secrets.update_connection(&after.row, sealed.as_deref(), unix_now());
            stored.await.map_err(not_saved)?;
        }
        self.put(after.clone());
        if let (Some((found, latency, now)), Ok(access)) = (answer, &after.access) {
            let target = after.target(access.clone());
            self.collector()
                .keep(&target, Ok(found), latency, now)
                .await;
        }
        let (old, new) = (&before.row, &after.row);
        let trust = |row: &PgConnectionRow| (row.ca_cert_pem.clone(), row.fingerprint.clone());
        let detail = changes([
            renamed(&old.name, &new.name),
            (old.address != new.address).then(|| {
                format!(
                    "Changed the address from {} to {}.",
                    old.address, new.address
                )
            }),
            changed(&old.token_id, &new.token_id, "the token ID"),
            sealed
                .is_some()
                .then(|| "Changed the credential.".to_owned()),
            changed(&trust(old), &trust(new), "which certificate is trusted"),
        ]);
        self.audit()
            .record_for(actor, "connection.changed", &new.name, APPLIED, &detail)
            .await;
        Ok(self.record(after))
    }

    pub(super) async fn remove(&self, actor: &str, id: &str) -> Result<(), ApiError> {
        let _one_at_a_time = self.0.changes.lock().await;
        let old = self.find(id)?;
        if let Some(pg) = &self.0.pg {
            let deleted = pg.secrets.delete_connection(id).await;
            deleted.map_err(not_saved)?;
        }
        {
            let mut saved = self.0.saved.write().unwrap_or_else(PoisonError::into_inner);
            saved.remove(id);
        }
        let removed = self.collector().remove_connection(id, old.kind).await;
        removed.map_err(not_saved)?;
        let detail = format!("{} at {}", old.kind.label(), old.row.address);
        self.audit()
            .record_for(actor, "connection.removed", &old.row.name, APPLIED, &detail)
            .await;
        Ok(())
    }

    fn seal(&self, id: &str, access: &Access) -> Result<Vec<u8>, ApiError> {
        let key = self.0.key.get();
        key.seal(CONNECTION_SCOPE, id, &access.secret)
            .map_err(ApiError::conflict)
    }

    fn check_name(&self, id: &str, name: &str) -> Result<(), ApiError> {
        let mut others = self.all().into_iter().filter(|it| it.row.id != id);
        if others.any(|it| it.row.name.eq_ignore_ascii_case(name)) {
            let why = "Another connection has this name.";
            return Err(ApiError::conflict(why).at("name"));
        }
        Ok(())
    }

    /// The same server twice would show every device twice.
    fn check_free(&self, id: &str, name: &str, access: &Access) -> Result<(), ApiError> {
        self.check_name(id, name)?;
        let address = address_text(&access.address);
        let mut others = self.all().into_iter().filter(|it| it.row.id != id);
        if let Some(same) = others.find(|it| it.row.address == address) {
            let why = format!("{} already uses this address.", same.row.name);
            return Err(ApiError::conflict(why).at("address"));
        }
        Ok(())
    }
}

fn refusal(problem: Problem) -> ApiError {
    ApiError::bad_gateway(problem.why).at(problem.field)
}

fn ca_of(trust: &Trust) -> Option<String> {
    match trust {
        Trust::Ca(pem) => Some(pem.clone()),
        _ => None,
    }
}

fn pin_of(trust: &Trust) -> Option<String> {
    match trust {
        Trust::Pinned(pinned) => Some(pinned.to_string()),
        _ => None,
    }
}

fn saved_access(
    kind: ConnectionKind,
    row: &PgConnectionRow,
    secret: String,
) -> Result<Access, String> {
    let trust = read_trust(row.ca_cert_pem.as_deref(), row.fingerprint.as_deref());
    Ok(Access {
        kind,
        address: read_address(kind, &row.address).map_err(|problem| problem.why)?,
        token_id: row.token_id.clone(),
        secret,
        trust: trust.map_err(|err| err.message().to_owned())?,
    })
}

fn read_name(name: &str) -> Result<String, ApiError> {
    let name = required(name, "name", "a name", MAX_NAME)?;
    if name.chars().any(char::is_control) {
        return Err(ApiError::bad_request("Use one line for the name.").at("name"));
    }
    Ok(name)
}

/// Puts what the draft says over what is saved.
fn read_access(before: Option<&Saved>, draft: &ConnectionDraft) -> Result<Access, ApiError> {
    let wrong = |field, why: &str| ApiError::bad_request(why).at(field);
    let kind = match (before, draft.kind) {
        (Some(saved), None) => saved.kind,
        (Some(saved), Some(kind)) if saved.kind == kind => kind,
        (Some(_), Some(_)) => return Err(wrong("kind", "Add a new connection for this.")),
        (None, kind) => kind.ok_or_else(|| wrong("kind", "Say what this connects to."))?,
    };
    let row = before.map(|saved| &saved.row);
    let pick = |new: &Option<String>, old: Option<&String>| {
        let old = || old.cloned().unwrap_or_default();
        new.clone().unwrap_or_else(old)
    };
    let address = pick(&draft.address, row.map(|row| &row.address));
    let address = optional(&address, "address", MAX_ADDRESS)?;
    let address = read_address(kind, &address).map_err(|it| wrong(it.field, &it.why))?;
    let token_id = if kind.has_token_id() {
        let typed = pick(&draft.token_id, row.map(|row| &row.token_id));
        read_token_id(&optional(&typed, "token_id", MAX_TOKEN_ID)?)?
    } else {
        String::new()
    };
    let typed = draft.secret.as_deref().unwrap_or_default();
    let typed = optional(typed, "secret", MAX_SECRET)?;
    let secret = if !typed.is_empty() {
        typed
    } else if let Some(saved) = before {
        let same_place = saved.row.address == address_text(&address);
        let known = saved.access.as_ref().ok().filter(|_| same_place);
        // Else a wrong address would get to read the saved one.
        let why = "Enter it again. The saved one belongs to the saved address.";
        known.ok_or_else(|| wrong("secret", why))?.secret.clone()
    } else {
        let why = if kind.has_token_id() {
            "Enter the secret of the token."
        } else {
            "Enter the API key."
        };
        return Err(wrong("secret", why));
    };
    let ca = pick(
        &draft.ca_cert_pem,
        row.and_then(|row| row.ca_cert_pem.as_ref()),
    );
    let pin = pick(
        &draft.fingerprint,
        row.and_then(|row| row.fingerprint.as_ref()),
    );
    Ok(Access {
        kind,
        address,
        token_id,
        secret,
        trust: read_trust(Some(&ca), Some(&pin))?,
    })
}

/// `labtether@pve!hub`: a user, their realm, and the name of the token.
fn read_token_id(typed: &str) -> Result<String, ApiError> {
    let parts = typed
        .split_once('!')
        .and_then(|(user, name)| Some((user.rsplit_once('@')?, name)));
    let is_token = parts.is_some_and(|((user, realm), name)| ![user, realm, name].contains(&""));
    if !is_token || typed.contains(|c: char| c.is_whitespace() || c.is_control() || c == ':') {
        let why = "A token ID looks like labtether@pve!hub.";
        return Err(ApiError::bad_request(why).at("token_id"));
    }
    Ok(typed.to_owned())
}

fn read_trust(ca: Option<&str>, pin: Option<&str>) -> Result<Trust, ApiError> {
    let clean = |text: Option<&str>| {
        let text = text.unwrap_or_default().trim().to_owned();
        (!text.is_empty()).then_some(text)
    };
    let wrong = |field, why: &str| Err(ApiError::bad_request(why).at(field));
    match (clean(ca), clean(pin)) {
        (None, None) => Ok(Trust::Known),
        (Some(_), Some(_)) => wrong(
            "fingerprint",
            "Use a CA certificate or a fingerprint, not both.",
        ),
        (None, Some(pin)) => match CertFingerprint::parse(&pin) {
            Some(pinned) => Ok(Trust::Pinned(pinned)),
            None => wrong("fingerprint", "A SHA-256 fingerprint has 64 hex digits."),
        },
        // The CA is shown to every admin, so no key may be in it.
        (Some(pem), None) if pem.contains("PRIVATE KEY") => wrong(
            "ca_cert_pem",
            "This also holds a private key. Use only the certificate.",
        ),
        (Some(pem), None) => match root_cert_store_from_pem(pem.as_bytes()) {
            Ok(_) => Ok(Trust::Ca(pem)),
            Err(_) => wrong("ca_cert_pem", "This is not a PEM certificate."),
        },
    }
}
