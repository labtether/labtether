//! Connections to Proxmox VE, Portainer, TrueNAS and Proxmox Backup Server, with their secrets.

use data_encoding::HEXLOWER;
use labtether_client_core::connections::{ConnectionDraft, ConnectionKind};
use labtether_hub_db::pg_connections::CONNECTION_SCOPE;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::old_hub::{OldHub, or_empty, unix};
use super::report::{INSTALL_AGENT, Section, shown};
use super::{Plan, sealed_row};
use crate::connections::check_moved;
use crate::data_key::DataKey;

const MOST: usize = 100;
const LONGEST_NAME: usize = 64;
const ADD: &str = "Add the connection on the Settings page";

#[derive(Deserialize)]
struct OldCollector {
    id: String,
    asset_id: String,
    kind: String,
    #[serde(deserialize_with = "or_empty")]
    config: Map<String, Value>,
    enabled: bool,
    created: Option<i64>,
    asset_name: String,
    credential: Option<String>,
    credential_kind: Option<String>,
    credential_user: Option<String>,
    credential_token_id: Option<String>,
    sealed: Option<String>,
}

/// A connection that moves, and how 2.0 marked the devices it found.
pub(super) struct Link {
    pub id: String,
    pub kind: String,
    /// The device that 2.0 made for the connection itself.
    pub asset_id: String,
    pub scope: String,
}

/// 2.0 ends the ID of every device that a connection found with this.
fn scope(collector_id: &str) -> String {
    let digest =
        aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, collector_id.trim().as_bytes());
    HEXLOWER.encode(&digest.as_ref()[..16])
}

pub(super) async fn add(
    old: &mut OldHub,
    plan: &mut Plan,
    key: Option<&DataKey>,
) -> Result<Vec<Link>, String> {
    let sql = format!(
        "SELECT h.id, h.asset_id, h.collector_type AS kind, h.config, h.enabled, \
         {} AS created, coalesce(a.name, '') AS asset_name, \
         c.id AS credential, c.kind AS credential_kind, c.username AS credential_user, \
         c.metadata->>'token_id' AS credential_token_id, c.secret_ciphertext AS sealed \
         FROM hub_collectors h LEFT JOIN assets a ON a.id = h.asset_id \
         LEFT JOIN credential_profiles c ON c.id = h.config->>'credential_id' \
         ORDER BY h.created_at, h.id",
        unix("h.created_at")
    );
    let mut section = Section::new("Connections");
    let (mut links, mut secrets) = (Vec::new(), Vec::new());
    let mut rows: Vec<Value> = Vec::new();
    for collector in old.rows::<OldCollector>(&sql).await? {
        let given = display_name(&collector);
        let name = free_name(&given, &rows);
        let read = read(old, &collector, &name).and_then(|read| {
            let same = rows.iter().find(|row| row["address"] == read.0["address"]);
            match same {
                // Twice the same server would show every device twice.
                Some(same) => Err(Stays {
                    why: format!("{} has the same address.", shown(text_of(same, "name"))),
                    task: "",
                }),
                None if rows.len() >= MOST => {
                    Err(again(&format!("v3 keeps up to {MOST} connections.")))
                }
                None => Ok(read),
            }
        });
        match read {
            Err(Stays { why, task: "" }) => section.stays(&given, why),
            Err(Stays { why, task }) => section.again(&given, why, task),
            Ok((mut row, secret)) => {
                let scope = scope(&collector.id);
                // The same connection always gets the same ID, and its devices are named after it.
                let id = format!("link-{}", &scope[..16]);
                row["id"] = id.as_str().into();
                row["created_unix"] = collector.created.unwrap_or(plan.now).into();
                if let Some(key) = key {
                    let sealed = key.seal(CONNECTION_SCOPE, &id, &secret)?;
                    secrets.push(sealed_row(CONNECTION_SCOPE, &id, &sealed, plan.now));
                }
                rows.push(row);
                section.moves(&name);
                if flag(&collector.config, "skip_verify") {
                    section.note(format!(
                        "{} was connected without a check of its certificate. v3 always checks it, and sends the token only after that.",
                        shown(&name)
                    ));
                    section.to_do(
                        "Edit the connection on the Settings page and confirm its certificate",
                        &name,
                    );
                }
                if !collector.enabled {
                    section.note(format!(
                        "{} was turned off. v3 has no such switch, so the v3 Hub connects to it.",
                        shown(&name)
                    ));
                }
                links.push(Link {
                    id,
                    kind: collector.kind,
                    asset_id: collector.asset_id,
                    scope,
                });
            }
        }
    }
    plan.report.add(section);
    plan.put("connections", rows);
    plan.put("encrypted_secrets", secrets);
    Ok(links)
}

/// Why a connection stays, and what to do about it. The task can be empty.
struct Stays {
    why: String,
    task: &'static str,
}

fn again(why: &str) -> Stays {
    Stays {
        why: why.to_owned(),
        task: ADD,
    }
}

fn text_of<'a>(row: &'a Value, field: &str) -> &'a str {
    row[field].as_str().unwrap_or_default()
}

/// One line, short enough for v3, and unlike the names before it.
fn free_name(given: &str, rows: &[Value]) -> String {
    let cut = |most: usize| given.chars().take(most).collect::<String>();
    let taken = |name: &str| {
        let mut others = rows.iter().map(|row| text_of(row, "name"));
        others.any(|other| other.eq_ignore_ascii_case(name))
    };
    let numbered = (2..=MOST + 1).map(|n| format!("{} {n}", cut(LONGEST_NAME - 4).trim_end()));
    let mut names = std::iter::once(cut(LONGEST_NAME)).chain(numbered);
    names.find(|name| !taken(name)).unwrap_or_default()
}

fn text<'a>(config: &'a Map<String, Value>, field: &str) -> &'a str {
    let text = config.get(field).and_then(Value::as_str);
    text.unwrap_or_default().trim()
}

fn flag(config: &Map<String, Value>, field: &str) -> bool {
    match config.get(field) {
        Some(Value::Bool(on)) => *on,
        Some(Value::String(on)) => on.trim().eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn display_name(collector: &OldCollector) -> String {
    let config = &collector.config;
    let names = [
        text(config, "display_name"),
        text(config, "cluster_name"),
        collector.asset_name.trim(),
        collector.kind.as_str(),
    ];
    let name = names.into_iter().find(|name| !name.is_empty());
    let one_line = |c: char| if c.is_control() { ' ' } else { c };
    let name: String = name.unwrap_or_default().chars().map(one_line).collect();
    name.trim().to_owned()
}

/// Returns the row without its ID, and the secret. `Err` says why it cannot move.
fn read(old: &OldHub, collector: &OldCollector, name: &str) -> Result<(Value, String), Stays> {
    let config = &collector.config;
    let Some(kind) = ConnectionKind::parse(&collector.kind) else {
        let (why, task) = match collector.kind.as_str() {
            "docker" => (
                "2.0 reached this Docker host through the agent on it, so there is no address to move.",
                "Add the Docker host on the Containers page",
            ),
            "homeassistant" => (
                "v3 does not collect from Home Assistant this way.",
                "Install the LabTether integration in Home Assistant",
            ),
            "ssh" | "winrm" => ("2.0 read this device without an agent.", INSTALL_AGENT),
            _ => ("v3 has no connection of this kind.", ""),
        };
        return Err(Stays {
            why: why.to_owned(),
            task,
        });
    };
    let of_credential = collector.credential_kind.as_deref().unwrap_or_default();
    let by_password = text(config, "auth_method").eq_ignore_ascii_case("password")
        || of_credential.contains("password");
    if by_password && matches!(kind, ConnectionKind::Proxmox | ConnectionKind::Portainer) {
        return Err(again(
            "2.0 signed in with a password. v3 needs an API token.",
        ));
    }
    let address = text(config, "base_url").trim_end_matches('/');
    let address = address.strip_suffix("/api2/json").unwrap_or(address);
    let sealed = collector.credential.as_deref();
    let sealed = sealed.zip(collector.sealed.as_deref());
    let secret = sealed.and_then(|(place, sealed)| old.decrypt(place, sealed));
    let secret = secret.map(|secret| secret.trim().to_owned());
    let Some(secret) = secret.filter(|secret| !secret.is_empty()) else {
        return Err(again("Its saved secret is missing or cannot be decrypted."));
    };
    let known = [
        text(config, "token_id"),
        collector.credential_user.as_deref().unwrap_or_default(),
        collector.credential_token_id.as_deref().unwrap_or_default(),
    ];
    let token_id = known.into_iter().find(|id| !id.trim().is_empty());
    let ca = text(config, "ca_pem");
    // The rules for a connection that somebody types in v3. Without them the Hub would have
    // one that it cannot use.
    let checked = check_moved(&ConnectionDraft {
        kind: Some(kind),
        address: Some(address.to_owned()),
        token_id: token_id.map(str::to_owned),
        secret: Some(secret.clone()),
        ca_cert_pem: Some(ca.to_owned()),
        ..ConnectionDraft::default()
    });
    let checked = checked.map_err(|why| again(&why))?;
    let row = json!({
        "id": "",
        "kind": kind.slug(),
        "name": name,
        "address": checked.address,
        "token_id": checked.token_id,
        "ca_cert_pem": checked.ca_cert_pem,
        "fingerprint": Value::Null,
        "created_by": "import",
        "created_unix": 0,
    });
    Ok((row, secret))
}

#[cfg(test)]
mod tests {
    use super::scope;

    /// Risk: the devices of a connection get other IDs than v3 gives them, and appear twice.
    /// 2.0 names a scope after the first 16 bytes of this digest.
    #[test]
    fn the_scope_of_a_connection_is_the_one_that_2_0_wrote() {
        assert_eq!(scope(" abc "), "ba7816bf8f01cfea414140de5dae2223");
    }
}
