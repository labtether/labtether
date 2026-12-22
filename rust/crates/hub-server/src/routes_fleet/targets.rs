//! Finds the devices that a saved target means: the id of a device, or a group.
//!
//! A device chooses its own name, so a name counts only while a target is saved, and nothing
//! is sent when a target could mean two things.

use labtether_hub_db::StoredAsset;
use labtether_protocol::canonical_enrollment_asset_id;

use crate::devices::UNKNOWN_DEVICE;

use super::target_changes::TargetChanges;
use super::{ApiError, FleetApiState, FleetData};

fn device_by_id<'a>(devices: &'a [StoredAsset], target: &str) -> Option<&'a StoredAsset> {
    let canonical = canonical_enrollment_asset_id(target);
    devices
        .iter()
        .find(|device| device.asset_id == canonical || device.asset_id == target)
}

/// Finds a device by id, or by a name that only one device has.
fn find_device(devices: &[StoredAsset], target: &str) -> Result<Option<String>, ApiError> {
    if let Some(device) = device_by_id(devices, target) {
        return Ok(Some(device.asset_id.clone()));
    }
    let mut named = devices
        .iter()
        .filter(|device| device.name.eq_ignore_ascii_case(target));
    let first = named.next();
    if named.next().is_some() {
        return Err(ApiError::conflict(format!(
            "More than one device is called {target}. Use the device's ID."
        )));
    }
    Ok(first.map(|device| device.asset_id.clone()))
}

/// Finds a group by id, or by a name that only one group has.
fn find_group(data: &FleetData, target: &str) -> Result<Option<(String, Vec<String>)>, ApiError> {
    let mut groups = data.groups.get(target).into_iter().chain(
        data.groups
            .values()
            .filter(|group| group.id != target && group.name.eq_ignore_ascii_case(target)),
    );
    let first = groups.next();
    if groups.next().is_some() {
        return Err(ApiError::conflict(format!(
            "More than one group is called {target}. Use the group's ID."
        )));
    }
    Ok(first.map(|group| (group.name.clone(), group.asset_ids.clone())))
}

impl FleetApiState {
    pub(super) async fn known_devices(&self) -> Result<Vec<StoredAsset>, ApiError> {
        let devices = self.devices.list().await;
        devices.map_err(|_| ApiError::internal("The Hub could not read its database."))
    }

    /// Finds the group that `target` means, and its members.
    fn target_group(
        &self,
        devices: &[StoredAsset],
        target: &str,
    ) -> Result<Option<(String, Vec<String>)>, ApiError> {
        let group = self.read(|data| find_group(data, target))?;
        if group.is_some() && device_by_id(devices, target).is_some() {
            return Err(ApiError::conflict(format!(
                "{target} is a device and a group, so nothing was sent."
            )));
        }
        Ok(group)
    }

    /// Returns the ids of the devices that `target` means. A device counts by its id only,
    /// and a target that means nothing stays as it is, so that its step says so.
    pub(super) async fn expand_target(&self, target: &str) -> Result<Vec<String>, ApiError> {
        let target = target.trim();
        if target.ends_with(UNKNOWN_DEVICE) {
            return Ok(vec![target.to_owned()]);
        }
        let devices = self.known_devices().await?;
        let id = |target: &str| match device_by_id(&devices, target) {
            Some(device) => device.asset_id.clone(),
            None => target.to_owned(),
        };
        match self.target_group(&devices, target)? {
            None => Ok(vec![id(target)]),
            Some((name, members)) if members.is_empty() => {
                Err(ApiError::conflict(format!("{name} has no devices.")))
            }
            Some((_, members)) => Ok(members.iter().map(|member| id(member)).collect()),
        }
    }

    pub(super) async fn expand_targets(
        &self,
        targets: impl IntoIterator<Item = &str>,
    ) -> Result<Vec<String>, ApiError> {
        let mut devices: Vec<String> = Vec::new();
        for target in targets {
            for id in self.expand_target(target).await? {
                if !devices.contains(&id) {
                    devices.push(id);
                }
            }
        }
        Ok(devices)
    }

    /// Returns `targets` as they are saved: a device by its id, so that no other device
    /// can take its place later by using its name.
    pub(super) async fn saved_targets(
        &self,
        targets: Vec<String>,
    ) -> Result<Vec<String>, ApiError> {
        let devices = self.known_devices().await?;
        let mut saved = Vec::with_capacity(targets.len());
        for target in targets {
            if self.target_group(&devices, &target)?.is_some() {
                saved.push(target);
            } else if let Some(id) = find_device(&devices, &target)? {
                saved.push(id);
            } else {
                return Err(ApiError::bad_request(format!(
                    "There is no device or group called {target}."
                )));
            }
        }
        Ok(saved)
    }

    /// Changes targets that an older Hub saved by the name of a device to its id. One that
    /// means no device, or several, is marked for good, so that no device gets its commands
    /// by taking the name later. Runs at every start, because a restored backup can be old.
    pub(super) async fn fix_old_targets(&self, data: &mut FleetData) -> Result<(), String> {
        let devices = self.devices.list().await.map_err(|err| err.to_string())?;
        let changes = TargetChanges::find(data, |saved| {
            let target = saved.trim();
            if target.ends_with(UNKNOWN_DEVICE) || !matches!(find_group(data, target), Ok(None)) {
                return None;
            }
            let id = find_device(&devices, target).ok().flatten();
            Some(id.unwrap_or_else(|| format!("{target}{UNKNOWN_DEVICE}")))
        });
        if changes.is_empty() {
            return Ok(());
        }
        if let Some(pg) = &self.pg {
            let saved = pg.groups.save_targets(&changes.rows()).await;
            saved.map_err(|err| format!("save targets by device id: {err}"))?;
        }
        changes.apply(data);
        Ok(())
    }

    /// Refuses a group name that a device or a group other than `own_id` has.
    pub(super) fn check_group_name(
        &self,
        devices: &[StoredAsset],
        name: &str,
        own_id: Option<&str>,
    ) -> Result<(), ApiError> {
        if device_by_id(devices, name).is_some()
            || devices.iter().any(|d| d.name.eq_ignore_ascii_case(name))
        {
            return Err(ApiError::conflict(format!(
                "A device is called {name}. Give the group another name."
            )));
        }
        let taken = self.read(|data| {
            let mut others = data
                .groups
                .values()
                .filter(|group| Some(group.id.as_str()) != own_id);
            others.any(|group| {
                group.id.eq_ignore_ascii_case(name) || group.name.eq_ignore_ascii_case(name)
            })
        });
        if taken {
            return Err(ApiError::conflict(format!(
                "A group is already called {name}."
            )));
        }
        Ok(())
    }

    /// Returns the ids of `members`. All of them must be devices that the Hub has.
    pub(super) fn group_members(
        devices: &[StoredAsset],
        members: Vec<String>,
    ) -> Result<Vec<String>, ApiError> {
        let mut ids = Vec::with_capacity(members.len());
        for member in members {
            let id = find_device(devices, &member)?.ok_or_else(|| {
                ApiError::bad_request(format!("There is no device {member} on this Hub."))
            })?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Checks the name of a new group. Returns an id for it that no device has, and its
    /// members by their device ids.
    pub(super) async fn new_group(
        &self,
        name: &str,
        members: Vec<String>,
    ) -> Result<(String, Vec<String>), ApiError> {
        let devices = self.known_devices().await?;
        self.check_group_name(&devices, name, None)?;
        let ids = Self::group_members(&devices, members)?;
        let id = self.write(|data| {
            loop {
                let id = data.next_prefixed_id("grp");
                if device_by_id(&devices, &id).is_none() {
                    return id;
                }
            }
        });
        Ok((id, ids))
    }
}
