//! LAN CIDR web service scan tests against Go's `scan_lan_hosts.go`,
//! `scan_discovery.go`, and `scan_endpoints.go` rules. Every test uses
//! in-memory stand-ins (`LanFakeHost`, `TableProber`) and loopback prefixes
//! (`127.0.0.0/28`), so zero packets leave the process.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

use labtether_agent_config::LanScanSettings;
use labtether_agent_core::Stop;
use labtether_protocol::DiscoveredWebService;
use serde_json::Value;

use super::proxy_api::TableApi;
use super::{Recorder, Reply, TableProber};
use crate::webservices::containers::make_service_id;
use crate::webservices::cycle::{Collector, Runner};
use crate::webservices::lan_scan::{
    candidate_ports, enumerate_hosts, known_endpoints, parse_cidrs,
};
use crate::webservices::scan::{Dialing, ScanHost};

/// Stand-in network answering specific `(host, port)` listeners and recording
/// every dial `(host, port, tls_hello)`.
struct LanFakeHost {
    open: BTreeSet<(String, u16)>,
    dials: Mutex<Vec<(String, u16, bool)>>,
}

impl LanFakeHost {
    fn new(open: impl IntoIterator<Item = (&'static str, u16)>) -> Self {
        Self {
            open: open.into_iter().map(|(h, p)| (h.to_owned(), p)).collect(),
            dials: Mutex::default(),
        }
    }

    fn take_dials(&self) -> Vec<(String, u16, bool)> {
        let mut dials = std::mem::take(&mut *self.dials.lock().unwrap());
        dials.sort();
        dials
    }
}

impl ScanHost for LanFakeHost {
    fn listening(&self) -> Vec<u16> {
        Vec::new()
    }

    fn dial<'a>(&'a self, host: &'a str, port: u16, tls_hello: bool) -> Dialing<'a> {
        let reachable = self.open.contains(&(host.to_owned(), port));
        self.dials
            .lock()
            .unwrap()
            .push((host.to_owned(), port, tls_hello));
        Box::pin(async move { reachable })
    }
}

// Faults: network/broadcast addresses included for /30 or wider; /31 or /32
// dropped; IPv4 hosts sorted numerically instead of as strings (127.0.0.10
// must precede 127.0.0.2); overlapping CIDRs exceeding or mis-applying Go's
// per-prefix budget; IPv6 prefixes breaking enumeration; CIDR cap (16) or
// widened masks (0.0.0.0/0, 112.0.0.0/4) not enforced on scan pass.
#[test]
fn lan_host_enumeration_and_cidr_rules_match_go() {
    // /32 keeps the single host; /31 keeps both; /30 skips network & broadcast.
    assert_eq!(
        enumerate_hosts(&["127.0.0.5/32".into()], 64),
        vec!["127.0.0.5"]
    );
    assert_eq!(
        enumerate_hosts(&["127.0.0.4/31".into()], 64),
        vec!["127.0.0.4", "127.0.0.5"]
    );
    assert_eq!(
        enumerate_hosts(&["127.0.0.4/30".into()], 64),
        vec!["127.0.0.5", "127.0.0.6"]
    );

    // /28 skips .0 and .15 and sorts as strings (.10..14 before .2..9).
    let hosts = enumerate_hosts(&["127.0.0.0/28".into()], 64);
    assert_eq!(
        hosts,
        vec![
            "127.0.0.1",
            "127.0.0.10",
            "127.0.0.11",
            "127.0.0.12",
            "127.0.0.13",
            "127.0.0.14",
            "127.0.0.2",
            "127.0.0.3",
            "127.0.0.4",
            "127.0.0.5",
            "127.0.0.6",
            "127.0.0.7",
            "127.0.0.8",
            "127.0.0.9",
        ]
    );

    // Overlapping CIDRs follow Go's per-prefix budget (max_hosts - len(hosts)):
    // 127.0.0.0/30 yields .1, .2 (len=2); 127.0.0.0/29 gets budget 4-2=2 -> .1, .2
    // (both seen), so final list stays [.1, .2].
    assert_eq!(
        enumerate_hosts(&["127.0.0.0/30".into(), "127.0.0.0/29".into()], 4),
        vec!["127.0.0.1", "127.0.0.2"]
    );
    assert_eq!(
        enumerate_hosts(&["127.0.0.0/30".into(), "127.0.0.0/29".into()], 6),
        vec!["127.0.0.1", "127.0.0.2", "127.0.0.3", "127.0.0.4"]
    );

    // IPv6-only yields no hosts; mixed IPv4 + IPv6 skips IPv6 cleanly.
    assert!(enumerate_hosts(&["fe80::/64".into(), "fc00::/7".into()], 64).is_empty());
    assert_eq!(
        enumerate_hosts(&["127.0.0.1/32".into(), "fe80::/64".into()], 64),
        vec!["127.0.0.1"]
    );

    // Widened mask (10.0.0.1/0 -> 0.0.0.0/0, 127.0.0.1/4 -> 112.0.0.0/4) is
    // rejected on parse_cidrs pass, and one bad entry voids the whole list.
    assert!(parse_cidrs(&["0.0.0.0/0".into()]).is_empty());
    assert!(parse_cidrs(&["112.0.0.0/4".into(), "127.0.0.1/32".into()]).is_empty());
    assert!(parse_cidrs(&["8.8.8.0/24".into()]).is_empty());

    // CIDR cap (16) and port cap (64) match Go's constants.
    let many_cidrs: Vec<String> = (1..=20).map(|n| format!("127.0.0.{n}/32")).collect();
    assert_eq!(parse_cidrs(&many_cidrs).len(), 16);
    assert_eq!(candidate_ports(&[]).len(), 16);
    let many_ports: Vec<u16> = (1000..1100).collect();
    assert_eq!(candidate_ports(&many_ports).len(), 64);
}

// Faults: LAN scan re-probing endpoints already discovered via URL, raw_url,
// backend_url or alt_urls, or missing default HTTP/HTTPS ports 80/443.
#[test]
fn known_endpoints_match_go_url_rules() {
    let mut svc = DiscoveredWebService {
        url: "https://127.0.0.2/dashboard".into(),
        ..DiscoveredWebService::default()
    };
    svc.metadata
        .insert("raw_url".into(), "http://127.0.0.3".into());
    svc.metadata
        .insert("backend_url".into(), "http://127.0.0.4:8080/api".into());
    svc.metadata.insert(
        "alt_urls".into(),
        "https://127.0.0.5:8443, ftp://127.0.0.6/ignored, http://127.0.0.7:9000".into(),
    );
    let known = known_endpoints(&[svc]);
    assert_eq!(
        known,
        BTreeSet::from([
            ("127.0.0.2".to_owned(), 443),
            ("127.0.0.3".to_owned(), 80),
            ("127.0.0.4".to_owned(), 8080),
            ("127.0.0.5".to_owned(), 8443),
            ("127.0.0.7".to_owned(), 9000),
        ])
    );
}

// Faults: LAN scan running while disabled; dialing skipped endpoints or
// non-HTTP ports kept as services; missing TLS hello on HTTPS ports; wrong
// service ID, name, metadata (`scan_scope`, `scan_target_host`, `public_port`,
// `health_path`), unknown cap (16), or `lan_scan` discovery stats in the
// emitted `webservice.report`.
#[test]
fn lan_scan_cycle_matches_go_contract() {
    let runner = Runner::new(&Stop::new()).unwrap();
    let api = TableApi::default();
    let now = UNIX_EPOCH + Duration::from_secs(1_794_000_000);

    // 1. Disabled by default: zero dials and lan_scan.enabled == false.
    let host_off = LanFakeHost::new([("127.0.0.2", 8080)]);
    let prober_off = TableProber::default();
    let sender_off = Recorder::default();
    let mut collector_off = Collector::new("127.0.0.1".into(), false, Duration::from_secs(60));
    collector_off.run(
        &sender_off,
        None,
        &api,
        &prober_off,
        &host_off,
        &runner,
        &|| now,
    );
    assert!(host_off.take_dials().is_empty());
    let sent_off = sender_off.take();
    assert_eq!(sent_off.len(), 1);
    assert_eq!(
        sent_off[0].1["discovery"]["sources"]["lan_scan"]["enabled"],
        Value::Bool(false)
    );

    // 2. Enabled on 127.0.0.0/28: test known port (8123 -> Home Assistant),
    // HTTPS port (8443 -> TLS hello), non-HTTP open port (22 -> dropped),
    // already-known local_scan endpoint (127.0.0.1:8080 -> skipped by LAN scan),
    // and unknown cap (16 unknown + 1 known = 17 total).
    let mut open = vec![
        ("127.0.0.1", 8080), // discovered by local_scan first, skipped by lan_scan
        ("127.0.0.2", 8123), // unique known registry port (Home Assistant)
        ("127.0.0.2", 8443), // likely HTTPS port, triggers TLS hello
        ("127.0.0.2", 22),   // TCP open, no HTTP answer -> skipped
    ];
    let mut answers = BTreeMap::new();
    answers.insert("GET http://127.0.0.1:8080".into(), Some(Reply::Status(200)));
    answers.insert(
        "HEAD http://127.0.0.1:8080".into(),
        Some(Reply::Status(200)),
    );
    answers.insert("GET http://127.0.0.2:8123".into(), Some(Reply::Status(200)));
    answers.insert(
        "HEAD http://127.0.0.2:8123/api/".into(),
        Some(Reply::Status(200)),
    );
    answers.insert(
        "GET https://127.0.0.2:8443".into(),
        Some(Reply::Status(200)),
    );
    answers.insert(
        "HEAD https://127.0.0.2:8443".into(),
        Some(Reply::Status(200)),
    );
    // Add 17 extra unknown ports on 127.0.0.3 so unknown cap (16) drops the tail.
    let mut custom_ports = vec![22, 8080, 8123, 8443];
    for port in 18001u16..=18017 {
        custom_ports.push(port);
        open.push(("127.0.0.3", port));
        answers.insert(
            format!("GET http://127.0.0.3:{port}"),
            Some(Reply::Status(200)),
        );
        answers.insert(
            format!("HEAD http://127.0.0.3:{port}"),
            Some(Reply::Status(200)),
        );
    }

    let host = LanFakeHost::new(open);
    let prober = TableProber::default();
    prober.set(answers);
    let sender = Recorder::default();
    let mut collector = Collector::new("127.0.0.1".into(), false, Duration::from_secs(60));
    collector.scan.enabled = true;
    collector.scan.ports = vec![8080];
    collector.lan_scan = LanScanSettings {
        enabled: true,
        cidrs: vec![
            "127.0.0.1/32".into(),
            "127.0.0.2/32".into(),
            "127.0.0.3/32".into(),
        ],
        ports: custom_ports,
        max_hosts: 8,
    };

    collector.run(&sender, None, &api, &prober, &host, &runner, &|| now);
    let dials = host.take_dials();

    // 127.0.0.1:8080 was dialled exactly once (by local_scan), skipped by lan_scan.
    assert_eq!(
        dials
            .iter()
            .filter(|(h, p, _)| h == "127.0.0.1" && *p == 8080)
            .count(),
        1
    );
    // Port 8443 used TLS hello; port 8123 did not.
    assert!(dials.contains(&("127.0.0.2".to_owned(), 8443, true)));
    assert!(dials.contains(&("127.0.0.2".to_owned(), 8123, false)));

    let sent = sender.take();
    assert_eq!(sent.len(), 1);
    let report = &sent[0].1;
    let lan_stat = &report["discovery"]["sources"]["lan_scan"];
    assert_eq!(lan_stat["enabled"], Value::Bool(true));
    // 1 known (8123 on .2) + 16 unknown (8443 on .2 + 18001..=18015 on .3) = 17.
    assert_eq!(lan_stat["services_found"], Value::from(17));

    let services = report["services"].as_array().unwrap();
    // 1 local_scan + 17 lan_scan = 18 total.
    assert_eq!(services.len(), 18);

    // Non-HTTP port 22 must not be listed.
    assert!(
        !services
            .iter()
            .any(|s| s["metadata"]["public_port"] == "22")
    );
    // 18016 and 18017 dropped by the 16-unknown LAN cap.
    assert!(
        !services
            .iter()
            .any(|s| s["id"] == make_service_id("nas01", "scan", "127.0.0.3:18016"))
    );
    assert!(
        !services
            .iter()
            .any(|s| s["id"] == make_service_id("nas01", "scan", "127.0.0.3:18017"))
    );

    // Known registry port 8123 carries Go's Home Assistant metadata & LAN fields.
    let ha = services
        .iter()
        .find(|s| s["id"] == make_service_id("nas01", "scan", "127.0.0.2:8123"))
        .unwrap();
    assert_eq!(ha["service_key"], "homeassistant");
    assert_eq!(ha["name"], "Home Assistant");
    assert_eq!(ha["url"], "http://127.0.0.2:8123");
    assert_eq!(ha["source"], "scan");
    assert_eq!(ha["metadata"]["scan_scope"], "lan");
    assert_eq!(ha["metadata"]["scan_target_host"], "127.0.0.2");
    assert_eq!(ha["metadata"]["public_port"], "8123");
    assert_eq!(ha["metadata"]["health_path"], "/api/");

    // Unknown port 8443 uses Go's "Port N on HOST" naming and https URL.
    let tls_unknown = services
        .iter()
        .find(|s| s["id"] == make_service_id("nas01", "scan", "127.0.0.2:8443"))
        .unwrap();
    assert_eq!(tls_unknown["name"], "Port 8443 on 127.0.0.2");
    assert_eq!(tls_unknown["url"], "https://127.0.0.2:8443");
    assert_eq!(tls_unknown["metadata"]["scan_scope"], "lan");
    assert_eq!(tls_unknown["metadata"]["scan_target_host"], "127.0.0.2");
}
