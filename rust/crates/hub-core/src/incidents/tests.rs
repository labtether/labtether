use std::collections::BTreeMap;

use super::follow_alerts;
use super::{CurrentAlert, Incident, IncidentStatus, Relations, RuleChange, Severity};

const MINUTE: i64 = 60;
const START: i64 = 1_800_000_000;

/// Alerts over time, looked at every ten seconds as the Hub does.
#[derive(Default)]
struct World {
    now: i64,
    alerts: BTreeMap<String, CurrentAlert>,
    incidents: BTreeMap<String, Incident>,
    relations: Relations,
    changes: Vec<RuleChange>,
}

impl World {
    fn new(relations: Relations) -> Self {
        Self {
            now: START,
            relations,
            ..Self::default()
        }
    }

    fn fails(&mut self, device: &str, summary: &str) {
        let severity = if summary.starts_with("Offline") {
            Severity::Critical
        } else {
            Severity::Medium
        };
        let alert = CurrentAlert {
            asset_id: device.to_owned(),
            asset_name: device.to_owned(),
            summary: summary.to_owned(),
            severity,
            active: true,
            acknowledged: false,
            suppressed: false,
            started_unix: self.now,
            resolved_unix: None,
        };
        self.alerts.insert(device.to_owned(), alert);
    }

    fn goes_offline(&mut self, device: &str) {
        self.fails(device, "Offline, no heartbeat for 2 minutes");
    }

    fn comes_back(&mut self, device: &str) {
        let alert = self.alerts.get_mut(device).expect("alert");
        alert.active = false;
        alert.resolved_unix = Some(self.now);
    }

    fn wait(&mut self, seconds: i64) {
        for _ in 0..seconds / 10 {
            self.now += 10;
            let alerts: Vec<CurrentAlert> = self.alerts.values().cloned().collect();
            let mut next = self.incidents.len();
            let changed = follow_alerts(
                self.now,
                self.incidents.values(),
                &alerts,
                &self.relations,
                || {
                    next += 1;
                    format!("inc-{next}")
                },
            );
            for changed in changed {
                self.changes.push(changed.change);
                let incident = changed.incident;
                self.incidents.insert(incident.id.clone(), incident);
            }
        }
    }

    fn only(&mut self) -> &mut Incident {
        assert_eq!(self.incidents.len(), 1, "{:#?}", self.incidents);
        self.incidents.values_mut().next().expect("one incident")
    }
}

fn rack() -> Relations {
    let mut relations = Relations::default();
    let members = ["nas01", "nas02"].map(str::to_owned);
    relations.add_group("Rack 1", &members);
    relations.add_connection("plex", "nas01");
    relations
}

/// Risk: a failed host gives one incident for each of its devices, or pulls in a device that
/// has nothing to do with it.
#[test]
fn related_devices_that_fail_together_are_one_incident() {
    let mut world = World::new(rack());
    world.goes_offline("nas01");
    world.wait(30);
    world.goes_offline("nas02");
    world.wait(30);
    world.goes_offline("plex");
    world.wait(3 * MINUTE);
    world.goes_offline("printer");
    world.wait(2 * MINUTE);
    let incident = world.only();
    assert_eq!(incident.devices, ["nas01", "nas02", "plex"]);
    assert_eq!(incident.title, "3 devices offline");
    assert_eq!(incident.severity, Severity::Critical);

    world.wait(4 * MINUTE);
    let titles: Vec<&str> = world
        .incidents
        .values()
        .map(|it| it.title.as_str())
        .collect();
    assert_eq!(titles, ["3 devices offline", "printer offline"]);
}

/// Risk: a power cut opens dozens of incidents because nobody has made groups.
#[test]
fn many_devices_that_go_offline_at_once_are_one_incident() {
    let mut world = World::new(Relations::default());
    for number in 0..30 {
        world.goes_offline(&format!("host{number:02}"));
        if number % 5 == 0 {
            world.wait(10);
        }
    }
    world.wait(30 * MINUTE);
    assert_eq!(world.only().devices.len(), 30);
}

/// Risk: a device that comes and goes, or one failing disk, floods the list.
#[test]
fn a_flapping_device_stays_one_incident() {
    let mut world = World::new(Relations::default());
    world.fails("nas02", "Degraded");
    for _ in 0..40 {
        world.goes_offline("nas01");
        world.wait(2 * MINUTE);
        world.comes_back("nas01");
        world.wait(12 * MINUTE);
    }
    // Neither the short outages nor the disk is an incident.
    assert_eq!(world.incidents.len(), 0);
    for _ in 0..40 {
        world.goes_offline("nas01");
        world.wait(6 * MINUTE);
        world.comes_back("nas01");
        world.wait(12 * MINUTE);
    }
    let incident = world.only();
    assert_eq!(incident.title, "nas01 offline");
    assert_eq!(incident.alerts.len(), 40);
    assert!(incident.is_resolved());
}

/// Risk: the Hub closes what somebody works on, or opens again at once what somebody closed.
#[test]
fn a_person_decides_about_an_incident_they_took() {
    let mut world = World::new(rack());
    world.goes_offline("nas01");
    world.wait(6 * MINUTE);
    let now = world.now;
    world.only().take(now, "alice");
    world.comes_back("nas01");
    world.wait(60 * MINUTE);
    assert_eq!(world.only().status, IncidentStatus::Investigating);
    assert_eq!(world.only().active_alerts(), 0);

    world.goes_offline("nas01");
    world.wait(10);
    assert_eq!(world.only().active_alerts(), 1);
    let now = world.now;
    world.only().resolve(now, "alice");
    world.wait(60 * MINUTE);
    assert!(world.only().is_resolved());
    // The end of the alert still arrives, for the timeline.
    world.comes_back("nas01");
    world.wait(10);
    assert_eq!(world.only().active_alerts(), 0);
}

/// Risk: planned work, or an alert that somebody has seen, opens an incident.
#[test]
fn silenced_and_acknowledged_alerts_open_nothing() {
    let mut world = World::new(rack());
    world.goes_offline("nas01");
    world.goes_offline("nas02");
    world.alerts.get_mut("nas01").expect("alert").suppressed = true;
    world.alerts.get_mut("nas02").expect("alert").acknowledged = true;
    world.wait(60 * MINUTE);
    assert!(world.incidents.is_empty());
}

/// Risk: an incident of alerts that are all over stays open for ever, or closes too early.
#[test]
fn the_hub_closes_an_incident_after_ten_quiet_minutes() {
    let mut world = World::new(rack());
    world.goes_offline("nas01");
    world.goes_offline("nas02");
    world.wait(2 * MINUTE);
    world.comes_back("nas01");
    world.wait(20 * MINUTE);
    assert!(!world.only().is_resolved());
    world.comes_back("nas02");
    world.wait(9 * MINUTE);
    assert!(!world.only().is_resolved());
    world.wait(2 * MINUTE);
    assert!(world.only().is_resolved());
    // The same two again are the same incident.
    world.goes_offline("nas01");
    world.goes_offline("nas02");
    world.wait(2 * MINUTE);
    assert!(!world.only().is_resolved());
    let opened = |change: &&RuleChange| **change == RuleChange::Opened;
    assert_eq!(world.changes.iter().filter(opened).count(), 1);
}
