//! Asks a server what it has: nodes, guests, pools, datastores and Docker environments.

use std::collections::BTreeMap;
use std::time::Duration;

use labtether_client_core::connections::{ConnectionKind, StorageVolume};
use labtether_connector_proxmox::{ClusterResource, GuestKind, ResourceKind};
use labtether_hub_core::telemetry::MetricPoint;
use labtether_hub_db::{NEVER_SEEN, StoredAsset};
use tokio::time::timeout;

use super::access::{Access, Failure};
use super::inventory::{Environment, Found, GuestBackend, GuestPlace};
use super::{Problem, trust};

/// Longest time for all questions together.
const ASK_TIMEOUT: Duration = Duration::from_secs(12);
/// More than the largest Proxmox VE clusters have. The rest is left out.
pub(super) const MAX_ASSETS: usize = 5_000;
pub(super) const MAX_VOLUMES: usize = 1_000;

/// Status of a guest that is turned off, which is no problem.
pub(super) const STOPPED: &str = "stopped";
pub(super) const UNKNOWN: &str = "unknown";

/// Everything that one connection has, from one round of questions.
#[derive(Debug, Clone, Default)]
pub(crate) struct Discovery {
    pub assets: Vec<StoredAsset>,
    pub metrics: Vec<MetricPoint>,
    pub found: Found,
}

/// Whether the server that answers is itself the device. A silent TrueNAS is offline, but a
/// silent Portainer says nothing about its environments, and neither does one node of a
/// cluster about the others.
pub(crate) const fn is_asked_itself(kind: ConnectionKind, servers: usize) -> bool {
    match kind {
        ConnectionKind::Truenas | ConnectionKind::Pbs | ConnectionKind::Unraid => true,
        ConnectionKind::Proxmox => servers == 1,
        ConnectionKind::Portainer => false,
    }
}

/// The start of the IDs of everything behind a connection.
pub(crate) fn asset_prefix(kind: ConnectionKind, connection_id: &str) -> String {
    format!("{}:{connection_id}", kind.slug())
}

/// Whether the connection reports the device with this ID.
pub(crate) fn is_behind(asset_id: &str, kind: ConnectionKind, connection_id: &str) -> bool {
    let rest = asset_id.strip_prefix(&asset_prefix(kind, connection_id));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
}

pub(crate) async fn discover(
    access: &Access,
    connection_id: &str,
    name: &str,
    now_unix: i64,
) -> Result<Discovery, Problem> {
    access.check_target().await?;
    let place = Place {
        prefix: asset_prefix(access.kind, connection_id),
        name,
        now_unix,
    };
    let answer = timeout(ASK_TIMEOUT, async {
        match access.kind {
            ConnectionKind::Proxmox => ask_proxmox(access, &place).await,
            ConnectionKind::Portainer => ask_portainer(access, &place).await,
            ConnectionKind::Truenas => ask_truenas(access, &place).await,
            ConnectionKind::Pbs => ask_pbs(access, &place).await,
            ConnectionKind::Unraid => super::unraid::ask_unraid(access, &place).await,
        }
    });
    match answer.await.unwrap_or(Err(Wrong::Failed(Failure::Timeout))) {
        Ok(discovery) => Ok(discovery),
        Err(Wrong::Failed(Failure::Connection)) => Err(trust::explain(access).await),
        Err(Wrong::Failed(failure)) => Err(access.refused(&failure)),
        Err(Wrong::Known(problem)) => Err(problem),
    }
}

pub(super) enum Wrong {
    Failed(Failure),
    Known(Problem),
}

impl From<Problem> for Wrong {
    fn from(problem: Problem) -> Self {
        Self::Known(problem)
    }
}

pub(super) fn failed(err: impl Into<Failure>) -> Wrong {
    Wrong::Failed(err.into())
}

pub(super) struct Place<'a> {
    pub prefix: String,
    /// The name that the admin gave the connection.
    pub name: &'a str,
    pub now_unix: i64,
}

impl Place<'_> {
    pub(super) fn asset(&self, id: String, name: &str, status: &str, what: What) -> StoredAsset {
        let platform = self.prefix.split(':').next().unwrap_or_default();
        StoredAsset {
            asset_id: id,
            name: name.to_owned(),
            status: status.to_owned(),
            platform: platform.to_owned(),
            capabilities: vec![platform.to_owned(), what.capability.to_owned()],
            // The server answered, but that says nothing about a device that it cannot reach.
            last_seen_unix: if status == "online" {
                self.now_unix
            } else {
                NEVER_SEEN
            },
            device_type: Some(what.device_type.to_owned()),
            source: Some(platform.to_owned()),
            mac_address: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct What {
    device_type: &'static str,
    capability: &'static str,
}

pub(super) const fn what(device_type: &'static str, capability: &'static str) -> What {
    What {
        device_type,
        capability,
    }
}

/// "2 nodes", "1 guest".
pub(super) fn count(number: usize, one: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {one}{plural}")
}

async fn ask_proxmox(access: &Access, place: &Place<'_>) -> Result<Discovery, Wrong> {
    let client = access.proxmox()?;
    let version = client.version().await.map_err(failed)?.version;
    let resources = client.cluster_resources().await.map_err(failed)?;
    let mut discovery = read_cluster(resources, place);
    if discovery.assets.is_empty() {
        let why = "This token may not see any node. Give it the role PVEAuditor on the path /.";
        return Err(Problem::at("token_id", why).into());
    }
    let nodes = discovery.assets.len() - discovery.found.guests.len();
    let guests = discovery.found.guests.len();
    discovery.found.words = format!(
        "Proxmox VE {version}, {}, {}",
        count(nodes, "node"),
        count(guests, "guest")
    );
    Ok(discovery)
}

fn read_cluster(resources: Vec<ClusterResource>, place: &Place) -> Discovery {
    let (prefix, now_unix) = (&place.prefix, place.now_unix);
    let node_id = |node: &str| format!("{prefix}:node:{node}");
    let mut discovery = Discovery::default();
    let mut guests = BTreeMap::new();
    for it in resources {
        let node = it.node.trim();
        if node.is_empty() || discovery.assets.len() >= MAX_ASSETS {
            continue;
        }
        let guest_kind = match it.kind {
            ResourceKind::Node => {
                let id = node_id(node);
                let status = match it.status.as_str() {
                    known @ ("online" | "offline") => known,
                    _ => UNKNOWN,
                };
                if let Some(value) = it.cpu.filter(|cpu| cpu.is_finite() && status == "online") {
                    discovery.metrics.push(MetricPoint {
                        asset_id: id.clone(),
                        metric: "cpu.ratio".to_owned(),
                        value,
                        recorded_unix: now_unix,
                    });
                }
                let what = what("hypervisor-node", "hypervisor");
                discovery.assets.push(place.asset(id, node, status, what));
                continue;
            }
            ResourceKind::Storage => {
                let name = it.storage.unwrap_or_default();
                if name.is_empty() || discovery.found.volumes.len() >= MAX_VOLUMES {
                    continue;
                }
                let available = it.status == "available";
                discovery.found.volumes.push(StorageVolume {
                    asset_id: node_id(node),
                    name,
                    kind: storage_words(it.plugintype.as_deref().unwrap_or_default()),
                    problem: (!available).then(|| "Not available".to_owned()),
                    used_bytes: it.disk.filter(|_| available),
                    total_bytes: it.maxdisk.filter(|&size| available && size > 0),
                    checked_unix: now_unix,
                });
                continue;
            }
            ResourceKind::Qemu => GuestKind::Qemu,
            ResourceKind::Lxc => GuestKind::Lxc,
            ResourceKind::Other => continue,
        };
        // A template cannot run.
        let Some(vmid) = it.vmid.filter(|_| it.template != Some(true)) else {
            continue;
        };
        let id = format!("{prefix}:{guest_kind}:{vmid}");
        let name = it.name.map(|name| name.trim().to_owned());
        let name = name.filter(|name| !name.is_empty());
        let name = name.unwrap_or_else(|| format!("Guest {vmid}"));
        let status = match it.status.as_str() {
            "running" => "online",
            STOPPED => STOPPED,
            _ => UNKNOWN,
        };
        let what = match guest_kind {
            GuestKind::Qemu => what("vm", "guest"),
            GuestKind::Lxc => what("container", "guest"),
        };
        discovery
            .assets
            .push(place.asset(id.clone(), &name, status, what));
        let guest = GuestPlace {
            host_name: node.to_owned(),
            node_asset_id: node_id(node),
            origin: ConnectionKind::Proxmox,
            backend: GuestBackend::Proxmox {
                node: node.to_owned(),
                kind: guest_kind,
                vmid,
            },
            name,
        };
        guests.insert(id, guest);
    }
    discovery.found.guests = guests;
    discovery
}

/// The names that Proxmox VE shows for its kinds of storage.
fn storage_words(plugin: &str) -> String {
    match plugin {
        "zfspool" => "ZFS",
        "dir" => "Directory",
        "lvm" => "LVM",
        "lvmthin" => "LVM-Thin",
        "btrfs" => "BTRFS",
        "nfs" => "NFS",
        "cifs" => "SMB/CIFS",
        "iscsi" => "iSCSI",
        "cephfs" => "CephFS",
        "rbd" => "RBD",
        "pbs" => "Proxmox Backup Server",
        "" => "Storage",
        other => other,
    }
    .to_owned()
}

async fn ask_portainer(access: &Access, place: &Place<'_>) -> Result<Discovery, Wrong> {
    let client = access.portainer()?;
    // Only this one needs the key, so it is asked first.
    let endpoints = client.list_endpoints().await.map_err(failed)?;
    let version = client.system_status().await.map_err(failed)?.version;
    let mut discovery = Discovery::default();
    for endpoint in endpoints.into_iter().take(MAX_ASSETS) {
        let id = format!("{}:endpoint:{}", place.prefix, endpoint.id);
        let name = match endpoint.name.trim() {
            "" => format!("{} {}", place.name, endpoint.id),
            name => name.to_owned(),
        };
        let status = if endpoint.is_up() {
            "online"
        } else {
            "offline"
        };
        let mut asset = place.asset(
            id.clone(),
            &name,
            status,
            what("container-host", "containers"),
        );
        // Portainer wrote down when it last heard from an edge agent.
        let heard = endpoint.last_check_in_unix;
        if endpoint.is_edge() && !endpoint.is_up() && (1..=place.now_unix).contains(&heard) {
            asset.last_seen_unix = heard;
        }
        discovery.assets.push(asset);
        if endpoint.is_docker() {
            discovery.found.environments.push(Environment {
                asset_id: id,
                name,
                endpoint_id: endpoint.id,
            });
        }
    }
    let environments = count(discovery.assets.len(), "environment");
    discovery.found.words = format!("Portainer {version}, {environments}");
    Ok(discovery)
}

async fn ask_truenas(access: &Access, place: &Place<'_>) -> Result<Discovery, Wrong> {
    let client = access.truenas()?;
    let info = client.system_info().await.map_err(failed)?;
    let pools = client.list_pools().await.map_err(failed)?;
    let id = place.prefix.clone();
    let name = match info.hostname.trim() {
        "" => place.name,
        name => name,
    };
    let words = format!(
        "TrueNAS {}, {}",
        info.version.trim_start_matches("TrueNAS-"),
        count(pools.len(), "pool")
    );
    let volumes = pools.into_iter().take(MAX_VOLUMES).map(|pool| {
        let wrong = !pool.healthy || !pool.status.eq_ignore_ascii_case("online");
        StorageVolume {
            asset_id: id.clone(),
            name: pool.name,
            kind: "ZFS pool".to_owned(),
            problem: wrong.then(|| in_words(&pool.status)),
            used_bytes: pool.allocated,
            total_bytes: pool.size.filter(|&size| size > 0),
            checked_unix: place.now_unix,
        }
    });
    let volumes = volumes.collect();
    Ok(Discovery {
        assets: vec![place.asset(id, name, "online", what("nas", "storage"))],
        metrics: Vec::new(),
        found: Found {
            words,
            volumes,
            ..Found::default()
        },
    })
}

/// "DEGRADED" becomes "Degraded". A pool can be online and still have errors.
pub(super) fn in_words(status: &str) -> String {
    let status = status.trim().to_ascii_lowercase();
    let mut letters = status.chars();
    match (status.as_str(), letters.next()) {
        ("online", _) | (_, None) => "Has errors".to_owned(),
        (_, Some(first)) => format!("{}{}", first.to_ascii_uppercase(), letters.as_str()),
    }
}

async fn ask_pbs(access: &Access, place: &Place<'_>) -> Result<Discovery, Wrong> {
    let client = access.pbs()?;
    let version = client.version().await.map_err(failed)?;
    let stores = client.datastore_usage().await.map_err(failed)?;
    let release = match version.release.trim() {
        "" => version.version,
        release => format!("{}.{release}", version.version),
    };
    let words = format!(
        "Proxmox Backup Server {release}, {}",
        count(stores.len(), "datastore")
    );
    let id = place.prefix.clone();
    let volumes = stores.into_iter().take(MAX_VOLUMES).map(|store| {
        let readable = store.error.is_none();
        StorageVolume {
            asset_id: id.clone(),
            name: store.store,
            kind: "Datastore".to_owned(),
            problem: (!readable).then(|| "Not available".to_owned()),
            used_bytes: store.used.filter(|_| readable),
            total_bytes: store.total.filter(|&size| readable && size > 0),
            checked_unix: place.now_unix,
        }
    });
    let volumes = volumes.collect();
    let what = what("storage-controller", "backup");
    Ok(Discovery {
        assets: vec![place.asset(id, place.name, "online", what)],
        metrics: Vec::new(),
        found: Found {
            words,
            volumes,
            ..Found::default()
        },
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Risk: a guest that somebody turned off raises an alert, a guest on a dead node is called
    /// stopped, or a template can be started.
    #[test]
    fn guests_are_off_or_unknown_but_not_offline() {
        let answer = json!([
            {"type": "node", "node": "pve01", "status": "online", "cpu": 0.25},
            {"type": "node", "node": "pve02", "status": "offline"},
            {"type": "qemu", "node": "pve01", "vmid": 201, "name": "web01", "status": "running",
             "template": 0},
            {"type": "lxc", "node": "pve01", "vmid": 202, "name": "dns01", "status": "stopped"},
            {"type": "qemu", "node": "pve02", "vmid": 203, "name": "db01", "status": "unknown"},
            {"type": "qemu", "node": "pve01", "vmid": 900, "name": "debian-13",
             "status": "stopped", "template": 1},
            {"type": "storage", "node": "pve01", "storage": "local-zfs", "status": "available",
             "plugintype": "zfspool", "disk": 40, "maxdisk": 100},
            {"type": "storage", "node": "pve02", "storage": "local-zfs", "status": "unknown"},
            {"type": "sdn", "node": "pve01", "sdn": "localnetwork", "status": "ok"},
        ]);
        let resources = serde_json::from_value(answer).expect("documented format");
        let place = Place {
            prefix: "proxmox:c1".to_owned(),
            name: "Rack",
            now_unix: 500,
        };
        let discovery = read_cluster(resources, &place);
        let shown: Vec<_> = discovery
            .assets
            .iter()
            .map(|it| (it.asset_id.as_str(), it.status.as_str(), it.last_seen_unix))
            .collect();
        assert_eq!(
            shown,
            [
                ("proxmox:c1:node:pve01", "online", 500),
                ("proxmox:c1:node:pve02", "offline", NEVER_SEEN),
                ("proxmox:c1:qemu:201", "online", 500),
                ("proxmox:c1:lxc:202", "stopped", NEVER_SEEN),
                ("proxmox:c1:qemu:203", "unknown", NEVER_SEEN),
            ]
        );
        let sizes: Vec<_> = discovery
            .found
            .volumes
            .iter()
            .map(|it| it.total_bytes)
            .collect();
        assert_eq!(sizes, [Some(100), None]);
    }
}
