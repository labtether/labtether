//! What the connected servers said they have, besides devices: storage, where each guest runs,
//! and the Docker environments of Portainer. It is asked again every minute, so it is not saved.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use labtether_client_core::connections::{ConnectionRecord, StorageVolume};
use labtether_connector_proxmox::GuestKind;

/// Where a guest is, as Proxmox VE wants to hear it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuestPlace {
    pub node: String,
    pub node_asset_id: String,
    pub kind: GuestKind,
    pub vmid: u64,
    pub name: String,
}

/// A Docker environment that Portainer passes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Environment {
    pub asset_id: String,
    pub name: String,
    pub endpoint_id: i64,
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

    /// Asset IDs of every guest and of the node it runs on.
    pub fn hosted_on(&self) -> Vec<(String, String)> {
        self.read(|all| {
            let guests = all.values().flat_map(|found| found.guests.iter());
            guests
                .map(|(id, place)| (id.clone(), place.node_asset_id.clone()))
                .collect()
        })
    }
}
