//! What the connected servers said they have, besides devices: storage, where each guest runs,
//! and the Docker environments of Portainer. It is asked again every minute, so it is not saved.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use labtether_client_core::connections::{ConnectionKind, ConnectionRecord, StorageVolume};
use labtether_connector_proxmox::GuestKind;
use labtether_connector_storage::UnraidContainer;

/// Which product owns a guest, and the identifiers that product expects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GuestBackend {
    Proxmox {
        node: String,
        kind: GuestKind,
        vmid: u64,
    },
    Unraid {
        vm_id: String,
    },
}

/// Where a guest is, as its hypervisor wants to hear it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuestPlace {
    pub host_name: String,
    pub node_asset_id: String,
    pub origin: ConnectionKind,
    pub backend: GuestBackend,
    pub name: String,
}

/// A Docker environment that Portainer passes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Environment {
    pub asset_id: String,
    pub name: String,
    pub endpoint_id: i64,
}

/// Docker containers reported by one Unraid connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnraidContainerHost {
    pub host_asset_id: String,
    pub name: String,
    pub containers: Vec<UnraidContainer>,
}

/// The last complete answer of one connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Found {
    /// Such as "Proxmox VE 9.1.4, 2 nodes, 6 guests".
    pub words: String,
    pub volumes: Vec<StorageVolume>,
    /// By asset ID.
    pub guests: BTreeMap<String, GuestPlace>,
    pub environments: Vec<Environment>,
    pub unraid_containers: Option<UnraidContainerHost>,
}

/// Shared handle on the last answer of every connection, by connection ID.
#[derive(Debug, Clone, Default)]
pub(crate) struct Inventory(Arc<RwLock<InventoryState>>);

#[derive(Debug, Default)]
struct InventoryState {
    connections: BTreeMap<String, Found>,
    demo_records: Vec<ConnectionRecord>,
}

impl Inventory {
    pub fn put(&self, connection_id: &str, found: Found) {
        let mut all = self.0.write().unwrap_or_else(PoisonError::into_inner);
        all.connections.insert(connection_id.to_owned(), found);
    }

    pub fn forget(&self, connection_id: &str) {
        let mut all = self.0.write().unwrap_or_else(PoisonError::into_inner);
        all.connections.remove(connection_id);
    }

    pub fn set_demo_records(&self, records: Vec<ConnectionRecord>) {
        let mut all = self.0.write().unwrap_or_else(PoisonError::into_inner);
        all.demo_records = records;
    }

    pub fn demo_records(&self) -> Vec<ConnectionRecord> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .demo_records
            .clone()
    }

    fn read<T>(&self, look: impl FnOnce(&BTreeMap<String, Found>) -> T) -> T {
        look(
            &self
                .0
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .connections,
        )
    }

    pub fn words(&self, connection_id: &str) -> Option<String> {
        self.read(|all| all.get(connection_id).map(|found| found.words.clone()))
    }

    pub fn volumes(&self) -> Vec<StorageVolume> {
        self.read(|all| all.values().flat_map(|it| it.volumes.clone()).collect())
    }

    /// The connection of a guest, and where the guest runs.
    pub fn guest(&self, asset_id: &str) -> Option<(String, GuestPlace)> {
        self.read(|all| {
            all.iter()
                .find_map(|(id, found)| Some((id.clone(), found.guests.get(asset_id)?.clone())))
        })
    }

    /// Every Docker environment with the ID of its connection.
    pub fn environments(&self) -> Vec<(String, Environment)> {
        self.read(|all| {
            let each = |(id, found): (&String, &Found)| {
                let environments = found.environments.clone().into_iter();
                let id = id.clone();
                environments.map(move |it| (id.clone(), it))
            };
            all.iter().flat_map(each).collect()
        })
    }

    /// Every Unraid server with discovered Docker containers, plus its connection ID.
    pub fn unraid_container_hosts(&self) -> Vec<(String, UnraidContainerHost)> {
        self.read(|all| {
            all.iter()
                .filter_map(|(id, found)| Some((id.clone(), found.unraid_containers.clone()?)))
                .collect()
        })
    }

    /// Asset IDs of every guest, the host it runs on, and the source slug.
    pub fn hosted_on(&self) -> Vec<(String, String, &'static str)> {
        self.read(|all| {
            let guests = all.values().flat_map(|found| found.guests.iter());
            guests
                .map(|(id, place)| (id.clone(), place.node_asset_id.clone(), place.origin.slug()))
                .collect()
        })
    }
}
