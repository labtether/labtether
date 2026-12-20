//! Thread-safe in-memory topology graph with cycle rejection and BFS blast-radius traversal.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use labtether_protocol::canonical_enrollment_asset_id;

use super::{
    GroupError, ImpactNode, ImpactReport, TopologyEdge, TopologyGraph, TopologyRelation,
    normalize_asset_id,
};

type EdgeKey = (String, String, TopologyRelation);

/// Directed asset topology store guarding `DependsOn`/`HostedOn` acyclicity.
#[derive(Debug, Default)]
pub struct TopologyStore {
    edges: RwLock<BTreeMap<EdgeKey, TopologyEdge>>,
}

impl TopologyStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn read_edges(&self) -> RwLockReadGuard<'_, BTreeMap<EdgeKey, TopologyEdge>> {
        self.edges.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_edges(&self) -> RwLockWriteGuard<'_, BTreeMap<EdgeKey, TopologyEdge>> {
        self.edges.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// Inserts or updates a directed edge. Rejects self-loops, non-finite or negative
    /// latency, and cycles across the combined `DependsOn`/`HostedOn` subgraph.
    pub fn add_edge(
        &self,
        source_asset_id: &str,
        target_asset_id: &str,
        relation: TopologyRelation,
        latency_ms: Option<f64>,
        updated_unix: i64,
    ) -> Result<TopologyEdge, GroupError> {
        let source = normalize_asset_id(source_asset_id, "source_asset_id")?;
        let target = normalize_asset_id(target_asset_id, "target_asset_id")?;
        if source == target {
            return Err(GroupError::SelfLoop(source));
        }
        if let Some(ms) = latency_ms
            && (!ms.is_finite() || ms < 0.0)
        {
            return Err(GroupError::InvalidLatency);
        }

        let key = (source.clone(), target.clone(), relation);
        let mut edges = self.write_edges();
        if relation.is_acyclic()
            && !edges.contains_key(&key)
            && acyclic_path_exists(&edges, &target, &source)
        {
            return Err(GroupError::CycleDetected {
                source_asset_id: source,
                target_asset_id: target,
                relation,
            });
        }

        let edge = TopologyEdge {
            source_asset_id: source,
            target_asset_id: target,
            relation,
            latency_ms,
            updated_unix,
        };
        edges.insert(key, edge.clone());
        Ok(edge)
    }

    pub fn remove_edge(
        &self,
        source_asset_id: &str,
        target_asset_id: &str,
        relation: TopologyRelation,
    ) -> Result<TopologyEdge, GroupError> {
        let source = normalize_asset_id(source_asset_id, "source_asset_id")?;
        let target = normalize_asset_id(target_asset_id, "target_asset_id")?;
        let key = (source.clone(), target.clone(), relation);

        let mut edges = self.write_edges();
        edges.remove(&key).ok_or(GroupError::EdgeNotFound {
            source_asset_id: source,
            target_asset_id: target,
            relation,
        })
    }

    pub fn list_edges(&self) -> Vec<TopologyEdge> {
        self.read_edges().values().cloned().collect()
    }

    /// Computes all assets affected when `root_asset_id` goes offline, using BFS so each
    /// affected asset appears once at its shortest hop depth.
    pub fn downstream_impact(&self, root_asset_id: &str) -> ImpactReport {
        let root = canonical_enrollment_asset_id(root_asset_id);
        if root.is_empty() {
            return ImpactReport {
                root_asset_id: root,
                affected: Vec::new(),
            };
        }

        let affected = {
            let edges = self.read_edges();
            let mut adjacency: BTreeMap<&str, Vec<(&str, TopologyRelation)>> = BTreeMap::new();
            for edge in edges.values() {
                let (cause, affected) = if edge.relation.impact_flows_reverse() {
                    (edge.target_asset_id.as_str(), edge.source_asset_id.as_str())
                } else {
                    (edge.source_asset_id.as_str(), edge.target_asset_id.as_str())
                };
                adjacency
                    .entry(cause)
                    .or_default()
                    .push((affected, edge.relation));
            }

            let mut visited = BTreeSet::new();
            visited.insert(root.as_str());
            let mut queue = VecDeque::new();
            queue.push_back((root.as_str(), 0_usize));
            let mut affected = Vec::new();

            while let Some((current, depth)) = queue.pop_front() {
                let Some(neighbors) = adjacency.get(current) else {
                    continue;
                };
                for &(next, relation) in neighbors {
                    if visited.insert(next) {
                        let next_depth = depth + 1;
                        affected.push(ImpactNode {
                            asset_id: next.to_owned(),
                            depth: next_depth,
                            via_relation: relation,
                        });
                        queue.push_back((next, next_depth));
                    }
                }
            }

            affected.sort_by(|a, b| {
                a.depth
                    .cmp(&b.depth)
                    .then_with(|| a.asset_id.cmp(&b.asset_id))
            });
            affected
        };
        ImpactReport {
            root_asset_id: root,
            affected,
        }
    }

    /// Returns a deterministic snapshot of all nodes and edges for API/UI rendering.
    pub fn snapshot(&self) -> TopologyGraph {
        let edges = self.read_edges();
        let mut nodes = BTreeSet::new();
        let mut edge_list = Vec::with_capacity(edges.len());
        for edge in edges.values() {
            nodes.insert(edge.source_asset_id.clone());
            nodes.insert(edge.target_asset_id.clone());
            edge_list.push(edge.clone());
        }
        TopologyGraph {
            nodes: nodes.into_iter().collect(),
            edges: edge_list,
        }
    }
}

fn acyclic_path_exists(edges: &BTreeMap<EdgeKey, TopologyEdge>, start: &str, goal: &str) -> bool {
    let mut visited = BTreeSet::new();
    let mut stack = vec![start];
    visited.insert(start);

    while let Some(current) = stack.pop() {
        for edge in edges.values() {
            if !edge.relation.is_acyclic() || edge.source_asset_id != current {
                continue;
            }
            let next = edge.target_asset_id.as_str();
            if next == goal {
                return true;
            }
            if visited.insert(next) {
                stack.push(next);
            }
        }
    }
    false
}
