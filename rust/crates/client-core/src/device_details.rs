//! What one device says about itself: measurements over time, processes, services, packages,
//! disks, network interfaces and cron jobs, and the changes a person makes to them.

use std::collections::BTreeMap;

use http::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::form_urlencoded::byte_serialize;

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

/// Measurements of one device over time. A part without a measurement has no point.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MetricHistoryRecord {
    /// `1h`, `6h` or `24h`.
    pub window: String,
    pub from_unix: i64,
    pub to_unix: i64,
    /// Each point is the average of this many seconds.
    pub step_secs: i64,
    /// Time and value by name, such as `cpu_percent`, oldest first.
    #[serde(default)]
    pub series: BTreeMap<String, Vec<(i64, f64)>>,
}

/// A running process. A share is `None` where the system does not say it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ProcessRecord {
    pub pid: i64,
    pub name: String,
    pub user: String,
    pub cpu_pct: Option<f64>,
    pub mem_pct: Option<f64>,
    /// Memory in KiB.
    pub mem_rss: i64,
    pub command: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ServiceRecord {
    pub name: String,
    pub description: String,
    /// `active`, `inactive`, `failed`, `activating` or `deactivating`.
    pub active_state: String,
    pub sub_state: String,
    /// Whether it starts with the device, such as `enabled`.
    pub enabled: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct LogLineRecord {
    /// RFC 3339.
    pub timestamp: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PackageRecord {
    pub name: String,
    pub version: String,
    /// Empty when there is no update.
    pub available_version: String,
}

/// The latest installation or update of packages since the Hub started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageChangeRecord {
    /// `install` or `update`.
    pub action: String,
    /// Empty for all packages.
    pub packages: Vec<String>,
    /// `running`, `succeeded` or `failed`.
    pub state: String,
    /// Why it failed, a sentence for a person.
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub reboot_required: bool,
    pub started_unix: i64,
    #[serde(default)]
    pub finished_unix: Option<i64>,
}

impl PackageChangeRecord {
    pub fn is_running(&self) -> bool {
        self.state == "running"
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct MountRecord {
    pub device: String,
    pub mount_point: String,
    pub fs_type: String,
    pub total: u64,
    pub used: u64,
    pub available: u64,
    pub use_pct: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct InterfaceRecord {
    pub name: String,
    pub state: String,
    pub mac: String,
    pub ips: Vec<String>,
    /// Since the interface came up.
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct CronRecord {
    /// `systemd-timer` or `crontab`.
    pub source: String,
    pub schedule: String,
    pub command: String,
    pub user: String,
    /// RFC 3339, or empty when the device does not know.
    pub next_run: String,
    pub last_run: String,
}

/// A list from a device, and how many rows it has when it did not send them all.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceList<T> {
    pub rows: Vec<T>,
    pub total: Option<usize>,
}

/// How a change on a device ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceAnswer {
    /// The device did it.
    Done,
    /// The device still works on it.
    Running,
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}

#[derive(Deserialize)]
struct Listed<T> {
    #[serde(
        alias = "processes",
        alias = "services",
        alias = "packages",
        alias = "mounts",
        alias = "interfaces",
        alias = "entries"
    )]
    rows: Option<Vec<T>>,
    #[serde(default)]
    total: Option<usize>,
}

#[derive(Deserialize)]
struct Changed {
    #[serde(default)]
    status: String,
}

/// `part` of a device's address, such as `processes`.
fn address(asset_id: &str, part: &str) -> Result<String, ClientError> {
    let id = validate_path_segment(asset_id, "device id")?;
    Ok(format!("api/v2/assets/{id}/{part}"))
}

/// A systemd name can hold `\` and `:`, which mean something else in an address.
fn service_address(asset_id: &str, service: &str, part: &str) -> Result<String, ClientError> {
    let plain = |c: char| !c.is_whitespace() && !c.is_control() && c != '/';
    if service.is_empty() || matches!(service, "." | "..") || !service.chars().all(plain) {
        return Err(ClientError::InvalidUrl("invalid service name".to_owned()));
    }
    let service: String = byte_serialize(service.as_bytes()).collect();
    address(asset_id, &format!("services/{service}/{part}"))
}

impl HubClient {
    /// Removes a device that is gone, with its access and everything that is only about it.
    pub async fn remove_device(&self, asset_id: &str) -> Result<(), ClientError> {
        self.remove("assets", asset_id).await
    }

    /// `window` is `1h`, `6h` or `24h`.
    pub async fn device_metrics(
        &self,
        asset_id: &str,
        window: &str,
    ) -> Result<MetricHistoryRecord, ClientError> {
        let window = validate_path_segment(window, "window")?;
        self.device_part(&address(asset_id, &format!("metrics?window={window}"))?)
            .await
    }

    /// The processes that use most, by `cpu` or `memory`.
    pub async fn device_processes(
        &self,
        asset_id: &str,
        sort: &str,
    ) -> Result<DeviceList<ProcessRecord>, ClientError> {
        let sort = validate_path_segment(sort, "sort")?;
        self.device_list(&address(asset_id, &format!("processes?sort={sort}"))?)
            .await
    }

    /// Stops process `pid` when it still has `name`.
    pub async fn stop_process(
        &self,
        asset_id: &str,
        pid: i64,
        name: &str,
        force: bool,
    ) -> Result<DeviceAnswer, ClientError> {
        let signal = if force { "kill" } else { "term" };
        let body = json!({ "pid": pid, "name": name, "signal": signal });
        self.change_device(&address(asset_id, "processes/kill")?, Some(&body))
            .await
    }

    pub async fn device_services(
        &self,
        asset_id: &str,
    ) -> Result<DeviceList<ServiceRecord>, ClientError> {
        self.device_list(&address(asset_id, "services")?).await
    }

    /// `action` is `start`, `stop` or `restart`.
    pub async fn change_service(
        &self,
        asset_id: &str,
        service: &str,
        action: &str,
    ) -> Result<DeviceAnswer, ClientError> {
        let action = validate_path_segment(action, "action")?;
        self.change_device(&service_address(asset_id, service, action)?, None)
            .await
    }

    /// The latest lines a service wrote, as the device orders them.
    pub async fn service_log(
        &self,
        asset_id: &str,
        service: &str,
    ) -> Result<DeviceList<LogLineRecord>, ClientError> {
        self.device_list(&service_address(asset_id, service, "logs")?)
            .await
    }

    pub async fn device_packages(
        &self,
        asset_id: &str,
    ) -> Result<DeviceList<PackageRecord>, ClientError> {
        self.device_list(&address(asset_id, "packages")?).await
    }

    pub async fn device_updates(
        &self,
        asset_id: &str,
    ) -> Result<DeviceList<PackageRecord>, ClientError> {
        self.device_list(&address(asset_id, "packages/upgradable")?)
            .await
    }

    /// Updates `packages`, or all packages when there are none.
    pub async fn update_packages(
        &self,
        asset_id: &str,
        packages: &[String],
    ) -> Result<DeviceAnswer, ClientError> {
        let body = json!({ "packages": packages, "all": packages.is_empty() });
        self.change_device(&address(asset_id, "packages/update")?, Some(&body))
            .await
    }

    /// `None` when nobody changed packages since the Hub started.
    pub async fn last_package_change(
        &self,
        asset_id: &str,
    ) -> Result<Option<PackageChangeRecord>, ClientError> {
        self.device_part(&address(asset_id, "packages/last-change")?)
            .await
    }

    pub async fn device_disks(
        &self,
        asset_id: &str,
    ) -> Result<DeviceList<MountRecord>, ClientError> {
        self.device_list(&address(asset_id, "disks")?).await
    }

    pub async fn device_network(
        &self,
        asset_id: &str,
    ) -> Result<DeviceList<InterfaceRecord>, ClientError> {
        self.device_list(&address(asset_id, "network")?).await
    }

    pub async fn device_cron(&self, asset_id: &str) -> Result<DeviceList<CronRecord>, ClientError> {
        self.device_list(&address(asset_id, "cron")?).await
    }

    async fn device_part<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
    ) -> Result<T, ClientError> {
        let answer: Envelope<T> = self.send_json(Method::GET, path, None::<&()>).await?;
        Ok(answer.data)
    }

    async fn device_list<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
    ) -> Result<DeviceList<T>, ClientError> {
        let list: Listed<T> = self.device_part(path).await?;
        let rows = list.rows.unwrap_or_default();
        let total = list.total.filter(|total| *total > rows.len());
        Ok(DeviceList { rows, total })
    }

    async fn change_device(
        &self,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<DeviceAnswer, ClientError> {
        let answer: Envelope<Changed> = self.send_json(Method::POST, path, body).await?;
        Ok(match answer.data.status.as_str() {
            "running" => DeviceAnswer::Running,
            _ => DeviceAnswer::Done,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a service such as `dev-disk\x2dlabel.mount` or `../users` reaches another
    /// address of the Hub.
    #[test]
    fn a_service_name_stays_one_part_of_the_address() {
        let address = |name| service_address("nas01", name, "stop").ok();
        assert_eq!(
            address("dev-disk\\x2dlabel.mount").unwrap(),
            "api/v2/assets/nas01/services/dev-disk%5Cx2dlabel.mount/stop"
        );
        for bad in ["", "..", "a/b", "a b"] {
            assert_eq!(address(bad), None, "{bad:?}");
        }
    }

    /// Risk: a share the device did not measure is shown as 0%.
    #[test]
    fn a_missing_share_stays_missing() {
        let text = r#"{"processes":[{"pid":7,"name":"nginx","mem_rss":2048}],"total":1}"#;
        let list: Listed<ProcessRecord> = serde_json::from_str(text).unwrap();
        assert_eq!(list.rows.unwrap()[0].cpu_pct, None);
    }
}
