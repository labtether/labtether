//! Discovers an Unraid server's array, cache pools, SMART health, Docker containers, and VMs.

use std::collections::BTreeMap;

use labtether_client_core::connections::{ConnectionKind, StorageVolume};
use labtether_connector_storage::{UnraidArrayDisk, UnraidPhysicalDisk, UnraidSnapshot};
use labtether_hub_core::telemetry::MetricPoint;

use super::access::Access;
use super::discover::{
    Discovery, MAX_ASSETS, MAX_VOLUMES, Place, STOPPED, UNKNOWN, Wrong, count, failed, in_words,
    what,
};
use super::inventory::{GuestBackend, GuestPlace, UnraidContainerHost};

pub(super) async fn ask_unraid(access: &Access, place: &Place<'_>) -> Result<Discovery, Wrong> {
    let client = access.unraid()?;
    let snapshot = client.snapshot().await.map_err(failed)?;
    Ok(read_unraid(snapshot, place))
}

fn read_unraid(snap: UnraidSnapshot, place: &Place<'_>) -> Discovery {
    let id = place.prefix.clone();
    let host_name = match snap.hostname.trim() {
        "" => place.name.to_owned(),
        name => name.to_owned(),
    };
    let mut discovery = Discovery::default();
    discovery
        .assets
        .push(place.asset(id.clone(), &host_name, "online", what("nas", "storage")));

    push_storage(&mut discovery.found.volumes, &id, &snap, place.now_unix);

    if let Some(max_temp) = max_disk_temp_c(&snap) {
        discovery.metrics.push(MetricPoint {
            asset_id: id.clone(),
            metric: "disk.temp_c.max".to_owned(),
            value: max_temp as f64,
            recorded_unix: place.now_unix,
        });
    }

    let mut guests = BTreeMap::new();
    for vm in snap.vms {
        if discovery.assets.len() >= MAX_ASSETS {
            break;
        }
        let vm_id = vm.id.trim();
        if vm_id.is_empty() || vm_id.contains('/') {
            continue;
        }
        let vm_asset_id = format!("{}:vm:{vm_id}", place.prefix);
        let vm_name = match vm.name.trim() {
            "" => vm_id.to_owned(),
            name => name.to_owned(),
        };
        let status = vm_status(&vm.state);
        discovery.assets.push(place.asset(
            vm_asset_id.clone(),
            &vm_name,
            status,
            what("vm", "guest"),
        ));
        guests.insert(
            vm_asset_id,
            GuestPlace {
                host_name: host_name.clone(),
                node_asset_id: id.clone(),
                origin: ConnectionKind::Unraid,
                backend: GuestBackend::Unraid {
                    vm_id: vm_id.to_owned(),
                },
                name: vm_name,
            },
        );
    }
    discovery.found.guests = guests;

    let container_count = snap.containers.len();
    if !snap.containers.is_empty() {
        discovery.found.unraid_containers = Some(UnraidContainerHost {
            host_asset_id: id,
            name: host_name,
            containers: snap.containers,
        });
    }

    discovery.found.words = summary_words(
        &snap.version,
        &snap.array_state,
        container_count,
        discovery.found.guests.len(),
    );
    discovery
}

fn push_storage(
    volumes: &mut Vec<StorageVolume>,
    asset_id: &str,
    snap: &UnraidSnapshot,
    now_unix: i64,
) {
    if snap.array_capacity.is_some() || !snap.array_state.trim().is_empty() {
        let problem = array_problem(&snap.array_state, &snap.array_disks, &snap.parity_disks);
        let used_bytes = snap.array_capacity.as_ref().and_then(|c| c.used_bytes);
        let total_bytes = snap
            .array_capacity
            .as_ref()
            .and_then(|c| c.total_bytes)
            .filter(|&size| size > 0);
        volumes.push(StorageVolume {
            asset_id: asset_id.to_owned(),
            name: "Array".to_owned(),
            kind: "Unraid array".to_owned(),
            problem,
            used_bytes,
            total_bytes,
            checked_unix: now_unix,
        });
    }

    for cache in &snap.cache_disks {
        if volumes.len() >= MAX_VOLUMES {
            break;
        }
        let problem = disk_problem(cache);
        if cache.fs_size_bytes.is_none() && problem.is_none() {
            continue;
        }
        let name = disk_label(&cache.name, &cache.device, "Cache");
        volumes.push(StorageVolume {
            asset_id: asset_id.to_owned(),
            name,
            kind: "Cache pool".to_owned(),
            problem,
            used_bytes: cache.fs_used_bytes,
            total_bytes: cache.fs_size_bytes.filter(|&size| size > 0),
            checked_unix: now_unix,
        });
    }

    for disk in &snap.physical_disks {
        if volumes.len() >= MAX_VOLUMES {
            break;
        }
        if let Some(problem) = smart_problem(disk) {
            let name = disk_label(&disk.name, &disk.device, "Disk");
            volumes.push(StorageVolume {
                asset_id: asset_id.to_owned(),
                name,
                kind: "SMART disk".to_owned(),
                problem: Some(problem),
                used_bytes: None,
                total_bytes: disk.size_bytes.filter(|&size| size > 0),
                checked_unix: now_unix,
            });
        }
    }
}

fn array_problem(
    state: &str,
    data_disks: &[UnraidArrayDisk],
    parity_disks: &[UnraidArrayDisk],
) -> Option<String> {
    let trimmed = state.trim();
    if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("started") {
        return Some(in_words(trimmed));
    }
    for disk in parity_disks.iter().chain(data_disks.iter()) {
        if let Some(problem) = disk_problem(disk) {
            let label = disk_label(&disk.name, &disk.device, "Disk");
            return Some(format!("{label}: {problem}"));
        }
    }
    None
}

fn disk_problem(disk: &UnraidArrayDisk) -> Option<String> {
    if disk.num_errors > 0 {
        return Some(format!("{} errors", disk.num_errors));
    }
    let status = disk.status.trim();
    if status.is_empty()
        || status.eq_ignore_ascii_case("disk_ok")
        || status.eq_ignore_ascii_case("ok")
    {
        return None;
    }
    let lower = status.to_ascii_lowercase();
    if lower.contains("dsbl") || lower.contains("disabled") {
        Some("Disabled".to_owned())
    } else if lower.contains("invalid") {
        Some("Invalid".to_owned())
    } else if lower.contains("wrong") {
        Some("Wrong disk".to_owned())
    } else if lower.contains("np") {
        Some("Not present".to_owned())
    } else {
        Some(in_words(status))
    }
}

fn smart_problem(disk: &UnraidPhysicalDisk) -> Option<String> {
    let status = disk.smart_status.trim();
    if status.is_empty()
        || status.eq_ignore_ascii_case("ok")
        || status.eq_ignore_ascii_case("passed")
        || status.eq_ignore_ascii_case("unknown")
    {
        return None;
    }
    Some(format!("SMART {}", in_words(status)))
}

fn disk_label(name: &str, device: &str, fallback: &str) -> String {
    let name = name.trim();
    if !name.is_empty() {
        return name.to_owned();
    }
    let device = device.trim();
    if !device.is_empty() {
        return device.to_owned();
    }
    fallback.to_owned()
}

fn max_disk_temp_c(snap: &UnraidSnapshot) -> Option<i64> {
    let array_temps = snap
        .array_disks
        .iter()
        .chain(snap.cache_disks.iter())
        .chain(snap.parity_disks.iter())
        .filter_map(|d| d.temp_c);
    let physical_temps = snap.physical_disks.iter().filter_map(|d| d.temperature_c);
    array_temps
        .chain(physical_temps)
        .filter(|t| (-20..=150).contains(t))
        .max()
}

fn vm_status(raw: &str) -> &'static str {
    match raw.trim().to_ascii_uppercase().as_str() {
        "RUNNING" => "online",
        "SHUTOFF" | "SHUTDOWN" | "PAUSED" | "PMSUSPENDED" | "STOPPED" => STOPPED,
        _ => UNKNOWN,
    }
}

fn summary_words(version: &str, array_state: &str, containers: usize, vms: usize) -> String {
    let mut parts = Vec::new();
    let version = version.trim();
    if version.is_empty() {
        parts.push("Unraid".to_owned());
    } else {
        parts.push(format!("Unraid {version}"));
    }
    let array_state = array_state.trim();
    if !array_state.is_empty() {
        parts.push(format!("array {}", array_state.to_ascii_lowercase()));
    }
    if containers > 0 {
        parts.push(count(containers, "container"));
    }
    if vms > 0 {
        parts.push(count(vms, "VM"));
    }
    parts.join(", ")
}
