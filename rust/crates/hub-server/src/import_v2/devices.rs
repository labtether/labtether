//! Devices, and what keeps a stranger from taking one over before its new agent connects.

use std::collections::HashSet;

use aws_lc_rs::rand;
use data_encoding::HEXLOWER;
use labtether_protocol::canonical_enrollment_asset_id;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Plan;
use super::connections::Link;
use super::old_hub::{OldHub, unix};
use super::report::{INSTALL_AGENT, Section, shown};

/// Shown as the origin of the access that a moved device has.
const MOVED: &str = "moved-from-2.0";
const SCOPE_MARK: &str = "--ltc-";

#[derive(Deserialize)]
pub(super) struct OldDevice {
    id: String,
    kind: String,
    name: String,
    given_name: String,
    source: String,
    platform: String,
    node: String,
    last_seen: i64,
}

pub(super) async fn add(old: &mut OldHub, plan: &mut Plan, links: &[Link]) -> Result<(), String> {
    let sql = format!(
        "SELECT id, type AS kind, name, source, coalesce(platform, '') AS platform, \
         btrim(coalesce(metadata->>'name_override', '')) AS given_name, \
         coalesce(metadata->>'node', '') AS node, {} AS last_seen FROM assets ORDER BY name, id",
        unix("last_seen_at")
    );
    let mut section = Section::new("Devices");
    let (mut rows, mut access) = (Vec::new(), Vec::new());
    let mut used = HashSet::new();
    let mut agents = Vec::new();
    for device in old.rows::<OldDevice>(&sql).await? {
        let name = match device.given_name.as_str() {
            "" => device.name.trim(),
            given => given,
        };
        let name = if name.is_empty() {
            device.id.as_str()
        } else {
            name
        };
        plan.device_names.insert(device.id.clone(), name.to_owned());
        let is_agent = device.source == "agent";
        let new_id = if is_agent {
            Some(canonical_enrollment_asset_id(&device.id)).filter(|id| !id.is_empty())
        } else {
            found_by_link(&device, links)
        };
        let Some(new_id) = new_id else {
            section.stays(name, why_not(&device, links));
            continue;
        };
        plan.devices.insert(device.id.clone(), new_id.clone());
        if !used.insert(new_id.clone()) {
            if is_agent {
                plan.devices.remove(&device.id);
                section.stays(
                    name,
                    "Another device has this ID in v3. Connect the v3 agent on it under a new ID.",
                );
            } else {
                section.stays(name, "v3 lists this and its server as one device.");
            }
            continue;
        }
        section.moves(name);
        rows.push(json!({
            "asset_id": new_id,
            "name": name,
            "kept_name": (!device.given_name.is_empty()).then_some(&device.given_name),
            // Not "offline": that would open an alert for every device.
            "status": "unknown",
            "platform": device.platform,
            "capabilities": [],
            "last_seen_unix": device.last_seen,
            "device_type": is_agent.then_some(&device.kind),
            "source": device.source,
        }));
        if is_agent {
            section.ask(INSTALL_AGENT, name);
            agents.push(name.to_owned());
            access.push(closed_access(&new_id, plan.now)?);
        }
    }
    if !agents.is_empty() {
        section.note("Devices with an agent say \"No check-in yet\" until the v3 agent on them connects. Make an enrollment token for each device by its ID. The shared agent token does not let them in.");
        let ids: Vec<String> = access
            .iter()
            .zip(&agents)
            .map(|(row, name)| {
                let id = row["asset_id"].as_str().unwrap_or_default();
                format!("{} = {id}", shown(name))
            })
            .collect();
        section.note(format!("Device IDs: {}", ids.join(", ")));
    }
    plan.report.add(section);
    plan.put("assets", rows);
    plan.put("agent_credentials", access);
    Ok(())
}

/// Access with a key that nobody has. While a device has access of its own, the Hub lets it
/// in only with an enrollment token that an admin made for this very device. Without this
/// row anybody with the shared agent token could connect under the name of a moved device.
fn closed_access(asset_id: &str, now: i64) -> Result<Value, String> {
    let mut nobody_knows = [0_u8; 32];
    rand::fill(&mut nobody_knows).map_err(|_| "No random numbers on this machine.".to_owned())?;
    Ok(json!({
        "id": format!("{MOVED}:{asset_id}"),
        "credential_hash": HEXLOWER.encode(&nobody_knows),
        "asset_id": asset_id,
        "token_id": MOVED,
        "created_unix": now,
        "first_used_unix": Value::Null,
        "revoked": false,
        "revoked_unix": Value::Null,
    }))
}

/// The ID that v3 gives a device which a moved connection finds.
fn found_by_link(device: &OldDevice, links: &[Link]) -> Option<String> {
    let own = links.iter().find(|link| link.asset_id == device.id);
    if let Some(link) = own.filter(|link| matches!(link.kind.as_str(), "truenas" | "pbs")) {
        return Some(format!("{}:{}", link.kind, link.id));
    }
    let (native, scope) = device.id.rsplit_once(SCOPE_MARK)?;
    let link = links.iter().find(|link| link.scope == scope)?;
    let id = &link.id;
    let number = |start: &str| {
        let number = native.strip_prefix(start)?;
        (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some(number)
    };
    match link.kind.as_str() {
        "proxmox" => {
            if native.starts_with("proxmox-node-") && !device.node.is_empty() {
                return Some(format!("proxmox:{id}:node:{}", device.node.trim()));
            }
            let machine = number("proxmox-vm-").map(|vm| format!("proxmox:{id}:qemu:{vm}"));
            machine.or_else(|| Some(format!("proxmox:{id}:lxc:{}", number("proxmox-ct-")?)))
        }
        "portainer" => {
            let endpoint = number("portainer-endpoint-")?;
            Some(format!("portainer:{id}:endpoint:{endpoint}"))
        }
        "truenas" if native.starts_with("truenas-host-") => Some(format!("truenas:{id}")),
        "pbs" if native.starts_with("pbs-server-") => Some(format!("pbs:{id}")),
        _ => None,
    }
}

fn why_not(device: &OldDevice, links: &[Link]) -> &'static str {
    let scope = device.id.rsplit_once(SCOPE_MARK).map(|(_, scope)| scope);
    let link_moves = links
        .iter()
        .any(|link| Some(link.scope.as_str()) == scope || link.asset_id == device.id);
    match device.source.as_str() {
        "proxmox" | "portainer" | "truenas" | "pbs" if link_moves => {
            "v3 shows this inside its server, or not at all, and not as a device."
        }
        "proxmox" | "portainer" | "truenas" | "pbs" => {
            "Its connection does not move. v3 finds it again when you connect the server."
        }
        "docker" => "v3 finds Docker hosts and containers again when you add the Docker host.",
        "homeassistant" => "v3 does not list Home Assistant and its entities as devices.",
        "agent" => "Its ID has no letters or digits that v3 can use.",
        _ => "It has no agent. Install the v3 agent on it.",
    }
}

#[cfg(test)]
mod tests {
    use super::{Link, OldDevice, found_by_link};

    /// Risk: a device that a moved connection finds again appears a second time, and its
    /// groups and history stay with an entry that nothing updates.
    #[test]
    fn found_devices_get_the_id_that_v3_gives_them() {
        let link = |kind: &str| {
            [Link {
                id: "link-1".to_owned(),
                kind: kind.to_owned(),
                asset_id: format!("{kind}-own"),
                scope: "aa".to_owned(),
            }]
        };
        let new_id = |kind: &str, id: &str| {
            let device = OldDevice {
                id: id.to_owned(),
                kind: String::new(),
                name: String::new(),
                given_name: String::new(),
                source: kind.to_owned(),
                platform: String::new(),
                node: "PVE01".to_owned(),
                last_seen: 0,
            };
            found_by_link(&device, &link(kind)).unwrap_or_default()
        };
        for (kind, old, new) in [
            (
                "proxmox",
                "proxmox-node-pve01--ltc-aa",
                "proxmox:link-1:node:PVE01",
            ),
            (
                "proxmox",
                "proxmox-vm-201--ltc-aa",
                "proxmox:link-1:qemu:201",
            ),
            (
                "proxmox",
                "proxmox-ct-202--ltc-aa",
                "proxmox:link-1:lxc:202",
            ),
            ("proxmox", "proxmox-storage-x--ltc-aa", ""),
            ("proxmox", "proxmox-vm-201--ltc-bb", ""),
            ("proxmox", "proxmox-own", ""),
            (
                "portainer",
                "portainer-endpoint-2--ltc-aa",
                "portainer:link-1:endpoint:2",
            ),
            ("truenas", "truenas-own", "truenas:link-1"),
            ("truenas", "truenas-host-nas01--ltc-aa", "truenas:link-1"),
            ("pbs", "pbs-server-pbs01--ltc-aa", "pbs:link-1"),
        ] {
            assert_eq!(new_id(kind, old), new, "{old}");
        }
    }
}
