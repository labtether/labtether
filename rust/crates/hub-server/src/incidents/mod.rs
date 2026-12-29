//! Incidents of devices: what the Hub and people do with them, and the news about it.
//!
//! [`Incidents::subscribe`] is the one place to learn that something happened, for whatever
//! wants to tell somebody. Nothing here sends a message.

mod changes;
mod keeper;
mod routes;
mod timeline;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use labtether_hub_core::TokenRegistry;
use labtether_hub_core::device_alerts::AlertSuppression;
use labtether_hub_core::groups::GroupManager;
use labtether_hub_core::incidents::Incident;
use labtether_hub_db::HubStore;
use labtether_hub_db::pg_incidents::{PgDeviceIncidents, PgIncidentDocument};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard, broadcast};

use crate::audit_log::AuditLog;
use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;
use crate::topology_edges::TopologyEdges;

pub(crate) use routes::router;

/// More are not kept. The oldest resolved ones make room.
const MAX_INCIDENTS: usize = 1_000;
const NEWS_WAITING: usize = 256;

/// What happened to an incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncidentChange {
    /// The Hub or a person opened it.
    Opened,
    /// More devices failed, too.
    Grew,
    /// An alert of its devices opened or ended.
    Alerts,
    Taken,
    Released,
    Resolved,
    /// The Hub does this when the same devices fail again.
    Reopened,
    /// Title, description, severity, devices, a note or the review.
    Edited,
}

/// One piece of news, sent after it is saved.
#[derive(Debug, Clone)]
pub struct IncidentNews {
    pub change: IncidentChange,
    /// Who did it. Empty for the Hub itself.
    pub actor: String,
    /// The incident after the change.
    pub incident: Arc<Incident>,
}

/// What the rules read about devices.
pub(crate) struct FleetView {
    pub store: Arc<dyn HubStore>,
    pub groups: Arc<RwLock<GroupManager>>,
    pub edges: TopologyEdges,
    pub suppression: AlertSuppression,
}

/// Shared handle on every incident.
#[derive(Clone)]
pub struct Incidents {
    inner: Arc<Inner>,
}

type Items = BTreeMap<String, Arc<Incident>>;

struct Inner {
    items: RwLock<Items>,
    /// Changes run one at a time, so that nobody overwrites what somebody else saved.
    changing: AsyncMutex<()>,
    pg: Option<PgDeviceIncidents>,
    fleet: FleetView,
    audit: AuditLog,
    tokens: Arc<TokenRegistry>,
    news: broadcast::Sender<IncidentNews>,
}

impl fmt::Debug for Incidents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Incidents")
    }
}

impl Incidents {
    pub(crate) fn new(
        pg: Option<&Arc<PgHubRepos>>,
        fleet: FleetView,
        audit: AuditLog,
        tokens: Arc<TokenRegistry>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                items: RwLock::default(),
                changing: AsyncMutex::default(),
                pg: pg.map(|pg| PgDeviceIncidents::new(pg.pool().clone())),
                fleet,
                audit,
                tokens,
                news: broadcast::channel(NEWS_WAITING).0,
            }),
        }
    }

    /// Hears about every change from now on. A receiver that is too slow misses the oldest
    /// news and is told how many.
    pub fn subscribe(&self) -> broadcast::Receiver<IncidentNews> {
        self.inner.news.subscribe()
    }

    /// The newest first.
    pub fn list(&self) -> Vec<Arc<Incident>> {
        let items = self.items();
        let mut all: Vec<Arc<Incident>> = items.values().cloned().collect();
        all.sort_by(|a, b| (b.opened_unix, &b.id).cmp(&(a.opened_unix, &a.id)));
        all
    }

    pub fn get(&self, id: &str) -> Option<Arc<Incident>> {
        self.items().get(id).cloned()
    }

    pub(crate) fn seed_demo_incidents(&self, incidents: Vec<Incident>) {
        let mut items = self.items_mut();
        for incident in incidents {
            items.insert(incident.id.clone(), Arc::new(incident));
        }
    }

    pub(crate) async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.inner.pg else {
            return Ok(());
        };
        let saved = pg.list().await;
        let saved = saved.map_err(|err| format!("hydrate incidents: {err}"))?;
        let mut items = BTreeMap::new();
        for data in saved {
            let incident: Incident =
                serde_json::from_value(data).map_err(|err| format!("hydrate incidents: {err}"))?;
            items.insert(incident.id.clone(), Arc::new(incident));
        }
        *self.items_mut() = items;
        Ok(())
    }

    fn items(&self) -> RwLockReadGuard<'_, Items> {
        let items = self.inner.items.read();
        items.unwrap_or_else(PoisonError::into_inner)
    }

    fn items_mut(&self) -> RwLockWriteGuard<'_, Items> {
        let items = self.inner.items.write();
        items.unwrap_or_else(PoisonError::into_inner)
    }

    async fn change(&self) -> MutexGuard<'_, ()> {
        self.inner.changing.lock().await
    }

    /// Saves `incident` and tells everybody. The caller holds [`Self::change`].
    async fn save(
        &self,
        _changing: &MutexGuard<'_, ()>,
        incident: Incident,
        change: IncidentChange,
        actor: &str,
    ) -> Result<Arc<Incident>, ApiError> {
        if let Some(pg) = &self.inner.pg {
            let data =
                serde_json::to_value(&incident).map_err(|err| not_saved(&err.to_string()))?;
            let document = PgIncidentDocument {
                id: incident.id.clone(),
                status: incident.status.as_str().to_owned(),
                opened_unix: incident.opened_unix,
                updated_unix: incident.updated_unix,
                data,
            };
            let saved = pg.save(document).await;
            saved.map_err(|err| not_saved(&err.to_string()))?;
        }
        let incident = Arc::new(incident);
        self.items_mut()
            .insert(incident.id.clone(), Arc::clone(&incident));
        let news = IncidentNews {
            change,
            actor: actor.to_owned(),
            incident: Arc::clone(&incident),
        };
        // Nobody listens in a Hub without notifications.
        let _ = self.inner.news.send(news);
        Ok(incident)
    }

    /// Forgets the oldest resolved incident when there is no room for one more.
    async fn make_room(&self, _changing: &MutexGuard<'_, ()>) -> Result<(), ApiError> {
        let oldest = {
            let items = self.items();
            if items.len() < MAX_INCIDENTS {
                return Ok(());
            }
            let resolved = items.values().filter(|incident| incident.is_resolved());
            resolved
                .min_by_key(|incident| incident.resolved_unix)
                .map(|incident| incident.id.clone())
        };
        let Some(id) = oldest else {
            return Err(ApiError::conflict(
                "There are 1000 open incidents. Resolve some first.",
            ));
        };
        if let Some(pg) = &self.inner.pg {
            let deleted = pg.delete(&id).await;
            deleted.map_err(|err| not_saved(&err.to_string()))?;
        }
        self.items_mut().remove(&id);
        Ok(())
    }
}

fn not_saved(reason: &str) -> ApiError {
    eprintln!("labtether-hub: incident not saved: {reason}");
    ApiError::internal("The Hub could not save this. Try again.")
}
