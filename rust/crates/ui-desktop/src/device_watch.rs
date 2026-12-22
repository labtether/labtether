//! Asks for the open part of a device, and for nothing else. Another part or another device
//! drops the question that is still on its way. A closed view asks for nothing.

use std::time::Duration;

use labtether_client_core::ClientError;
use labtether_ui_state::{DeviceQuery, HubFailure, PartData, PartQuery};
use tokio::sync::{mpsc, watch};

use crate::live::{Hub, HubUpdate};
use crate::tasks::time::{self, timeout};

/// Runs until the app drops the other end of `queries`.
pub(crate) async fn run(
    hub: Hub,
    mut queries: watch::Receiver<Option<DeviceQuery>>,
    updates: mpsc::UnboundedSender<HubUpdate>,
) {
    loop {
        let query = queries.borrow_and_update().clone();
        let asking = async {
            match query {
                Some(query) => follow(&hub, &query, &updates).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = queries.changed() => if changed.is_err() {
                return;
            },
            () = asking => {}
        }
    }
}

/// Asks again while the part stays open, as often as it changes.
async fn follow(hub: &Hub, query: &DeviceQuery, updates: &mpsc::UnboundedSender<HubUpdate>) {
    loop {
        let result = match timeout(patience(&query.part), ask(hub, query)).await {
            Ok(Ok(data)) => Ok(data),
            Ok(Err(error)) => Err(hub.explain(&error).await),
            Err(_) => Err(HubFailure::NoAnswer),
        };
        let pause = pause(&query.part, &result);
        let query = query.clone();
        let _ = updates.send(HubUpdate::Device { query, result });
        match pause {
            Some(pause) => time::pause(pause).await,
            None => std::future::pending().await,
        }
    }
}

/// How long to wait before the same question. `None` when only a person asks again.
fn pause(part: &PartQuery, result: &Result<PartData, HubFailure>) -> Option<Duration> {
    let secs = match part {
        PartQuery::Processes(_) | PartQuery::ServiceLog(_) => 10,
        PartQuery::Services => 30,
        PartQuery::History(_) | PartQuery::Disks | PartQuery::Network => 60,
        PartQuery::Updates | PartQuery::Installed => match result {
            Ok(PartData::Packages(_, Some(change))) if change.is_running() => 5,
            _ => return None,
        },
        PartQuery::Cron => return None,
    };
    Some(Duration::from_secs(secs))
}

/// A little longer than the Hub gives the device.
fn patience(part: &PartQuery) -> Duration {
    Duration::from_secs(match part {
        PartQuery::Updates | PartQuery::Installed => 120,
        PartQuery::Services | PartQuery::ServiceLog(_) => 40,
        _ => 20,
    })
}

async fn ask(hub: &Hub, query: &DeviceQuery) -> Result<PartData, ClientError> {
    let (client, id) = (&hub.client, query.asset_id.as_str());
    Ok(match &query.part {
        PartQuery::History(window) => {
            PartData::History(client.device_metrics(id, window.word()).await?)
        }
        PartQuery::Processes(sort) => {
            PartData::Processes(client.device_processes(id, sort.word()).await?)
        }
        PartQuery::Services => PartData::Services(client.device_services(id).await?),
        PartQuery::ServiceLog(service) => {
            PartData::ServiceLog(client.service_log(id, service).await?)
        }
        PartQuery::Updates | PartQuery::Installed => {
            let change = client.last_package_change(id).await?;
            // The package manager is busy, and its lists change while it works.
            let running = change.as_ref().is_some_and(|change| change.is_running());
            let list = match &query.part {
                _ if running => Default::default(),
                PartQuery::Updates => client.device_updates(id).await?,
                _ => client.device_packages(id).await?,
            };
            PartData::Packages(list, change)
        }
        PartQuery::Disks => PartData::Disks(client.device_disks(id).await?),
        PartQuery::Network => PartData::Network(client.device_network(id).await?),
        PartQuery::Cron => PartData::Cron(client.device_cron(id).await?),
    })
}
