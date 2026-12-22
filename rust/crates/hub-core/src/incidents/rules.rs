//! When the Hub opens, extends and closes an incident by itself.
//!
//! - Alerts of related devices that start close together open one incident after a minute.
//! - A device that is offline opens one alone after five minutes. Other alerts never do alone.
//! - While an incident is open, every new alert of its devices joins it, and an alert of a
//!   related device that starts close to the others joins it, too.
//! - The Hub closes what it opened once all alerts are over for ten minutes, unless somebody
//!   has taken it. If the same devices fail again within a day, it opens the same one again.
//! - Alerts that are silenced, in maintenance or acknowledged open nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::{Incident, IncidentStatus, LinkedAlert, LogKind, MAX_ALERTS, Relations, Review};
use super::{Severity, Source};
use crate::device_alerts::AlertKind;

/// Alerts that start within this time of each other belong together.
const CLOSE_TOGETHER: i64 = 10 * 60;
/// Shorter alerts open nothing and join only the incident of their own device.
const SETTLED: i64 = 60;
/// How long one device is offline before it is an incident of its own.
const ALONE: i64 = 5 * 60;
/// So many devices that go offline within [`SAME_MOMENT`] have one cause, such as a power cut,
/// also when nobody has put them into a group.
const MANY: usize = 3;
const SAME_MOMENT: i64 = 2 * 60;
const ALL_CLEAR: i64 = 10 * 60;
const SAME_AGAIN: i64 = 24 * 60 * 60;

/// The alert of a device as it is now. A device has one at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentAlert {
    pub asset_id: String,
    pub asset_name: String,
    pub summary: String,
    pub severity: Severity,
    pub active: bool,
    pub acknowledged: bool,
    /// Whether a silence or maintenance covers the device.
    pub suppressed: bool,
    pub started_unix: i64,
    pub resolved_unix: Option<i64>,
}

impl CurrentAlert {
    fn is_offline(&self) -> bool {
        AlertKind::of_summary(&self.summary) == AlertKind::Offline
    }
}

/// What the rules did to an incident. The later one says more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RuleChange {
    /// An alert of its devices opened or ended.
    Alerts,
    /// A device joined.
    Grew,
    Resolved,
    Reopened,
    Opened,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedIncident {
    pub incident: Incident,
    pub change: RuleChange,
}

struct Work {
    incident: Incident,
    change: Option<RuleChange>,
}

impl Work {
    fn mark(&mut self, change: RuleChange, now: i64) {
        self.change = self.change.max(Some(change));
        self.incident.updated_unix = now;
    }

    fn link(&mut self, alert: &CurrentAlert, now: i64) {
        let incident = &mut self.incident;
        if incident.alerts.len() >= MAX_ALERTS {
            let over = |known: &LinkedAlert| known.resolved_unix.is_some();
            let oldest = incident.alerts.iter().position(over).unwrap_or(0);
            incident.alerts.remove(oldest);
        }
        incident.alerts.push(LinkedAlert {
            asset_id: alert.asset_id.clone(),
            asset_name: alert.asset_name.clone(),
            summary: alert.summary.clone(),
            severity: alert.severity,
            started_unix: alert.started_unix,
            resolved_unix: None,
        });
        incident.severity = incident.severity.max(alert.severity);
        let is_new = !incident.has_device(&alert.asset_id);
        if is_new {
            incident.devices.push(alert.asset_id.clone());
        }
        self.mark(
            if is_new {
                RuleChange::Grew
            } else {
                RuleChange::Alerts
            },
            now,
        );
    }

    /// Whether `alert` belongs here although its device is new.
    fn takes(&self, alert: &CurrentAlert, relations: &Relations) -> bool {
        let incident = &self.incident;
        let near = |known: &&LinkedAlert, time: i64| {
            (known.started_unix - alert.started_unix).abs() <= time
        };
        let is_near = if incident.alerts.is_empty() {
            (incident.opened_unix - alert.started_unix).abs() <= CLOSE_TOGETHER
        } else {
            let mut alerts = incident.alerts.iter();
            alerts.any(|known| near(&known, CLOSE_TOGETHER))
        };
        let mut devices = incident.devices.iter();
        if is_near && devices.any(|device| relations.are_related(device, &alert.asset_id)) {
            return true;
        }
        let at_once = incident.alerts.iter().filter(|known| {
            near(known, SAME_MOMENT) && AlertKind::of_summary(&known.summary) == AlertKind::Offline
        });
        alert.is_offline() && at_once.count() >= MANY
    }
}

/// Compares the alerts with the incidents and returns every incident that changed.
pub fn follow_alerts<'a>(
    now: i64,
    incidents: impl IntoIterator<Item = &'a Incident>,
    alerts: &[CurrentAlert],
    relations: &Relations,
    mut new_id: impl FnMut() -> String,
) -> Vec<ChangedIncident> {
    let matters = |incident: &&Incident| {
        !incident.is_resolved()
            || incident.active_alerts() > 0
            || incident.resolved_unix.unwrap_or(0) >= now - SAME_AGAIN
    };
    let work = |incident: &Incident| Work {
        incident: incident.clone(),
        change: None,
    };
    let mut all: Vec<Work> = incidents.into_iter().filter(matters).map(work).collect();

    follow_linked(&mut all, alerts, now);
    let linked: HashSet<(String, i64)> = all
        .iter()
        .flat_map(|work| &work.incident.alerts)
        .map(|alert| (alert.asset_id.clone(), alert.started_unix))
        .collect();
    let is_new = |alert: &&CurrentAlert| {
        let key = (alert.asset_id.clone(), alert.started_unix);
        alert.active && !alert.suppressed && !linked.contains(&key)
    };
    let new: Vec<&CurrentAlert> = alerts.iter().filter(is_new).collect();
    let rest = join(&mut all, new, relations, now);
    open(&mut all, &rest, relations, now, &mut new_id);
    close(&mut all, now);

    all.into_iter()
        .filter_map(|mut work| {
            let change = work.change?;
            if work.incident.hub_title && !work.incident.is_resolved() {
                work.incident.title = title(&work.incident, relations);
            }
            Some(ChangedIncident {
                incident: work.incident,
                change,
            })
        })
        .collect()
}

/// Ends the alerts that are over, also in incidents that somebody has resolved already.
fn follow_linked(all: &mut [Work], alerts: &[CurrentAlert], now: i64) {
    let current: HashMap<&str, &CurrentAlert> = alerts
        .iter()
        .map(|alert| (alert.asset_id.as_str(), alert))
        .collect();
    for work in all {
        let mut changed = false;
        for linked in &mut work.incident.alerts {
            if linked.resolved_unix.is_some() {
                continue;
            }
            match current.get(linked.asset_id.as_str()) {
                Some(alert) if alert.started_unix == linked.started_unix && alert.active => {
                    if linked.summary != alert.summary {
                        linked.summary.clone_from(&alert.summary);
                        linked.severity = linked.severity.max(alert.severity);
                        changed = true;
                    }
                }
                Some(alert) if alert.started_unix == linked.started_unix => {
                    linked.resolved_unix = Some(alert.resolved_unix.unwrap_or(now));
                    changed = true;
                }
                // A newer alert took its place between two looks, or the device was removed.
                other => {
                    let end = other.map_or(now, |alert| alert.started_unix.min(now));
                    linked.resolved_unix = Some(end.max(linked.started_unix));
                    changed = true;
                }
            }
        }
        if changed {
            let worst = work.incident.alerts.iter().map(|alert| alert.severity);
            let severity = worst.max().unwrap_or(work.incident.severity);
            work.incident.severity = work.incident.severity.max(severity);
            work.mark(RuleChange::Alerts, now);
        }
    }
}

/// Puts alerts into the incidents that are open. Returns the ones that fit nowhere.
fn join<'a>(
    all: &mut [Work],
    mut new: Vec<&'a CurrentAlert>,
    relations: &Relations,
    now: i64,
) -> Vec<&'a CurrentAlert> {
    // A device that joins may bring the ones it is connected to.
    loop {
        let before = new.len();
        new.retain(|alert| {
            let settled = now - alert.started_unix >= SETTLED;
            let mut open = all.iter_mut().filter(|work| !work.incident.is_resolved());
            let place = open.find(|work| {
                work.incident.has_device(&alert.asset_id)
                    || (settled && work.takes(alert, relations))
            });
            match place {
                Some(work) => {
                    work.link(alert, now);
                    false
                }
                None => true,
            }
        });
        if new.len() == before || new.is_empty() {
            return new;
        }
    }
}

fn open(
    all: &mut Vec<Work>,
    rest: &[&CurrentAlert],
    relations: &Relations,
    now: i64,
    new_id: &mut impl FnMut() -> String,
) {
    let ready: Vec<&CurrentAlert> = rest
        .iter()
        .copied()
        .filter(|alert| !alert.acknowledged && now - alert.started_unix >= SETTLED)
        .collect();
    for together in belong_together(&ready, relations) {
        let is_enough = match together.as_slice() {
            [alone] => alone.severity == Severity::Critical && now - alone.started_unix >= ALONE,
            _ => true,
        };
        if !is_enough {
            continue;
        }
        let mut work = match again(all, &together, now) {
            Some(place) => {
                let mut work = all.swap_remove(place);
                work.incident.reopen(now, "");
                work.mark(RuleChange::Reopened, now);
                work
            }
            None => Work {
                incident: opened_by_hub(new_id(), now),
                change: Some(RuleChange::Opened),
            },
        };
        for alert in together {
            work.link(alert, now);
        }
        all.push(work);
    }
}

fn opened_by_hub(id: String, now: i64) -> Incident {
    let mut incident = Incident {
        id,
        title: String::new(),
        hub_title: true,
        summary: String::new(),
        status: IncidentStatus::Open,
        severity: Severity::Low,
        source: Source::Alerts,
        devices: Vec::new(),
        owner: String::new(),
        created_by: String::new(),
        opened_unix: now,
        updated_unix: now,
        resolved_unix: None,
        resolved_by: String::new(),
        alerts: Vec::new(),
        log: Vec::new(),
        review: Review::default(),
        revision: 1,
    };
    incident.log(now, LogKind::Opened, "", "");
    incident
}

/// The incident of exactly these devices that the Hub closed within the last day.
fn again(all: &[Work], together: &[&CurrentAlert], now: i64) -> Option<usize> {
    let devices: BTreeSet<&str> = together.iter().map(|a| a.asset_id.as_str()).collect();
    all.iter().position(|work| {
        let incident = &work.incident;
        let known: BTreeSet<&str> = incident.devices.iter().map(String::as_str).collect();
        incident.source == Source::Alerts
            && incident.is_resolved()
            && incident.resolved_by.is_empty()
            && incident.resolved_unix.unwrap_or(0) >= now - SAME_AGAIN
            && known == devices
    })
}

/// Sorts alerts into sets with one likely cause.
fn belong_together<'a>(
    alerts: &[&'a CurrentAlert],
    relations: &Relations,
) -> Vec<Vec<&'a CurrentAlert>> {
    let mut sets = Sets((0..alerts.len()).collect());
    let mut by_time: Vec<usize> = (0..alerts.len()).collect();
    by_time.sort_by_key(|&index| alerts[index].started_unix);

    let mut last_of_group: HashMap<usize, usize> = HashMap::new();
    let places: HashMap<&str, usize> = alerts
        .iter()
        .enumerate()
        .map(|(index, alert)| (alert.asset_id.as_str(), index))
        .collect();
    let near = |one: usize, other: usize, time: i64| {
        (alerts[one].started_unix - alerts[other].started_unix).abs() <= time
    };
    for &index in &by_time {
        let device = &alerts[index].asset_id;
        for group in relations.groups(device) {
            if let Some(last) = last_of_group.insert(group, index)
                && near(last, index, CLOSE_TOGETHER)
            {
                sets.join(last, index);
            }
        }
        for neighbour in relations.neighbours(device) {
            if let Some(&other) = places.get(neighbour.as_str())
                && near(other, index, CLOSE_TOGETHER)
            {
                sets.join(other, index);
            }
        }
    }
    let offline: Vec<usize> = by_time
        .into_iter()
        .filter(|&index| alerts[index].is_offline())
        .collect();
    for at_once in offline.windows(MANY) {
        if near(at_once[0], at_once[MANY - 1], SAME_MOMENT) {
            for &index in &at_once[1..] {
                sets.join(at_once[0], index);
            }
        }
    }

    let mut found: BTreeMap<usize, Vec<&CurrentAlert>> = BTreeMap::new();
    for (index, alert) in alerts.iter().enumerate() {
        found.entry(sets.root(index)).or_default().push(alert);
    }
    found.into_values().collect()
}

/// The set of each item, as the place of another item of the same set.
struct Sets(Vec<usize>);

impl Sets {
    fn root(&mut self, mut index: usize) -> usize {
        while self.0[index] != index {
            self.0[index] = self.0[self.0[index]];
            index = self.0[index];
        }
        index
    }

    fn join(&mut self, one: usize, other: usize) {
        let (one, other) = (self.root(one), self.root(other));
        self.0[one.max(other)] = one.min(other);
    }
}

fn close(all: &mut [Work], now: i64) {
    for work in all {
        let incident = &work.incident;
        let last_end = incident.alerts.iter().map(|alert| alert.resolved_unix);
        // `None`, an alert that goes on, is lower than every time.
        let first = last_end.clone().min().flatten();
        let last = last_end.max().flatten();
        if incident.source == Source::Alerts
            && incident.status == IncidentStatus::Open
            && incident.owner.is_empty()
            && first.is_some()
            && last.is_some_and(|last| now - last >= ALL_CLEAR)
        {
            work.incident.resolve(now, "");
            work.mark(RuleChange::Resolved, now);
        }
    }
}

/// What its latest alert in the incident calls the device.
fn device_name<'a>(incident: &'a Incident, device: &'a str) -> &'a str {
    let mut alerts = incident.alerts.iter().rev();
    let alert = alerts.find(|alert| alert.asset_id == device);
    alert.map_or(device, |alert| alert.asset_name.as_str())
}

/// "nas01 offline", "nas01 and nas02 offline", "5 devices in Rack 1 offline".
fn title(incident: &Incident, relations: &Relations) -> String {
    let all_offline = incident
        .alerts
        .iter()
        .all(|alert| AlertKind::of_summary(&alert.summary) == AlertKind::Offline);
    let who = match incident.devices.as_slice() {
        [] => return incident.title.clone(),
        [one] if !all_offline => {
            let alert = incident.alerts.last();
            let what = alert.map_or("Alert", |alert| alert.summary.as_str());
            return format!("{}: {what}", device_name(incident, one));
        }
        [one] => device_name(incident, one).to_owned(),
        [one, other] => format!(
            "{} and {}",
            device_name(incident, one),
            device_name(incident, other)
        ),
        many => match relations.shared_group(many) {
            Some(group) => format!("{} devices in {group}", many.len()),
            None => format!("{} devices", many.len()),
        },
    };
    if all_offline {
        format!("{who} offline")
    } else {
        format!("Alerts on {who}")
    }
}
