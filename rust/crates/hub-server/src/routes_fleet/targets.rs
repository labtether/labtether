//! Finds the devices that a saved target means: a device id, a group or a device name.
//!
//! A device chooses its own name, so a name never takes the place of a group or of a
//! device id, and nothing is sent when a target could mean two things.

use labtether_hub_core::groups::is_group_id;
use labtether_hub_db::StoredAsset;
use labtether_protocol::canonical_enrollment_asset_id;

use super::{ApiError, FleetApiState, FleetData};

enum Target {
    /// The id of a device.
    Device(String),
    Group {
        name: String,
        members: Vec<String>,
    },
    /// Neither a device nor a group that the Hub knows.
    Unknown,
}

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

    async fn find_target(&self, devices: &[StoredAsset], target: &str) -> Result<Target, ApiError> {
        let group = self.read(|data| find_group(data, target))?;
        if group.is_some() && device_by_id(devices, target).is_some() {
            return Err(ApiError::conflict(format!(
                "{target} is a device and a group, so nothing was sent."
            )));
        }
        if let Some((name, members)) = group {
            return Ok(Target::Group { name, members });
        }
        let device = find_device(devices, target)?;
        Ok(device.map_or(Target::Unknown, Target::Device))
    }

    /// Returns the ids of the devices that `target` means.
    pub(super) async fn expand_target(&self, target: &str) -> Result<Vec<String>, ApiError> {
        let target = target.trim();
        let devices = self.known_devices().await?;
        match self.find_target(&devices, target).await? {
            Target::Device(id) => Ok(vec![id]),
            Target::Unknown => Ok(vec![target.to_owned()]),
            Target::Group { name, members } if members.is_empty() => {
                Err(ApiError::conflict(format!("{name} has no devices.")))
            }
            Target::Group { members, .. } => members
                .into_iter()
                .map(|member| Ok(find_device(&devices, &member)?.unwrap_or(member)))
                .collect(),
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
            let found = self.find_target(&devices, &target).await?;
            saved.push(match found {
                Target::Device(id) => id,
                Target::Unknown if is_group_id(&target) => {
                    return Err(ApiError::bad_request(format!(
                        "There is no group {target}."
                    )));
                }
                Target::Group { .. } | Target::Unknown => target,
            });
        }
        Ok(saved)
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
        let mut ids = Vec::with_capacity(members.len());
        for member in members {
            let id = find_device(&devices, &member)?.unwrap_or(member);
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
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
