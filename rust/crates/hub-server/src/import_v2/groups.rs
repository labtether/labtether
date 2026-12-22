//! Groups with their devices and maintenance, and the links between devices.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::{Value, json};

use super::Plan;
use super::old_hub::{OldHub, unix};
use super::report::{Section, shown};

pub(super) struct MovedGroup {
    pub id: String,
    /// Old IDs of the devices that were directly in the group.
    pub devices: Vec<String>,
}

#[derive(Deserialize)]
struct OldGroup {
    id: String,
    name: String,
    slug: String,
    parent: Option<String>,
    created: i64,
    updated: i64,
}

#[derive(Deserialize)]
struct Member {
    id: String,
    group_id: String,
}

#[derive(Deserialize)]
struct OldWindow {
    id: String,
    group_id: String,
    name: String,
    starts: i64,
    ends: i64,
    suppress_alerts: bool,
    block_actions: bool,
    block_updates: bool,
}

pub(super) async fn add(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let sql = format!(
        "SELECT id, name, slug, parent_group_id AS parent, {} AS created, {} AS updated \
         FROM groups ORDER BY sort_order, name, id",
        unix("created_at"),
        unix("updated_at")
    );
    let groups: Vec<OldGroup> = old.rows(&sql).await?;
    let members = "SELECT id, group_id FROM assets WHERE group_id IS NOT NULL ORDER BY id";
    let members: Vec<Member> = old.rows(members).await?;
    let old_names: HashMap<&str, &str> = groups
        .iter()
        .map(|group| (group.id.as_str(), group.name.trim()))
        .collect();

    let mut section = Section::new("Groups");
    let (mut rows, mut member_rows) = (Vec::new(), Vec::new());
    let mut used = HashSet::new();
    let mut lost_members = HashSet::new();
    for (index, group) in groups.iter().enumerate() {
        let parent = group.parent.as_deref().and_then(|id| old_names.get(id));
        let name = free_name(group.name.trim(), parent.copied(), &mut used);
        let id = format!("grp-{}", index + 1);
        if let Some(parent) = parent {
            section.note(format!(
                "{} was inside {}. v3 has no groups inside groups, so it stands next to it.",
                shown(&name),
                shown(parent)
            ));
        }
        section.moves(&name);
        rows.push(json!({
            "id": id,
            "name": name,
            "description": "",
            "profile": { "slug": group.slug },
            "created_unix": group.created,
            "updated_unix": group.updated,
        }));
        let in_group = members.iter().filter(|member| member.group_id == group.id);
        let mut devices = Vec::new();
        let mut seen = HashSet::new();
        for member in in_group {
            devices.push(member.id.clone());
            match plan.devices.get(&member.id) {
                // Two entries of the old Hub can be one device now.
                Some(device) if !seen.insert(device) => {}
                Some(device) => member_rows.push(json!({ "group_id": id, "asset_id": device })),
                None => {
                    lost_members.insert(name.clone());
                }
            }
        }
        plan.groups
            .insert(group.id.clone(), MovedGroup { id, devices });
    }
    if !lost_members.is_empty() {
        let mut names: Vec<String> = lost_members.iter().map(|name| shown(name)).collect();
        names.sort();
        section.note(format!(
            "Devices that do not move are missing from: {}",
            names.join(", ")
        ));
    }
    plan.report.add(section);
    plan.put("asset_groups", rows);
    plan.put("asset_group_members", member_rows);
    add_maintenance(old, plan).await
}

/// v3 tells groups apart by name alone, without regard to capitals.
fn free_name(name: &str, parent: Option<&str>, used: &mut HashSet<String>) -> String {
    let name = if name.is_empty() { "Group" } else { name };
    let mut tries = vec![name.to_owned()];
    tries.extend(parent.map(|parent| format!("{parent} / {name}")));
    let numbered = (2..).map(|number| format!("{name} {number}"));
    let mut tries = tries.into_iter().chain(numbered);
    tries
        .find(|name| used.insert(name.to_lowercase()))
        .unwrap_or_default()
}

async fn add_maintenance(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let sql = format!(
        "SELECT id, group_id, name, {} AS starts, {} AS ends, suppress_alerts, block_actions, \
         block_updates FROM group_maintenance_windows ORDER BY start_at, id",
        unix("start_at"),
        unix("end_at")
    );
    let mut section = Section::new("Maintenance windows");
    let mut rows = Vec::new();
    for window in old.rows::<OldWindow>(&sql).await? {
        if window.ends <= plan.now {
            section.stays_many(1, Vec::new(), "They have ended.");
            continue;
        }
        let Some(group) = plan.groups.get(&window.group_id) else {
            section.stays(&window.name, "Its group does not move.");
            continue;
        };
        section.moves(&window.name);
        rows.push(json!({
            "id": window.id,
            "group_id": group.id,
            "reason": window.name,
            "starts_unix": window.starts,
            "ends_unix": window.ends.max(window.starts + 1),
            "suppress_alerts": window.suppress_alerts,
            "block_power_actions": window.block_actions,
            "block_updates": window.block_updates,
            "created_by": "import",
            "cancelled": false,
        }));
    }
    plan.report.add(section);
    plan.put("maintenance_windows", rows);
    Ok(())
}

#[derive(Deserialize)]
struct OldLink {
    source: String,
    target: String,
    relation: String,
    origin: String,
    updated: i64,
}

/// Lines on the Topology page.
pub(super) async fn add_links(old: &mut OldHub, plan: &mut Plan) -> Result<(), String> {
    let sql = format!(
        "SELECT source_asset_id AS source, target_asset_id AS target, \
         relationship_type AS relation, origin, {} AS updated FROM asset_edges \
         ORDER BY origin <> 'manual', created_at, id",
        unix("updated_at")
    );
    let mut section = Section::new("Topology");
    let mut kept: Vec<(String, String, &'static str)> = Vec::new();
    let mut rows = Vec::new();
    for link in old.rows::<OldLink>(&sql).await? {
        let name = format!(
            "{} - {}",
            plan.device_name(&link.source),
            plan.device_name(&link.target)
        );
        if matches!(link.origin.as_str(), "suggested" | "dismissed") {
            section.stays_many(
                1,
                Vec::new(),
                "2.0 suggested these links and nobody accepted them.",
            );
            continue;
        }
        let ends = plan
            .devices
            .get(&link.source)
            .zip(plan.devices.get(&link.target));
        let Some((source, target)) = ends else {
            section.stays(&name, "One of the two devices does not move.");
            continue;
        };
        let (source, target, relation) = match link.relation.as_str() {
            "runs_on" | "hosted_on" => (source, target, "hosted_on"),
            "contains" => (target, source, "hosted_on"),
            "depends_on" => (source, target, "depends_on"),
            "provides_to" => (target, source, "depends_on"),
            _ => (source, target, "connects_to"),
        };
        if source == target || leads_to(&kept, target, source, relation) {
            section.stays(&name, "In v3 this link would lead back to where it starts.");
            continue;
        }
        let edge = (source.clone(), target.clone(), relation);
        if kept.contains(&edge) {
            section.stays(&name, "Another link says the same.");
            continue;
        }
        section.moves(&name);
        rows.push(json!({
            "source_asset_id": source,
            "target_asset_id": target,
            "relation": relation,
            "latency_ms": Value::Null,
            "updated_unix": link.updated,
        }));
        kept.push(edge);
    }
    plan.report.add(section);
    plan.put("topology_edges", rows);
    Ok(())
}

/// Whether links of one direction already lead from `from` to `to`.
fn leads_to(kept: &[(String, String, &'static str)], from: &str, to: &str, relation: &str) -> bool {
    if relation == "connects_to" {
        return false;
    }
    let (mut open, mut seen) = (vec![from], HashSet::new());
    while let Some(at) = open.pop() {
        if at == to {
            return true;
        }
        if seen.insert(at) {
            let next = kept
                .iter()
                .filter(|(source, _, kind)| source == at && *kind != "connects_to");
            open.extend(next.map(|(_, target, _)| target.as_str()));
        }
    }
    false
}
