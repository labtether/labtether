//! Persistence for IPMI SOL and local hardware serial consoles.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

use aws_lc_rs::digest::{SHA256, digest};
use data_encoding::HEXLOWER;
use labtether_client_core::consoles::{
    CIPHER_SUITE_AUTO, ConsoleDraft, ConsoleKind, ConsoleRecord, ConsoleTest, DEFAULT_IPMI_PORT,
    DEFAULT_SERIAL_BAUD,
};
use labtether_hub_db::pg_consoles::{CONSOLE_SCOPE, PgConsoleRow};
use labtether_hub_db::unix_now;
use serde_json::{Value, json};

use super::validate::{build_saved, ipmi_test_error};
use crate::data_key::KeySlot;
use crate::edits::Editable;
use crate::http_util::{ApiError, random_id};
use crate::ipmi::{IpmiConfig, test_bmc};
use crate::pg_backing::PgHubRepos;
use crate::routes_realtime::RealtimeApiState;

const MAX_CONSOLES: usize = 200;

#[derive(Clone)]
pub(super) struct SavedConsole {
    pub id: String,
    pub kind: ConsoleKind,
    pub name: String,
    pub asset_id: Option<String>,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub cipher_suite: u8,
    pub device_path: String,
    pub baud_rate: u32,
    pub created_by: String,
    pub created_unix: i64,
    pub password: Option<Vec<u8>>,
}

impl fmt::Debug for SavedConsole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedConsole")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("host", &self.host)
            .field("device_path", &self.device_path)
            .field("has_password", &self.password.is_some())
            .finish()
    }
}

impl Editable for SavedConsole {
    fn fields(&self) -> Value {
        let secret_fp = self
            .password
            .as_deref()
            .map(|bytes| HEXLOWER.encode(&digest(&SHA256, bytes).as_ref()[..8]));
        json!([
            self.kind.slug(),
            self.name,
            self.asset_id,
            self.host,
            self.port,
            self.username,
            self.cipher_suite,
            self.device_path,
            self.baud_rate,
            secret_fp,
        ])
    }
}

impl SavedConsole {
    pub(super) fn to_record(&self) -> ConsoleRecord {
        ConsoleRecord {
            id: self.id.clone(),
            kind: self.kind,
            name: self.name.clone(),
            asset_id: self.asset_id.clone(),
            host: self.host.clone(),
            port: self.port,
            username: self.username.clone(),
            cipher_suite: self.cipher_suite,
            device_path: self.device_path.clone(),
            baud_rate: self.baud_rate,
            created_by: self.created_by.clone(),
            created_unix: self.created_unix,
            version: self.version(),
        }
    }

    fn to_row(&self) -> PgConsoleRow {
        PgConsoleRow {
            id: self.id.clone(),
            kind: self.kind.slug().to_owned(),
            name: self.name.clone(),
            asset_id: self.asset_id.clone(),
            host: self.host.clone(),
            port: i32::from(self.port),
            username: self.username.clone(),
            cipher_suite: i32::from(self.cipher_suite),
            device_path: self.device_path.clone(),
            baud_rate: self.baud_rate as i32,
            created_by: self.created_by.clone(),
            created_unix: self.created_unix,
        }
    }
}

/// Shared store and session launcher for IPMI SOL and local hardware serial consoles.
#[derive(Clone)]
pub struct Consoles {
    pg: Option<Arc<PgHubRepos>>,
    key: KeySlot,
    realtime: RealtimeApiState,
    saved: Arc<RwLock<BTreeMap<String, SavedConsole>>>,
}

impl Consoles {
    pub fn new(pg: Option<Arc<PgHubRepos>>, key: KeySlot, realtime: RealtimeApiState) -> Self {
        Self {
            pg,
            key,
            realtime,
            saved: Arc::default(),
        }
    }

    pub(super) fn realtime(&self) -> &RealtimeApiState {
        &self.realtime
    }

    pub fn list(&self) -> Vec<ConsoleRecord> {
        let saved = self.saved.read().unwrap_or_else(PoisonError::into_inner);
        let mut records: Vec<ConsoleRecord> = saved.values().map(SavedConsole::to_record).collect();
        records.sort_by_key(|a| a.name.to_lowercase());
        records
    }

    /// Drops the serial ports of a removed device from memory. A BMC has an address of its own,
    /// so its console stays without the device. The caller has changed the database.
    pub(crate) fn forget_device(&self, device: &str) {
        let mut saved = self.saved.write().unwrap_or_else(PoisonError::into_inner);
        let on_it = |item: &SavedConsole| item.asset_id.as_deref() == Some(device);
        saved.retain(|_, item| item.kind != ConsoleKind::Serial || !on_it(item));
        for item in saved.values_mut().filter(|item| on_it(item)) {
            item.asset_id = None;
        }
    }

    pub(super) fn get_saved(&self, id: &str) -> Result<SavedConsole, ApiError> {
        self.saved
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("This console does not exist."))
    }

    pub(super) fn ipmi_config(&self, item: &SavedConsole) -> Result<IpmiConfig, ApiError> {
        let Some(sealed) = item.password.as_deref() else {
            return Err(ApiError::conflict(
                "This IPMI console has no saved password.",
            ));
        };
        let password = self
            .key
            .get()
            .open(CONSOLE_SCOPE, &item.id, sealed)
            .ok_or_else(|| {
                ApiError::conflict(
                    "This console's password could not be unlocked with the Hub encryption key.",
                )
            })?;
        Ok(IpmiConfig {
            host: item.host.clone(),
            port: item.port,
            username: item.username.clone(),
            password,
            cipher_suite: item.cipher_suite,
        })
    }

    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let rows = pg
            .secrets
            .list_consoles()
            .await
            .map_err(|err| format!("hydrate consoles: {err}"))?;
        let mut loaded = BTreeMap::new();
        for row in rows {
            let Some(kind) = ConsoleKind::parse(&row.kind) else {
                continue;
            };
            let password = pg
                .secrets
                .get_secret(CONSOLE_SCOPE, &row.id)
                .await
                .map_err(|err| format!("hydrate console secret {}: {err}", row.id))?
                .map(|secret| secret.ciphertext);
            loaded.insert(
                row.id.clone(),
                SavedConsole {
                    id: row.id,
                    kind,
                    name: row.name,
                    asset_id: row.asset_id,
                    host: row.host,
                    port: u16::try_from(row.port).unwrap_or(DEFAULT_IPMI_PORT),
                    username: row.username,
                    cipher_suite: u8::try_from(row.cipher_suite).unwrap_or(CIPHER_SUITE_AUTO),
                    device_path: row.device_path,
                    baud_rate: u32::try_from(row.baud_rate).unwrap_or(DEFAULT_SERIAL_BAUD),
                    created_by: row.created_by,
                    created_unix: row.created_unix,
                    password,
                },
            );
        }
        *self.saved.write().unwrap_or_else(PoisonError::into_inner) = loaded;
        Ok(())
    }

    pub(super) async fn add(
        &self,
        actor: &str,
        draft: ConsoleDraft,
    ) -> Result<ConsoleRecord, ApiError> {
        let count = self
            .saved
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        if count >= MAX_CONSOLES {
            return Err(ApiError::conflict("The Hub cannot store more consoles."));
        }
        let kind = draft
            .kind
            .ok_or_else(|| ApiError::bad_request("Choose IPMI SOL or Serial port.").at("kind"))?;
        let id = random_id("con");
        let (mut entry, raw_password) = build_saved(&id, kind, actor, unix_now(), None, &draft)?;
        let sealed_bytes = match raw_password {
            Some(pass) => {
                let sealed = self
                    .key
                    .get()
                    .seal(CONSOLE_SCOPE, &id, &pass)
                    .map_err(ApiError::conflict)?;
                entry.password = Some(sealed.clone());
                Some(sealed)
            }
            None => None,
        };
        if let Some(pg) = &self.pg {
            pg.secrets
                .insert_console(&entry.to_row(), sealed_bytes.as_deref())
                .await
                .map_err(|err| ApiError::internal(format!("save console: {err}")))?;
        }
        let record = entry.to_record();
        self.saved
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, entry);
        self.realtime
            .audit()
            .record_for(actor, "console.added", &record.name, "applied", "")
            .await;
        Ok(record)
    }

    pub(super) async fn change(
        &self,
        actor: &str,
        id: &str,
        draft: ConsoleDraft,
    ) -> Result<ConsoleRecord, ApiError> {
        let existing = self.get_saved(id)?;
        let seen = draft.version.as_deref().unwrap_or("");
        existing.check_version(seen, "console")?;
        let (mut updated, raw_password) = build_saved(
            id,
            existing.kind,
            &existing.created_by,
            existing.created_unix,
            Some(&existing),
            &draft,
        )?;
        let sealed_bytes = match raw_password {
            Some(pass) => {
                let sealed = self
                    .key
                    .get()
                    .seal(CONSOLE_SCOPE, id, &pass)
                    .map_err(ApiError::conflict)?;
                updated.password = Some(sealed.clone());
                Some(sealed)
            }
            None => {
                updated.password = existing.password.clone();
                None
            }
        };
        if let Some(pg) = &self.pg {
            pg.secrets
                .update_console(&updated.to_row(), sealed_bytes.as_deref(), unix_now())
                .await
                .map_err(|err| ApiError::internal(format!("update console: {err}")))?;
        }
        let record = updated.to_record();
        {
            let mut map = self.saved.write().unwrap_or_else(PoisonError::into_inner);
            let Some(current) = map.get(id) else {
                return Err(ApiError::not_found("This console does not exist."));
            };
            current.check_version(seen, "console")?;
            map.insert(id.to_owned(), updated);
        }
        self.realtime
            .audit()
            .record_for(actor, "console.changed", &record.name, "applied", "")
            .await;
        Ok(record)
    }

    pub(super) async fn remove(&self, actor: &str, id: &str) -> Result<(), ApiError> {
        let existing = self.get_saved(id)?;
        if let Some(pg) = &self.pg {
            pg.secrets
                .delete_console(id)
                .await
                .map_err(|err| ApiError::internal(format!("delete console: {err}")))?;
        }
        self.saved
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        self.realtime
            .audit()
            .record_for(actor, "console.removed", &existing.name, "applied", "")
            .await;
        Ok(())
    }

    pub(super) async fn test(
        &self,
        id: Option<&str>,
        draft: ConsoleDraft,
    ) -> Result<ConsoleTest, ApiError> {
        let existing = match id {
            Some(id) => Some(self.get_saved(id)?),
            None => None,
        };
        let kind = draft
            .kind
            .or_else(|| existing.as_ref().map(|e| e.kind))
            .ok_or_else(|| ApiError::bad_request("Choose IPMI SOL or Serial port.").at("kind"))?;
        let (candidate, new_password) =
            build_saved(id.unwrap_or("test"), kind, "", 0, existing.as_ref(), &draft)?;
        match kind {
            ConsoleKind::IpmiSol => {
                let password = match new_password {
                    Some(pw) => pw,
                    None => {
                        let Some(saved) = existing.as_ref() else {
                            return Err(
                                ApiError::bad_request("Enter the BMC password.").at("password")
                            );
                        };
                        self.ipmi_config(saved)?.password
                    }
                };
                let cfg = IpmiConfig {
                    host: candidate.host,
                    port: candidate.port,
                    username: candidate.username,
                    password,
                    cipher_suite: candidate.cipher_suite,
                };
                Ok(match test_bmc(&cfg).await {
                    Ok(info) => ConsoleTest {
                        ok: true,
                        found: Some(format!(
                            "IPMI {} ({}), firmware {}.{:02x}",
                            info.ipmi_version,
                            info.suite.label(),
                            info.firmware_major,
                            info.firmware_minor_bcd
                        )),
                        error: None,
                        field: None,
                        cipher_suite: Some(info.suite.id()),
                    },
                    Err(err) => ipmi_test_error(err),
                })
            }
            ConsoleKind::Serial => {
                let asset_id = candidate.asset_id.unwrap_or_default();
                if self.realtime.agents().connection(&asset_id).is_none() {
                    return Ok(ConsoleTest {
                        ok: false,
                        found: None,
                        error: Some(format!("{asset_id} is not connected.")),
                        field: Some("asset_id".to_owned()),
                        cipher_suite: None,
                    });
                }
                Ok(ConsoleTest {
                    ok: true,
                    found: Some(format!(
                        "{} at {} baud on {asset_id}",
                        candidate.device_path, candidate.baud_rate
                    )),
                    error: None,
                    field: None,
                    cipher_suite: None,
                })
            }
        }
    }
}
