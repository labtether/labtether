//! Thread-safe in-memory manager for host groups, maintenance windows, and failover policies.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use labtether_protocol::canonical_enrollment_asset_id;

use super::{
    FailoverDecision, FailoverPolicy, GroupError, GroupProfile, HostGroup, MaintenanceStatus,
    MaintenanceWindow, normalize_asset_id, normalize_id,
};

#[derive(Debug, Default)]
struct GroupState {
    groups: BTreeMap<String, HostGroup>,
    members: BTreeMap<String, BTreeSet<String>>,
    asset_groups: BTreeMap<String, BTreeSet<String>>,
    windows: BTreeMap<String, MaintenanceWindow>,
    group_windows: BTreeMap<String, BTreeSet<String>>,
    failover_policies: BTreeMap<String, FailoverPolicy>,
}

/// Manages host groups, membership, maintenance windows, and failover policy evaluation.
#[derive(Debug, Default)]
pub struct GroupManager {
    inner: RwLock<GroupState>,
}

impl GroupManager {
    pub fn new() -> Self {
        Self::default()
    }

    fn read_state(&self) -> RwLockReadGuard<'_, GroupState> {
        self.inner.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_state(&self) -> RwLockWriteGuard<'_, GroupState> {
        self.inner.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn hydrate_group(state: &GroupState, group: &HostGroup) -> HostGroup {
        let mut hydrated = group.clone();
        hydrated.member_asset_ids = state
            .members
            .get(&group.id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        hydrated
    }

    pub fn create_group(
        &self,
        id: &str,
        name: &str,
        description: &str,
        profile: GroupProfile,
        now_unix: i64,
    ) -> Result<HostGroup, GroupError> {
        let group_id = normalize_id(id, "group_id")?;
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(GroupError::EmptyName);
        }
        let normalized_profile = profile.validate_and_normalize()?;

        let mut state = self.write_state();
        if state.groups.contains_key(&group_id) {
            return Err(GroupError::DuplicateId {
                entity: "group",
                id: group_id,
            });
        }
        if state
            .groups
            .values()
            .any(|g| g.name.eq_ignore_ascii_case(trimmed_name))
        {
            return Err(GroupError::DuplicateName(trimmed_name.to_owned()));
        }

        let group = HostGroup {
            id: group_id.clone(),
            name: trimmed_name.to_owned(),
            description: description.trim().to_owned(),
            profile: normalized_profile,
            member_asset_ids: Vec::new(),
            created_unix: now_unix,
            updated_unix: now_unix,
        };
        state.groups.insert(group_id.clone(), group.clone());
        state.members.insert(group_id, BTreeSet::new());
        Ok(group)
    }

    pub fn get_group(&self, group_id: &str) -> Option<HostGroup> {
        let id = group_id.trim();
        let state = self.read_state();
        state
            .groups
            .get(id)
            .map(|group| Self::hydrate_group(&state, group))
    }

    pub fn list_groups(&self) -> Vec<HostGroup> {
        let state = self.read_state();
        state
            .groups
            .values()
            .map(|group| Self::hydrate_group(&state, group))
            .collect()
    }

    pub fn update_group(
        &self,
        group_id: &str,
        name: Option<&str>,
        description: Option<&str>,
        profile: Option<GroupProfile>,
        now_unix: i64,
    ) -> Result<HostGroup, GroupError> {
        let id = normalize_id(group_id, "group_id")?;
        let normalized_name = match name {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(GroupError::EmptyName);
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        let normalized_profile = match profile {
            Some(p) => Some(p.validate_and_normalize()?),
            None => None,
        };

        let mut state = self.write_state();
        if let Some(ref candidate) = normalized_name
            && state
                .groups
                .values()
                .any(|g| g.id != id && g.name.eq_ignore_ascii_case(candidate))
        {
            return Err(GroupError::DuplicateName(candidate.clone()));
        }

        let Some(group) = state.groups.get_mut(&id) else {
            return Err(GroupError::GroupNotFound(id));
        };
        if let Some(next_name) = normalized_name {
            group.name = next_name;
        }
        if let Some(next_description) = description {
            group.description = next_description.trim().to_owned();
        }
        if let Some(next_profile) = normalized_profile {
            group.profile = next_profile;
        }
        group.updated_unix = now_unix;
        let updated = group.clone();
        Ok(Self::hydrate_group(&state, &updated))
    }

    /// Deletes a group along with its memberships, maintenance windows, and failover policy.
    pub fn delete_group(&self, group_id: &str) -> Result<HostGroup, GroupError> {
        let id = normalize_id(group_id, "group_id")?;
        let mut state = self.write_state();
        let Some(mut removed) = state.groups.remove(&id) else {
            return Err(GroupError::GroupNotFound(id));
        };

        if let Some(member_ids) = state.members.remove(&id) {
            for asset_id in &member_ids {
                if let Some(groups_for_asset) = state.asset_groups.get_mut(asset_id) {
                    groups_for_asset.remove(&id);
                    if groups_for_asset.is_empty() {
                        state.asset_groups.remove(asset_id);
                    }
                }
            }
            removed.member_asset_ids = member_ids.into_iter().collect();
        }

        if let Some(window_ids) = state.group_windows.remove(&id) {
            for window_id in window_ids {
                state.windows.remove(&window_id);
            }
        }
        state.failover_policies.remove(&id);
        Ok(removed)
    }

    pub fn add_member(&self, group_id: &str, asset_id: &str) -> Result<String, GroupError> {
        let gid = normalize_id(group_id, "group_id")?;
        let aid = normalize_asset_id(asset_id, "asset_id")?;

        let mut state = self.write_state();
        if !state.groups.contains_key(&gid) {
            return Err(GroupError::GroupNotFound(gid));
        }
        state
            .members
            .entry(gid.clone())
            .or_default()
            .insert(aid.clone());
        state
            .asset_groups
            .entry(aid.clone())
            .or_default()
            .insert(gid);
        Ok(aid)
    }

    pub fn remove_member(&self, group_id: &str, asset_id: &str) -> Result<bool, GroupError> {
        let gid = normalize_id(group_id, "group_id")?;
        let aid = normalize_asset_id(asset_id, "asset_id")?;

        let mut state = self.write_state();
        if !state.groups.contains_key(&gid) {
            return Err(GroupError::GroupNotFound(gid));
        }
        let removed = state
            .members
            .get_mut(&gid)
            .is_some_and(|set| set.remove(&aid));
        if removed && let Some(groups_for_asset) = state.asset_groups.get_mut(&aid) {
            groups_for_asset.remove(&gid);
            if groups_for_asset.is_empty() {
                state.asset_groups.remove(&aid);
            }
        }
        Ok(removed)
    }

    pub fn list_members(&self, group_id: &str) -> Result<Vec<String>, GroupError> {
        let gid = normalize_id(group_id, "group_id")?;
        let state = self.read_state();
        if !state.groups.contains_key(&gid) {
            return Err(GroupError::GroupNotFound(gid));
        }
        Ok(state
            .members
            .get(&gid)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default())
    }

    pub fn create_maintenance_window(
        &self,
        window: MaintenanceWindow,
    ) -> Result<MaintenanceWindow, GroupError> {
        let window_id = normalize_id(&window.id, "window_id")?;
        let group_id = normalize_id(&window.group_id, "group_id")?;
        if window.ends_unix <= window.starts_unix {
            return Err(GroupError::InvalidWindowRange {
                starts_unix: window.starts_unix,
                ends_unix: window.ends_unix,
            });
        }

        let mut state = self.write_state();
        if !state.groups.contains_key(&group_id) {
            return Err(GroupError::GroupNotFound(group_id));
        }
        if state.windows.contains_key(&window_id) {
            return Err(GroupError::DuplicateId {
                entity: "maintenance_window",
                id: window_id,
            });
        }

        let stored = MaintenanceWindow {
            id: window_id.clone(),
            group_id: group_id.clone(),
            reason: window.reason.trim().to_owned(),
            starts_unix: window.starts_unix,
            ends_unix: window.ends_unix,
            suppress_alerts: window.suppress_alerts,
            block_power_actions: window.block_power_actions,
            created_by: window.created_by.trim().to_owned(),
            cancelled: window.cancelled,
        };
        state.windows.insert(window_id.clone(), stored.clone());
        state
            .group_windows
            .entry(group_id)
            .or_default()
            .insert(window_id);
        Ok(stored)
    }

    pub fn cancel_maintenance_window(
        &self,
        window_id: &str,
    ) -> Result<MaintenanceWindow, GroupError> {
        let id = normalize_id(window_id, "window_id")?;
        let mut state = self.write_state();
        let Some(window) = state.windows.get_mut(&id) else {
            return Err(GroupError::WindowNotFound(id));
        };
        window.cancelled = true;
        Ok(window.clone())
    }

    pub fn list_maintenance_windows(
        &self,
        group_id: &str,
    ) -> Result<Vec<MaintenanceWindow>, GroupError> {
        let gid = normalize_id(group_id, "group_id")?;
        let state = self.read_state();
        if !state.groups.contains_key(&gid) {
            return Err(GroupError::GroupNotFound(gid));
        }
        let windows = state
            .group_windows
            .get(&gid)
            .into_iter()
            .flat_map(|ids| ids.iter())
            .filter_map(|wid| state.windows.get(wid).cloned())
            .collect();
        Ok(windows)
    }

    /// Returns combined active maintenance flags across every group containing `asset_id`.
    pub fn is_in_maintenance(&self, asset_id: &str, now_unix: i64) -> MaintenanceStatus {
        let canonical = canonical_enrollment_asset_id(asset_id);
        if canonical.is_empty() {
            return MaintenanceStatus::default();
        }

        let state = self.read_state();
        let Some(group_ids) = state.asset_groups.get(&canonical) else {
            return MaintenanceStatus::default();
        };

        let mut active_ids = BTreeSet::new();
        let mut suppress_alerts = false;
        let mut block_power_actions = false;

        for group_id in group_ids {
            let Some(window_ids) = state.group_windows.get(group_id) else {
                continue;
            };
            for window_id in window_ids {
                let Some(window) = state.windows.get(window_id) else {
                    continue;
                };
                if window.is_active_at(now_unix) {
                    suppress_alerts |= window.suppress_alerts;
                    block_power_actions |= window.block_power_actions;
                    active_ids.insert(window.id.clone());
                }
            }
        }

        MaintenanceStatus {
            in_maintenance: !active_ids.is_empty(),
            suppress_alerts,
            block_power_actions,
            active_window_ids: active_ids.into_iter().collect(),
        }
    }

    pub fn set_failover_policy(
        &self,
        policy: FailoverPolicy,
    ) -> Result<FailoverPolicy, GroupError> {
        let id = normalize_id(&policy.id, "policy_id")?;
        let group_id = normalize_id(&policy.group_id, "group_id")?;
        let primary_asset_id = normalize_asset_id(&policy.primary_asset_id, "primary_asset_id")?;
        if policy.health_quorum == 0 {
            return Err(GroupError::InvalidFailoverPolicy(
                "health_quorum must be at least 1".to_owned(),
            ));
        }

        let mut seen = BTreeSet::new();
        let mut standbys = Vec::with_capacity(policy.standby_asset_ids.len());
        for raw in &policy.standby_asset_ids {
            let standby = normalize_asset_id(raw, "standby_asset_id")?;
            if standby == primary_asset_id {
                return Err(GroupError::InvalidFailoverPolicy(
                    "primary asset cannot also be listed as a standby".to_owned(),
                ));
            }
            if seen.insert(standby.clone()) {
                standbys.push(standby);
            }
        }

        let mut state = self.write_state();
        if !state.groups.contains_key(&group_id) {
            return Err(GroupError::GroupNotFound(group_id));
        }

        let stored = FailoverPolicy {
            id,
            group_id: group_id.clone(),
            primary_asset_id,
            standby_asset_ids: standbys,
            health_quorum: policy.health_quorum,
            auto_failover: policy.auto_failover,
        };
        state.failover_policies.insert(group_id, stored.clone());
        Ok(stored)
    }

    pub fn get_failover_policy(&self, group_id: &str) -> Option<FailoverPolicy> {
        let state = self.read_state();
        state.failover_policies.get(group_id.trim()).cloned()
    }

    pub fn remove_failover_policy(&self, group_id: &str) -> Result<FailoverPolicy, GroupError> {
        let gid = normalize_id(group_id, "group_id")?;
        let mut state = self.write_state();
        state
            .failover_policies
            .remove(&gid)
            .ok_or(GroupError::FailoverPolicyNotFound(gid))
    }

    /// Evaluates whether a group stays on its primary, fails over to the first healthy
    /// standby in priority order, or holds because quorum is not met.
    ///
    /// Quorum counts only healthy assets listed as the policy's primary or standbys.
    pub fn evaluate_failover(
        &self,
        group_id: &str,
        online_assets: &BTreeSet<String>,
    ) -> Result<FailoverDecision, GroupError> {
        let gid = normalize_id(group_id, "group_id")?;
        let state = self.read_state();
        if !state.groups.contains_key(&gid) {
            return Err(GroupError::GroupNotFound(gid));
        }
        let Some(policy) = state.failover_policies.get(&gid) else {
            return Err(GroupError::FailoverPolicyNotFound(gid));
        };

        let online: BTreeSet<String> = online_assets
            .iter()
            .map(|id| canonical_enrollment_asset_id(id))
            .filter(|id| !id.is_empty())
            .collect();

        let primary_online = online.contains(&policy.primary_asset_id);
        let healthy_standbys: Vec<&str> = policy
            .standby_asset_ids
            .iter()
            .filter(|id| online.contains(id.as_str()))
            .map(String::as_str)
            .collect();
        let online_count = usize::from(primary_online) + healthy_standbys.len();

        if online_count < policy.health_quorum {
            return Ok(FailoverDecision::QuorumNotMet {
                primary_asset_id: policy.primary_asset_id.clone(),
                online_count,
                health_quorum: policy.health_quorum,
            });
        }
        if primary_online {
            return Ok(FailoverDecision::StayOnPrimary {
                primary_asset_id: policy.primary_asset_id.clone(),
                online_count,
                health_quorum: policy.health_quorum,
            });
        }
        if let Some(target) = healthy_standbys.first() {
            return Ok(FailoverDecision::Failover {
                from_asset_id: policy.primary_asset_id.clone(),
                to_asset_id: (*target).to_owned(),
                online_count,
                health_quorum: policy.health_quorum,
                auto_failover: policy.auto_failover,
            });
        }
        Ok(FailoverDecision::NoHealthyStandby {
            primary_asset_id: policy.primary_asset_id.clone(),
            online_count,
            health_quorum: policy.health_quorum,
        })
    }
}
