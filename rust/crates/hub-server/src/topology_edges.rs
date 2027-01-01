//! Connections between devices, shared by every route that shows or adds one.
//!
//! Each is read as "source relation target", for example "plex hosted_on pve01".

use std::collections::HashSet;
use std::sync::{Arc, PoisonError, RwLock};

use aws_lc_rs::digest::{SHA256, digest};
use data_encoding::HEXLOWER;
use labtether_hub_db::pg_groups::PgTopologyEdgeRow;
use labtether_hub_db::unix_now;

use crate::connections::Inventory;
use crate::pg_backing::PgHubRepos;

const MAX_EDGES: usize = 10_000;

/// One connection between two devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub id: String,
    pub source_asset_id: String,
    pub target_asset_id: String,
    pub relation: &'static str,
    pub label: String,
    pub criticality: String,
    pub origin: String,
    pub created_unix: i64,
}

impl Edge {
    /// Builds an edge, turning "pve01 hosts plex" into "plex hosted_on pve01".
    pub fn new(source: String, target: String, relation: &str) -> Self {
        let word = relation.trim().to_ascii_lowercase().replace('-', "_");
        let (source_asset_id, target_asset_id) = if word == "hosts" {
            (target, source)
        } else {
            (source, target)
        };
        let (relation, label) = match word.as_str() {
            "hosts" | "hosted_on" | "runs_on" => ("hosted_on", "Hosted on"),
            "depends_on" => ("depends_on", "Depends on"),
            "replicates_to" => ("replicates_to", "Replicates to"),
            _ => ("connects_to", "Connects to"),
        };
        Self {
            id: stable_id(&source_asset_id, relation, &target_asset_id),
            source_asset_id,
            target_asset_id,
            relation,
            label: label.to_owned(),
            criticality: String::new(),
            origin: String::new(),
            created_unix: unix_now(),
        }
    }

    pub fn same_connection(&self, other: &Self) -> bool {
        self.source_asset_id == other.source_asset_id
            && self.target_asset_id == other.target_asset_id
            && self.relation == other.relation
    }
}

fn row(edge: &Edge) -> PgTopologyEdgeRow {
    PgTopologyEdgeRow {
        source_asset_id: edge.source_asset_id.clone(),
        target_asset_id: edge.target_asset_id.clone(),
        relation: edge.relation.to_owned(),
        latency_ms: None,
        updated_unix: edge.created_unix,
    }
}

/// The same connection has the same id after a restart.
fn stable_id(source: &str, relation: &str, target: &str) -> String {
    let input = format!("{source}\n{relation}\n{target}");
    let hash = HEXLOWER.encode(digest(&SHA256, input.as_bytes()).as_ref());
    format!("edge-{}", &hash[..16])
}

/// Shared handle on every known connection.
#[derive(Clone, Default)]
pub struct TopologyEdges {
    edges: Arc<RwLock<Vec<Edge>>>,
    pg: Option<Arc<PgHubRepos>>,
    /// Knows which guest runs on which node.
    inventory: Inventory,
}

impl TopologyEdges {
    pub fn new(pg: Option<Arc<PgHubRepos>>) -> Self {
        Self {
            edges: Arc::default(),
            pg,
            inventory: Inventory::default(),
        }
    }

    pub(crate) fn with_inventory(mut self, inventory: Inventory) -> Self {
        self.inventory = inventory;
        self
    }

    /// The links that people made, and those that a hypervisor reports.
    pub fn list(&self) -> Vec<Edge> {
        let mut edges = self.saved();
        let known: HashSet<String> = edges.iter().map(|edge| edge.id.clone()).collect();
        for (guest, node, origin) in self.inventory.hosted_on() {
            let reported = Edge {
                origin: origin.to_owned(),
                created_unix: 0,
                ..Edge::new(guest, node, "hosted_on")
            };
            if !known.contains(&reported.id) {
                edges.push(reported);
            }
        }
        edges
    }

    /// The links that people made.
    pub fn saved(&self) -> Vec<Edge> {
        let edges = self.edges.read().unwrap_or_else(PoisonError::into_inner);
        edges.clone()
    }

    pub fn contains(&self, edge: &Edge) -> bool {
        let edges = self.edges.read().unwrap_or_else(PoisonError::into_inner);
        edges.iter().any(|known| known.same_connection(edge))
    }

    pub fn replace(&self, items: Vec<Edge>) {
        *self.edges.write().unwrap_or_else(PoisonError::into_inner) = items;
    }

    /// Adds an edge, or replaces the one with the same id or the same connection.
    pub async fn save(&self, edge: Edge) -> Result<(), String> {
        let replaced: Vec<Edge> = {
            let mut edges = self.edges.write().unwrap_or_else(PoisonError::into_inner);
            let replaces = |known: &Edge| known.id == edge.id || known.same_connection(&edge);
            let replaced: Vec<Edge> = edges.iter().filter(|e| replaces(e)).cloned().collect();
            if replaced.is_empty() && edges.len() >= MAX_EDGES {
                return Err("The Hub cannot store more connections.".to_owned());
            }
            edges.retain(|known| !replaces(known));
            edges.push(edge.clone());
            replaced
        };
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        for old in replaced.iter().filter(|old| !old.same_connection(&edge)) {
            pg.groups
                .delete_topology_edge(&old.source_asset_id, &old.target_asset_id, old.relation)
                .await
                .map_err(|err| format!("replace topology edge: {err}"))?;
        }
        pg.groups
            .upsert_topology_edge(row(&edge))
            .await
            .map_err(|err| format!("persist topology edge: {err}"))
    }

    /// Puts `new` in the place of `old`. Returns `false` when another edge already is the
    /// same connection as `new`.
    pub async fn change(&self, old: &Edge, new: Edge) -> Result<bool, String> {
        if self.contains(&new) {
            return Ok(false);
        }
        if let Some(pg) = &self.pg {
            let (old, new) = (row(old), row(&new));
            let saved = pg.groups.replace_topology_edge(&old, &new);
            saved.await.map_err(|err| err.to_string())?;
        }
        let mut edges = self.edges.write().unwrap_or_else(PoisonError::into_inner);
        edges.retain(|known| known.id != old.id && !known.same_connection(&new));
        edges.push(new);
        Ok(true)
    }

    /// Removes the edge with this id and returns it. Keeps it when the database does.
    pub async fn remove(&self, id: &str) -> Result<Option<Edge>, String> {
        let removed = {
            let mut edges = self.edges.write().unwrap_or_else(PoisonError::into_inner);
            let at = edges.iter().position(|known| known.id == id);
            at.map(|at| edges.remove(at))
        };
        let (Some(edge), Some(pg)) = (&removed, &self.pg) else {
            return Ok(removed);
        };
        let deleted = pg
            .groups
            .delete_topology_edge(&edge.source_asset_id, &edge.target_asset_id, edge.relation)
            .await;
        if let Err(err) = deleted {
            let mut edges = self.edges.write().unwrap_or_else(PoisonError::into_inner);
            edges.push(edge.clone());
            return Err(format!("delete topology edge: {err}"));
        }
        Ok(removed)
    }

    /// Drops the links of a device that was removed. The caller deletes them in the database.
    pub(crate) fn forget_device(&self, device: &str) {
        let mut edges = self.edges.write().unwrap_or_else(PoisonError::into_inner);
        edges.retain(|edge| edge.source_asset_id != device && edge.target_asset_id != device);
    }

    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let rows = pg
            .groups
            .list_topology_edges()
            .await
            .map_err(|err| format!("hydrate topology edges: {err}"))?;
        let edges = rows.into_iter().map(|row| Edge {
            created_unix: row.updated_unix,
            ..Edge::new(row.source_asset_id, row.target_asset_id, &row.relation)
        });
        self.replace(edges.collect());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Edge;

    /// Risk: "pve01 hosts plex" is stored as "pve01 hosted on plex", which is backwards.
    #[test]
    fn hosts_is_turned_around() {
        let hosts = Edge::new("pve01".to_owned(), "plex".to_owned(), "hosts");
        let hosted_on = Edge::new("plex".to_owned(), "pve01".to_owned(), "hosted-on");
        assert_eq!(hosts.source_asset_id, "plex");
        assert_eq!(hosts.target_asset_id, "pve01");
        assert_eq!(hosts.relation, "hosted_on");
        assert_eq!(hosts.id, hosted_on.id);
    }
}
