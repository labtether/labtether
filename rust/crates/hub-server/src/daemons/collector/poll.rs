//! Connector poll execution and secret-safe error sanitization.

use std::fmt;
use std::time::{Duration, Instant};

use labtether_connector_docker::{DockerClient, PortainerClient};
use labtether_connector_integrations::{HomeAssistantClient, WebServiceProbe};
use labtether_connector_proxmox::ProxmoxClient;
use labtether_connector_storage::{PbsClient, TrueNasClient};
use labtether_hub_core::telemetry::MetricPoint;
use labtether_hub_db::{NEVER_SEEN, StoredAsset};

use crate::routes_connectors::docker_host_error;

use super::{ConnectorPollStatus, ConnectorTarget, MAX_ERROR_CHARS};

type PollOutput = (Vec<StoredAsset>, Vec<MetricPoint>, String);

pub(super) async fn poll_target_bounded(
    target: ConnectorTarget,
    timeout: Duration,
    now_unix: i64,
) -> (
    ConnectorPollStatus,
    Vec<StoredAsset>,
    Vec<MetricPoint>,
    String,
) {
    let (raw_id, raw_name, _, raw_kind) = target.meta();
    let id = raw_id.trim().to_owned();
    let name = raw_name.trim().to_owned();
    let kind = raw_kind.to_owned();
    let secrets: Vec<String> = target.secrets().into_iter().map(str::to_owned).collect();
    let started = Instant::now();
    let result = tokio::time::timeout(timeout, execute_poll(&target, timeout, now_unix)).await;
    let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    let (ok, assets, metrics, detail, last_error) = match result {
        Ok(Ok((assets, metrics, detail))) => (true, assets, metrics, detail, None),
        Ok(Err(err)) => {
            let message = sanitize_error(&err, &secret_refs);
            (
                false,
                Vec::new(),
                Vec::new(),
                message.clone(),
                Some(message),
            )
        }
        Err(_) => {
            let message = format!("No answer from {name}.");
            (
                false,
                Vec::new(),
                Vec::new(),
                message.clone(),
                Some(message),
            )
        }
    };
    let status = ConnectorPollStatus {
        id,
        name,
        kind,
        ok,
        discovered_assets: assets.len(),
        latency_ms,
        last_error,
        checked_unix: now_unix,
    };
    (status, assets, metrics, detail)
}

async fn execute_poll(
    target: &ConnectorTarget,
    timeout: Duration,
    now_unix: i64,
) -> Result<PollOutput, String> {
    let (id, name) = (target.id().trim(), target.name().trim());
    match target {
        ConnectorTarget::Proxmox { config, .. } => {
            let client = ProxmoxClient::new(config.clone()).map_err(err_string)?;
            let nodes = client.list_nodes().await.map_err(err_string)?;
            let mut assets = Vec::new();
            let mut metrics = Vec::new();
            for node in nodes.into_iter().filter(|n| !n.node.trim().is_empty()) {
                let node_name = node.node.trim();
                let asset_id = format!("proxmox:{id}:node:{node_name}");
                if let Some(cpu) = node.cpu.filter(|v| v.is_finite()) {
                    metrics.push(metric_point(&asset_id, "cpu.ratio", cpu, now_unix));
                }
                let status =
                    non_empty_or(&node.status, || "unknown".to_owned()).to_ascii_lowercase();
                assets.push(build_asset(
                    asset_id,
                    node_name,
                    &status,
                    "proxmox",
                    "hypervisor",
                    now_unix,
                ));
            }
            let detail = format!("{} nodes", assets.len());
            Ok((assets, metrics, detail))
        }
        ConnectorTarget::Docker {
            base_url,
            ca_pem,
            identity,
            strict_pq,
            ..
        } => {
            let ca_bytes = clean_pem(ca_pem).map(str::as_bytes);
            let client =
                DockerClient::with_identity(base_url, ca_bytes, identity.as_ref(), *strict_pq)
                    .map_err(err_string)?
                    .with_timeout(timeout);
            let containers = client.list_containers(true).await;
            let containers = containers.map_err(|err| docker_host_error(name, &err))?;
            let running = containers
                .iter()
                .filter(|item| item.state.eq_ignore_ascii_case("running"))
                .count();
            let asset_id = docker_asset_id(id);
            let metrics = vec![
                metric_point(
                    &asset_id,
                    "docker.containers.total",
                    containers.len() as f64,
                    now_unix,
                ),
                metric_point(
                    &asset_id,
                    "docker.containers.running",
                    running as f64,
                    now_unix,
                ),
            ];
            let assets = vec![build_asset(
                asset_id,
                name,
                "online",
                "docker",
                "containers",
                now_unix,
            )];
            Ok((
                assets,
                metrics,
                format!("{running}/{} running", containers.len()),
            ))
        }
        ConnectorTarget::Portainer {
            base_url,
            api_key,
            ca_pem,
            strict_pq,
            ..
        } => {
            let ca_bytes = clean_pem(ca_pem).map(str::as_bytes);
            let client =
                PortainerClient::with_tls(base_url, api_key.as_str(), ca_bytes, *strict_pq)
                    .map_err(err_string)?
                    .with_timeout(timeout);
            let assets: Vec<_> = client
                .list_endpoints()
                .await
                .map_err(err_string)?
                .into_iter()
                .map(|endpoint| {
                    let ep_name =
                        non_empty_or(&endpoint.name, || format!("{name}-{}", endpoint.id));
                    let status = match endpoint.status {
                        1 => "online",
                        2 => "offline",
                        _ => "unknown",
                    };
                    build_asset(
                        format!("portainer:{id}:endpoint:{}", endpoint.id),
                        &ep_name,
                        status,
                        "portainer",
                        "docker",
                        now_unix,
                    )
                })
                .collect();
            let detail = format!("{} endpoints", assets.len());
            Ok((assets, Vec::new(), detail))
        }
        ConnectorTarget::TrueNas {
            base_url,
            api_key,
            ca_pem,
            strict_pq,
            ..
        } => {
            let client =
                TrueNasClient::with_tls(base_url, api_key.as_str(), clean_pem(ca_pem), *strict_pq)
                    .map_err(err_string)?
                    .with_timeout(timeout);
            let info = client.system_info().await.map_err(err_string)?;
            let asset_id = format!("truenas:{id}");
            let metrics = info
                .uptime_seconds
                .filter(|v| v.is_finite())
                .map(|v| metric_point(&asset_id, "truenas.uptime_seconds", v, now_unix))
                .into_iter()
                .collect();
            let host = non_empty_or(&info.hostname, || name.to_owned());
            let detail = non_empty_or(&info.version, || "online".to_owned());
            let assets = vec![build_asset(
                asset_id, &host, "online", "truenas", "storage", now_unix,
            )];
            Ok((assets, metrics, detail))
        }
        ConnectorTarget::Pbs {
            base_url,
            token_id,
            token_secret,
            ca_pem,
            strict_pq,
            ..
        } => {
            let client = PbsClient::with_tls(
                base_url,
                token_id.as_str(),
                token_secret.as_str(),
                clean_pem(ca_pem),
                *strict_pq,
            )
            .map_err(err_string)?
            .with_timeout(timeout);
            let count = client.list_datastores().await.map_err(err_string)?.len();
            let asset_id = format!("pbs:{id}");
            let metrics = vec![metric_point(
                &asset_id,
                "pbs.datastores.total",
                count as f64,
                now_unix,
            )];
            let assets = vec![build_asset(
                asset_id, name, "online", "pbs", "backup", now_unix,
            )];
            Ok((assets, metrics, format!("{count} datastores")))
        }
        ConnectorTarget::HomeAssistant { config, .. } => {
            let mut cfg = config.clone();
            cfg.timeout = bounded_timeout(cfg.timeout, timeout);
            let status = HomeAssistantClient::new(cfg)
                .map_err(err_string)?
                .api_status()
                .await
                .map_err(err_string)?;
            let detail = non_empty_or(&status.message, || "online".to_owned());
            let assets = vec![build_asset(
                format!("homeassistant:{id}"),
                name,
                "online",
                "homeassistant",
                "automation",
                now_unix,
            )];
            Ok((assets, Vec::new(), detail))
        }
        ConnectorTarget::WebService { url, config, .. } => {
            let mut cfg = config.clone();
            cfg.timeout = bounded_timeout(cfg.timeout, timeout);
            let result = WebServiceProbe::new(cfg)
                .map_err(err_string)?
                .probe(url)
                .await
                .map_err(err_string)?;
            let detail = format!("HTTP {}", result.status_code);
            if !result.ok {
                return Err(detail);
            }
            Ok((Vec::new(), Vec::new(), detail))
        }
    }
}

pub(super) fn docker_asset_id(id: &str) -> String {
    format!("docker:{id}")
}

fn build_asset(
    asset_id: String,
    name: &str,
    status: &str,
    platform: &str,
    capability: &str,
    now_unix: i64,
) -> StoredAsset {
    // The connector answered, but that says nothing about a device it cannot reach.
    let last_seen_unix = if status == "online" {
        now_unix
    } else {
        NEVER_SEEN
    };
    StoredAsset {
        asset_id,
        name: name.to_owned(),
        status: status.to_owned(),
        platform: platform.to_owned(),
        capabilities: vec![platform.to_owned(), capability.to_owned()],
        last_seen_unix,
        device_type: device_type(platform).map(str::to_owned),
        source: Some(platform.to_owned()),
    }
}

/// The device type names that LabTether 2.x and its Home Assistant integration use.
fn device_type(platform: &str) -> Option<&'static str> {
    match platform {
        "proxmox" => Some("hypervisor-node"),
        "docker" | "portainer" => Some("container-host"),
        "truenas" => Some("nas"),
        "pbs" => Some("storage-controller"),
        "homeassistant" => Some("connector-cluster"),
        _ => None,
    }
}

pub(super) fn metric_point(
    asset_id: &str,
    metric: &str,
    value: f64,
    recorded_unix: i64,
) -> MetricPoint {
    MetricPoint {
        asset_id: asset_id.to_owned(),
        metric: metric.to_owned(),
        value,
        recorded_unix,
    }
}

fn bounded_timeout(configured: Duration, limit: Duration) -> Duration {
    if configured.is_zero() {
        limit
    } else {
        configured.min(limit)
    }
}

fn err_string(err: impl fmt::Display) -> String {
    err.to_string()
}

fn clean_pem(raw: &Option<String>) -> Option<&str> {
    raw.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn non_empty_or(value: &str, fallback: impl FnOnce() -> String) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback()
    } else {
        trimmed.to_owned()
    }
}

pub(super) fn sanitize_error(text: &str, secrets: &[&str]) -> String {
    let mut cleaned = text.replace('\0', " ");
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        cleaned = cleaned.replace(secret, "[REDACTED]");
    }
    let mut chars = cleaned.trim().chars();
    let head: String = chars.by_ref().take(MAX_ERROR_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}
