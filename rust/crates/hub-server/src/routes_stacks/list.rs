//! All stacks in one list: those that agents report, and those that only show as labels on
//! the containers of a Docker host.

use std::collections::{BTreeMap, HashSet};

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use labtether_client_core::stacks::{
    StackContainer, StackDevice, StackList, StackRecord, StackRun,
};
use labtether_protocol::{DeviceStack, StackReply, StackRequest};
use tokio::task::JoinSet;

use super::{READ_LIMIT, StacksApiState, said};
use crate::http_util::{ApiError, require_bearer};
use crate::routes_connectors::LiveContainers;

fn record(device: &StackDevice, stack: DeviceStack) -> StackRecord {
    let containers = stack.containers.into_iter().map(|item| StackContainer {
        id: item.id,
        name: item.name,
        image: item.image,
        state: item.state,
        status: item.status,
    });
    StackRecord {
        name: stack.name,
        device_id: Some(device.id.clone()),
        host_name: device.name.clone(),
        managed: stack.managed,
        has_env: stack.has_env,
        file: Some(stack.file).filter(|file| !file.is_empty()),
        containers: containers.collect(),
        last_run: stack.last_run.map(|run| StackRun {
            action: run.action,
            ok: run.ok,
            started_unix: run.started_unix,
            finished_unix: run.finished_unix,
        }),
    }
}

/// Adds the stacks that no agent reports. Containers have the same IDs on both ways, so one
/// that an agent listed is not shown twice.
fn add_from_hosts(list: &mut StackList, live: LiveContainers) {
    let reported = list.stacks.iter().flat_map(|stack| &stack.containers);
    let reported: HashSet<String> = reported.map(|container| container.id.clone()).collect();
    let names: BTreeMap<_, _> = live
        .hosts
        .iter()
        .map(|host| (host.connector_id.as_str(), host.name.as_str()))
        .collect();
    let mut found: BTreeMap<(String, String), StackRecord> = BTreeMap::new();
    for item in live.containers {
        let summary = item.record.summary;
        let Some(name) = item.stack.filter(|_| !reported.contains(&summary.id)) else {
            continue;
        };
        let key = (summary.host_asset_id.clone(), name.clone());
        let host = names.get(summary.host_asset_id.as_str());
        let stack = found.entry(key).or_insert_with(|| StackRecord {
            name,
            host_name: host.copied().unwrap_or_default().to_owned(),
            ..StackRecord::default()
        });
        stack.containers.push(StackContainer {
            id: summary.id,
            name: summary.name,
            image: summary.image,
            state: summary.state,
            status: summary.status,
        });
    }
    list.stacks.extend(found.into_values());
}

pub(super) async fn list(
    State(state): State<StacksApiState>,
    headers: HeaderMap,
) -> Result<Json<StackList>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let offering = state.agents.stack_devices();
    let known = state.devices.list().await;
    let known = known.map_err(|_| ApiError::internal("The Hub could not read its devices."))?;
    let mut list = StackList::default();
    let mut asked = JoinSet::new();
    for asset in known {
        if !offering.contains(&asset.asset_id) {
            continue;
        }
        let device = StackDevice {
            id: asset.asset_id,
            name: asset.name,
        };
        list.devices.push(device.clone());
        let agents = state.agents.clone();
        asked.spawn(async move {
            let answer = agents.ask_stacks(&device.id, StackRequest::List, READ_LIMIT);
            let answer = said(&device.name, answer.await);
            (device, answer)
        });
    }
    let live = state.connectors.live_containers().await?;
    while let Some(answer) = asked.join_next().await {
        match answer {
            Ok((device, Ok(StackReply::Stacks { stacks }))) => {
                let stacks = stacks.into_iter().map(|stack| record(&device, stack));
                list.stacks.extend(stacks);
            }
            Ok((_, Err(problem))) => list.problems.push(problem.message().to_owned()),
            _ => {}
        }
    }
    add_from_hosts(&mut list, live);
    list.stacks.sort_by(|a, b| {
        let key = |stack: &StackRecord| (stack.name.clone(), stack.host_name.clone());
        key(a).cmp(&key(b))
    });
    list.devices.sort_by(|a, b| a.name.cmp(&b.name));
    list.problems.sort();
    Ok(Json(list))
}
