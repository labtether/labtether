//! Service catalog CRUD, health tracking, filtering, and status summaries.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{OperationsError, normalize_asset_id, normalize_non_empty};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceHealth {
    Healthy,
    Degraded,
    Down,
    Unknown,
}

impl ServiceHealth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Down => "down",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceEntry {
    pub service_id: String,
    pub name: String,
    pub category: String,
    pub asset_id: Option<String>,
    pub group_name: String,
    pub endpoint_url: String,
    pub port: Option<u16>,
    pub health_path: String,
    pub health_status: ServiceHealth,
    pub last_checked_unix: Option<i64>,
    pub tags: Vec<String>,
    pub created_unix: i64,
    pub updated_unix: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceFilter {
    pub group_name: Option<String>,
    pub asset_id: Option<String>,
    pub health_status: Option<ServiceHealth>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceHealthSummary {
    pub total: usize,
    pub healthy: usize,
    pub degraded: usize,
    pub down: usize,
    pub unknown: usize,
}

/// In-memory service catalog supporting CRUD, filtering, and health summaries.
#[derive(Debug, Default)]
pub struct ServiceCatalog {
    entries: BTreeMap<String, ServiceEntry>,
}

impl ServiceCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(
        &mut self,
        entry: ServiceEntry,
        now_unix: i64,
    ) -> Result<&ServiceEntry, OperationsError> {
        let mut normalized = validate_entry(entry)?;
        if self.entries.contains_key(&normalized.service_id) {
            return Err(OperationsError::Conflict(normalized.service_id));
        }
        normalized.created_unix = now_unix;
        normalized.updated_unix = now_unix;
        let id = normalized.service_id.clone();
        self.entries.insert(id.clone(), normalized);
        Ok(&self.entries[&id])
    }

    pub fn get(&self, service_id: &str) -> Option<&ServiceEntry> {
        self.entries.get(&normalize_service_key(service_id))
    }

    pub fn update(
        &mut self,
        entry: ServiceEntry,
        now_unix: i64,
    ) -> Result<&ServiceEntry, OperationsError> {
        let mut normalized = validate_entry(entry)?;
        let Some(existing) = self.entries.get(&normalized.service_id) else {
            return Err(OperationsError::NotFound(normalized.service_id));
        };
        normalized.created_unix = existing.created_unix;
        normalized.updated_unix = now_unix;
        let id = normalized.service_id.clone();
        self.entries.insert(id.clone(), normalized);
        Ok(&self.entries[&id])
    }

    pub fn delete(&mut self, service_id: &str) -> Result<ServiceEntry, OperationsError> {
        let key = normalize_service_key(service_id);
        self.entries
            .remove(&key)
            .ok_or(OperationsError::NotFound(key))
    }

    pub fn set_health(
        &mut self,
        service_id: &str,
        health: ServiceHealth,
        checked_unix: i64,
    ) -> Result<&ServiceEntry, OperationsError> {
        let key = normalize_service_key(service_id);
        let Some(entry) = self.entries.get_mut(&key) else {
            return Err(OperationsError::NotFound(key));
        };
        entry.health_status = health;
        entry.last_checked_unix = Some(checked_unix);
        entry.updated_unix = checked_unix;
        Ok(entry)
    }

    pub fn list(&self, filter: &ServiceFilter) -> Vec<&ServiceEntry> {
        let group_filter = filter.group_name.as_deref().map(str::trim);
        let asset_filter = filter
            .asset_id
            .as_deref()
            .map(labtether_protocol::canonical_enrollment_asset_id);

        self.entries
            .values()
            .filter(|entry| {
                if let Some(group) = group_filter
                    && !group.is_empty()
                    && !entry.group_name.eq_ignore_ascii_case(group)
                {
                    return false;
                }
                if let Some(asset_id) = asset_filter.as_deref()
                    && !asset_id.is_empty()
                    && entry.asset_id.as_deref() != Some(asset_id)
                {
                    return false;
                }
                if let Some(health) = filter.health_status
                    && entry.health_status != health
                {
                    return false;
                }
                true
            })
            .collect()
    }

    pub fn health_summary(&self, filter: &ServiceFilter) -> ServiceHealthSummary {
        let mut summary = ServiceHealthSummary::default();
        for entry in self.list(filter) {
            summary.total += 1;
            match entry.health_status {
                ServiceHealth::Healthy => summary.healthy += 1,
                ServiceHealth::Degraded => summary.degraded += 1,
                ServiceHealth::Down => summary.down += 1,
                ServiceHealth::Unknown => summary.unknown += 1,
            }
        }
        summary
    }
}

fn normalize_service_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn validate_entry(mut entry: ServiceEntry) -> Result<ServiceEntry, OperationsError> {
    let service_id = normalize_service_key(&normalize_non_empty("service_id", &entry.service_id)?);
    let name = normalize_non_empty("name", &entry.name)?;
    if entry.port == Some(0) {
        return Err(OperationsError::InvalidInput(
            "port must be between 1 and 65535".to_owned(),
        ));
    }
    let asset_id = match entry.asset_id {
        Some(raw) => Some(normalize_asset_id(&raw)?),
        None => None,
    };
    let category = if entry.category.trim().is_empty() {
        "other".to_owned()
    } else {
        entry.category.trim().to_ascii_lowercase()
    };

    entry.service_id = service_id;
    entry.name = name;
    entry.category = category;
    entry.asset_id = asset_id;
    entry.group_name = entry.group_name.trim().to_owned();
    entry.endpoint_url = entry.endpoint_url.trim().to_owned();
    entry.health_path = entry.health_path.trim().to_owned();
    entry.tags = entry
        .tags
        .into_iter()
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty())
        .collect();
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::{OperationsError, ServiceCatalog, ServiceEntry, ServiceFilter, ServiceHealth};

    fn sample_service(
        id: &str,
        asset_id: Option<&str>,
        group: &str,
        health: ServiceHealth,
    ) -> ServiceEntry {
        ServiceEntry {
            service_id: id.to_owned(),
            name: id.to_owned(),
            category: "monitoring".to_owned(),
            asset_id: asset_id.map(str::to_owned),
            group_name: group.to_owned(),
            endpoint_url: "https://metrics.example.com".to_owned(),
            port: Some(443),
            health_path: "/health".to_owned(),
            health_status: health,
            last_checked_unix: None,
            tags: vec!["core".to_owned()],
            created_unix: 0,
            updated_unix: 0,
        }
    }

    /// Risk: inaccurate group/asset filtering or wrong health counts hide down services
    /// from the Services page and health summaries.
    #[test]
    fn service_catalog_crud_filtering_and_health_summary() {
        let mut catalog = ServiceCatalog::new();
        catalog
            .create(
                sample_service("grafana", Some("Node-01"), "Core", ServiceHealth::Healthy),
                10,
            )
            .expect("create grafana");
        catalog
            .create(
                sample_service("loki", Some("node-01"), "core", ServiceHealth::Degraded),
                11,
            )
            .expect("create loki");
        catalog
            .create(
                sample_service("backup", Some("node-02"), "Storage", ServiceHealth::Down),
                12,
            )
            .expect("create backup");
        catalog
            .create(
                sample_service("dns", None, "Core", ServiceHealth::Unknown),
                13,
            )
            .expect("create dns");

        assert!(matches!(
            catalog.create(
                sample_service("GRAFANA", Some("node-01"), "Core", ServiceHealth::Healthy),
                14
            ),
            Err(OperationsError::Conflict(_))
        ));

        let mut bad_port = sample_service("bad", None, "Core", ServiceHealth::Unknown);
        bad_port.port = Some(0);
        assert!(matches!(
            catalog.create(bad_port, 15),
            Err(OperationsError::InvalidInput(_))
        ));

        let all = catalog.health_summary(&ServiceFilter::default());
        assert_eq!(all.total, 4);
        assert_eq!(all.healthy, 1);
        assert_eq!(all.degraded, 1);
        assert_eq!(all.down, 1);
        assert_eq!(all.unknown, 1);

        let core_filter = ServiceFilter {
            group_name: Some("CORE".to_owned()),
            ..ServiceFilter::default()
        };
        assert_eq!(catalog.list(&core_filter).len(), 3);

        let node_filter = ServiceFilter {
            asset_id: Some("NODE-01".to_owned()),
            ..ServiceFilter::default()
        };
        assert_eq!(catalog.list(&node_filter).len(), 2);

        let updated = catalog
            .set_health("loki", ServiceHealth::Healthy, 20)
            .expect("update loki health");
        assert_eq!(updated.health_status, ServiceHealth::Healthy);
        assert_eq!(updated.last_checked_unix, Some(20));

        let mut edited = catalog.get("backup").unwrap().clone();
        edited.name = "Backup Server".to_owned();
        let saved = catalog.update(edited, 25).expect("update backup");
        assert_eq!(saved.created_unix, 12);
        assert_eq!(saved.updated_unix, 25);

        let core_after = catalog.health_summary(&core_filter);
        assert_eq!(core_after.healthy, 2);
        assert_eq!(core_after.degraded, 0);
        assert_eq!(core_after.unknown, 1);

        let removed = catalog.delete("dns").expect("delete dns");
        assert_eq!(removed.service_id, "dns");
        assert!(catalog.get("dns").is_none());
        assert!(matches!(
            catalog.delete("dns"),
            Err(OperationsError::NotFound(_))
        ));
    }
}
