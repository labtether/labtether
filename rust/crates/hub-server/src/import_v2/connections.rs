//! Connections to Proxmox VE, Portainer, TrueNAS and Proxmox Backup Server, with their secrets.

use data_encoding::HEXLOWER;
use labtether_hub_db::PostgresStore;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::old_hub::{OldHub, or_empty, unix};
use super::report::Section;
use super::{Plan, sealed_row};
use crate::data_key::DataKey;

/// Where the secrets of connections are in `encrypted_secrets`.
const SCOPE: &str = "connection";
const MOST: usize = 100;
const LONGEST_NAME: usize = 64;
const LONGEST_ADDRESS: usize = 512;
const LONGEST_TOKEN_ID: usize = 200;
const LONGEST_SECRET: usize = 1_024;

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
    let has_table = PostgresStore::has_table("connections");
    let mut section = Section::new("Connections");
    let (mut links, mut rows, mut secrets) = (Vec::new(), Vec::new(), Vec::new());
    for collector in old.rows::<OldCollector>(&sql).await? {
        let name = display_name(&collector);
        if collector.kind == "docker" {
            section.stays(
                &name,
                "2.0 reached this Docker host through the agent on it, so there is no address to move. Add the Docker host in v3.",
            );
            continue;
        }
        let read = if has_table {
            read(old, &collector, &name)
        } else {
            Err("This version of v3 cannot keep connections. Move with a later version, or connect it again.".to_owned())
        };
        let read = match read {
            Ok(_) if rows.len() >= MOST => Err(format!("v3 keeps up to {MOST} connections.")),
            read => read,
        };
        match read {
            Err(why) => section.stays(&name, why),
            Ok((mut row, secret)) => {
                let scope = scope(&collector.id);
                // The same connection always gets the same ID, and its devices are named after it.
                let id = format!("link-{}", &scope[..16]);
                row["id"] = id.as_str().into();
                row["created_unix"] = collector.created.unwrap_or(plan.now).into();
                if let Some(key) = key {
                    let sealed = key.seal(SCOPE, &id, &secret)?;
                    secrets.push(sealed_row(SCOPE, &id, &sealed, plan.now));
                }
                rows.push(row);
                section.moves(&name);
                if flag(&collector.config, "skip_verify") {
                    section.note(format!(
                        "{} was connected without a check of its certificate. v3 always checks it: open the connection and confirm the certificate.",
                        super::report::shown(&name)
                    ));
                }
                if !collector.enabled {
                    section.note(format!(
                        "{} was turned off. v3 has no such switch, so the v3 Hub connects to it.",
                        super::report::shown(&name)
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
    name.unwrap_or_default().to_owned()
}

/// Returns the row without its ID, and the secret. `Err` says why it cannot move.
fn read(old: &OldHub, collector: &OldCollector, name: &str) -> Result<(Value, String), String> {
    let config = &collector.config;
    let kind = collector.kind.as_str();
    if !matches!(kind, "proxmox" | "portainer" | "truenas" | "pbs") {
        return Err(match kind {
            "homeassistant" => "v3 does not collect from Home Assistant this way. Install the LabTether integration in Home Assistant.",
            "ssh" | "winrm" => "2.0 read this device without an agent. Install the v3 agent on it.",
            _ => "v3 has no connection of this kind.",
        }
        .to_owned());
    }
    let by_password = text(config, "auth_method").eq_ignore_ascii_case("password")
        || collector
            .credential_kind
            .as_deref()
            .is_some_and(|kind| kind.contains("password"));
    if by_password && matches!(kind, "proxmox" | "portainer") {
        return Err("2.0 signed in with a password. v3 needs an API token: make one there and connect it again.".to_owned());
    }
    let address = text(config, "base_url").trim_end_matches('/');
    let address = address.strip_suffix("/api2/json").unwrap_or(address);
    if !address.to_ascii_lowercase().starts_with("https://") || address.len() > LONGEST_ADDRESS {
        return Err(
            "v3 connects with https only. Connect it again with an https address.".to_owned(),
        );
    }
    let sealed = collector
        .credential
        .as_deref()
        .zip(collector.sealed.as_deref());
    let Some(secret) = sealed.and_then(|(place, sealed)| old.decrypt(place, sealed)) else {
        return Err(
            "Its saved secret is missing or cannot be decrypted. Connect it again.".to_owned(),
        );
    };
    let known = [
        text(config, "token_id"),
        collector
            .credential_user
            .as_deref()
            .unwrap_or_default()
            .trim(),
        collector
            .credential_token_id
            .as_deref()
            .unwrap_or_default()
            .trim(),
    ];
    let token_id = if matches!(kind, "proxmox" | "pbs") {
        let id = known.into_iter().find(|id| !id.is_empty());
        id.ok_or("It has no token ID. Connect it again.")?
    } else {
        ""
    };
    let name: String = name.trim().chars().take(LONGEST_NAME).collect();
    let secret = secret.trim().to_owned();
    if secret.is_empty() || secret.len() > LONGEST_SECRET || token_id.len() > LONGEST_TOKEN_ID {
        return Err("Its token is empty or too long for v3. Connect it again.".to_owned());
    }
    let ca = text(config, "ca_pem");
    let row = json!({
        "id": "",
        "kind": kind,
        "name": name,
        "address": address,
        "token_id": token_id,
        "ca_cert_pem": (!ca.is_empty()).then_some(ca),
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
