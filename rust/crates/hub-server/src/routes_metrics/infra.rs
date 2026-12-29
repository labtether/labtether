//! Connector, Docker host, storage/PBS metrics and zero-dependency Prometheus 0.0.4 encoder.

use std::fmt::Write as _;
use std::sync::PoisonError;

use labtether_hub_core::telemetry::TelemetryWindow;

use crate::AppState;

pub(super) fn write_connector_metrics(out: &mut PrometheusWriter, state: &AppState, now: i64) {
    let mut statuses = state.collector().list_statuses();
    if statuses.is_empty() {
        return;
    }
    statuses.sort_by(|a, b| a.id.cmp(&b.id));

    out.header(
        "labtether_connector_up",
        "gauge",
        "Whether the latest poll for each connector succeeded (1) or failed (0).",
    );
    for status in &statuses {
        out.sample(
            "labtether_connector_up",
            &[
                ("connector_id", &status.id),
                ("connector_name", &status.name),
                ("kind", &status.kind),
            ],
            if status.ok { 1.0 } else { 0.0 },
        );
    }

    out.header(
        "labtether_connector_poll_latency_milliseconds",
        "gauge",
        "Latency of the latest connector poll in milliseconds.",
    );
    for status in &statuses {
        out.sample(
            "labtether_connector_poll_latency_milliseconds",
            &[
                ("connector_id", &status.id),
                ("connector_name", &status.name),
                ("kind", &status.kind),
            ],
            status.latency_ms as f64,
        );
    }

    out.header(
        "labtether_connector_discovered_assets",
        "gauge",
        "Number of assets discovered during the latest connector poll.",
    );
    for status in &statuses {
        out.sample(
            "labtether_connector_discovered_assets",
            &[
                ("connector_id", &status.id),
                ("connector_name", &status.name),
                ("kind", &status.kind),
            ],
            status.discovered_assets as f64,
        );
    }

    let docker_hosts: Vec<_> = statuses.iter().filter(|s| s.kind == "docker").collect();
    if docker_hosts.is_empty() {
        return;
    }
    let telemetry = state
        .telemetry()
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    let mut total_rows = Vec::new();
    let mut running_rows = Vec::new();
    for host in docker_hosts {
        let asset_id = format!("docker:{}", host.id);
        if let Some(r) = telemetry.query_rollup(
            &asset_id,
            "docker.containers.total",
            TelemetryWindow::OneHour,
            now,
        ) {
            total_rows.push((host.name.as_str(), r.latest));
        }
        if let Some(r) = telemetry.query_rollup(
            &asset_id,
            "docker.containers.running",
            TelemetryWindow::OneHour,
            now,
        ) {
            running_rows.push((host.name.as_str(), r.latest));
        }
    }
    if !total_rows.is_empty() {
        out.header(
            "labtether_docker_containers_total",
            "gauge",
            "Total containers observed on each Docker host.",
        );
        for (host, val) in total_rows {
            out.sample(
                "labtether_docker_containers_total",
                &[("docker_host", host)],
                val,
            );
        }
    }
    if !running_rows.is_empty() {
        out.header(
            "labtether_docker_containers_running",
            "gauge",
            "Running containers observed on each Docker host.",
        );
        for (host, val) in running_rows {
            out.sample(
                "labtether_docker_containers_running",
                &[("docker_host", host)],
                val,
            );
        }
    }
}

pub(super) fn write_storage_metrics(out: &mut PrometheusWriter, state: &AppState) {
    let mut volumes = state.collector().inventory().volumes();
    if volumes.is_empty() {
        return;
    }
    volumes.sort_by(|a, b| (&a.asset_id, &a.name).cmp(&(&b.asset_id, &b.name)));

    out.header(
        "labtether_storage_healthy",
        "gauge",
        "Whether a storage pool or datastore has no reported problem (1) or has a problem (0).",
    );
    for vol in &volumes {
        out.sample(
            "labtether_storage_healthy",
            &[
                ("asset_id", &vol.asset_id),
                ("volume", &vol.name),
                ("kind", &vol.kind),
            ],
            if vol.problem.is_none() { 1.0 } else { 0.0 },
        );
    }

    let sized: Vec<_> = volumes
        .iter()
        .filter_map(|v| {
            let used = v.used_bytes?;
            let total = v.total_bytes.filter(|t| *t > 0)?;
            Some((v, used, total, (used as f64 / total as f64) * 100.0))
        })
        .collect();
    if sized.is_empty() {
        return;
    }

    out.header(
        "labtether_storage_usage_percent",
        "gauge",
        "Storage pool or datastore utilization percentage (0-100).",
    );
    for &(vol, _, _, pct) in &sized {
        out.sample(
            "labtether_storage_usage_percent",
            &[
                ("asset_id", &vol.asset_id),
                ("volume", &vol.name),
                ("kind", &vol.kind),
            ],
            pct,
        );
    }

    out.header(
        "labtether_storage_used_bytes",
        "gauge",
        "Used capacity in bytes for each storage pool or datastore.",
    );
    for &(vol, used, _, _) in &sized {
        out.sample(
            "labtether_storage_used_bytes",
            &[
                ("asset_id", &vol.asset_id),
                ("volume", &vol.name),
                ("kind", &vol.kind),
            ],
            used as f64,
        );
    }

    out.header(
        "labtether_storage_total_bytes",
        "gauge",
        "Total capacity in bytes for each storage pool or datastore.",
    );
    for &(vol, _, total, _) in &sized {
        out.sample(
            "labtether_storage_total_bytes",
            &[
                ("asset_id", &vol.asset_id),
                ("volume", &vol.name),
                ("kind", &vol.kind),
            ],
            total as f64,
        );
    }

    let pbs: Vec<_> = sized
        .iter()
        .filter(|(vol, ..)| vol.asset_id.starts_with("pbs:"))
        .collect();
    if !pbs.is_empty() {
        out.header(
            "labtether_pbs_datastore_usage_percent",
            "gauge",
            "Proxmox Backup Server datastore utilization percentage (0-100).",
        );
        for &&(vol, _, _, pct) in &pbs {
            out.sample(
                "labtether_pbs_datastore_usage_percent",
                &[("asset_id", &vol.asset_id), ("datastore", &vol.name)],
                pct,
            );
        }
    }
}

/// Minimal zero-dependency Prometheus text exposition (0.0.4) encoder.
pub(super) struct PrometheusWriter {
    buf: String,
}

impl PrometheusWriter {
    pub(super) fn with_capacity(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
        }
    }

    pub(super) fn header(&mut self, name: &str, kind: &str, help: &str) {
        let _ = writeln!(self.buf, "# HELP {name} {help}");
        let _ = writeln!(self.buf, "# TYPE {name} {kind}");
    }

    pub(super) fn sample(&mut self, name: &str, labels: &[(&str, &str)], value: f64) {
        if !value.is_finite() {
            return;
        }
        self.buf.push_str(name);
        if !labels.is_empty() {
            self.buf.push('{');
            for (idx, (k, v)) in labels.iter().enumerate() {
                if idx > 0 {
                    self.buf.push(',');
                }
                self.buf.push_str(k);
                self.buf.push_str("=\"");
                escape_label_value(&mut self.buf, v);
                self.buf.push('"');
            }
            self.buf.push('}');
        }
        let _ = writeln!(self.buf, " {value}");
    }

    pub(super) fn into_string(self) -> String {
        self.buf
    }
}

fn escape_label_value(out: &mut String, raw: &str) {
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            other => out.push(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use labtether_client_core::connections::StorageVolume;

    use super::{PrometheusWriter, write_storage_metrics};
    use crate::AppState;
    use crate::connections::inventory::Found;

    /// Risk: non-finite values or unescaped label characters corrupt Prometheus scrapes, or PBS
    /// datastore usage is missing for Grafana backup dashboards.
    #[test]
    fn encoder_escapes_labels_skips_non_finite_and_emits_pbs_storage() {
        let state = AppState::with_tokens("api", "agent");
        state.collector().inventory().put(
            "pbs-main",
            Found {
                words: "PBS".to_owned(),
                volumes: vec![StorageVolume {
                    asset_id: "pbs:pbs-main".to_owned(),
                    name: "backups".to_owned(),
                    kind: "Datastore".to_owned(),
                    problem: None,
                    used_bytes: Some(250),
                    total_bytes: Some(1000),
                    checked_unix: 100,
                }],
                ..Found::default()
            },
        );
        let mut out = PrometheusWriter::with_capacity(512);
        out.sample("bad_nan", &[], f64::NAN);
        out.sample("bad_inf", &[], f64::INFINITY);
        write_storage_metrics(&mut out, &state);
        let text = out.into_string();
        assert!(!text.contains("bad_nan") && !text.contains("bad_inf"));
        assert!(text.contains(
            "labtether_storage_healthy{asset_id=\"pbs:pbs-main\",volume=\"backups\",kind=\"Datastore\"} 1"
        ));
        assert!(text.contains(
            "labtether_pbs_datastore_usage_percent{asset_id=\"pbs:pbs-main\",datastore=\"backups\"} 25"
        ));
    }
}
