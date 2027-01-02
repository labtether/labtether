//! The commands behind the device view: longer process lists, stopping a process, and the log
//! of one service.

use labtether_agent_core::Features;
use labtether_protocol::{
    MSG_CRON_LIST, MSG_DISK_LIST, MSG_JOURNAL_QUERY, MSG_NETWORK_LIST, MSG_PROCESS_KILL,
    MSG_PROCESS_LIST, MSG_WOL_SEND,
};
use serde_json::{Value, json};

use super::{MAX_NAME_BYTES, Request, is_name};

/// More rows than a person reads, and few enough for one frame.
const PROCESS_ROWS: u32 = 200;
const LOG_LINES: u32 = 200;

/// What this device announces besides power, services and packages.
pub(super) const WORDS: [(&str, &str); 7] = [
    (MSG_PROCESS_LIST, "processes"),
    (MSG_PROCESS_KILL, "process.stop"),
    (MSG_JOURNAL_QUERY, "service.logs"),
    (MSG_DISK_LIST, "disks"),
    (MSG_NETWORK_LIST, "network"),
    (MSG_CRON_LIST, "cron"),
    (MSG_WOL_SEND, "wake"),
];

pub(super) fn parse(verb: &str, argument: Option<&str>) -> Option<Request> {
    match (verb, argument) {
        ("sysop.processes", None) => Some(processes("cpu")),
        ("sysop.processes", Some(sort @ ("cpu" | "memory"))) => Some(processes(sort)),
        ("sysop.process.kill", Some(argument)) => stop(argument),
        ("sysop.power.wake", Some(mac)) if is_mac(mac) => {
            Some(Request::action(MSG_WOL_SEND, json!({ "mac": mac })))
        }
        ("sysop.service.logs", Some(unit)) if is_name(unit) => Some(Request {
            kind: MSG_JOURNAL_QUERY,
            payload: json!({ "unit": unit, "limit": LOG_LINES }),
            echo: None,
        }),
        _ => None,
    }
}

fn processes(sort: &str) -> Request {
    Request {
        kind: MSG_PROCESS_LIST,
        payload: json!({ "sort_by": sort, "limit": PROCESS_ROWS }),
        echo: None,
    }
}

/// `aa:bb:cc:dd:ee:ff`. The packet always goes to this device's own network.
fn is_mac(text: &str) -> bool {
    text.len() == 17
        && text.split(':').count() == 6
        && text
            .split(':')
            .all(|part| part.len() == 2 && part.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `<pid>:<term|kill>:<name>`. The name is only compared with the one of the process.
fn stop(argument: &str) -> Option<Request> {
    let mut parts = argument.splitn(3, ':');
    let pid: i64 = parts.next()?.parse().ok().filter(|pid| *pid > 1)?;
    let force = match parts.next()? {
        "term" => false,
        "kill" => true,
        _ => return None,
    };
    let name = parts.next()?;
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) {
        return None;
    }
    let payload = json!({ "pid": pid, "name": name, "force": force });
    Some(Request::action(MSG_PROCESS_KILL, payload))
}

/// Windows gives the processor time of a process and no share, so the reply has neither share.
pub(super) fn without_guesses(kind: &str, answer: &mut serde_json::Map<String, Value>) {
    if !cfg!(target_os = "windows") || kind != MSG_PROCESS_LIST {
        return;
    }
    let rows = answer.get_mut("processes").and_then(Value::as_array_mut);
    for row in rows.into_iter().flatten().filter_map(Value::as_object_mut) {
        row.remove("cpu_pct");
        row.remove("mem_pct");
    }
}

pub(super) fn words(features: &Features) -> impl Iterator<Item = &'static str> {
    WORDS
        .into_iter()
        .filter(|(kind, _)| features.handles(kind))
        .map(|(_, word)| word)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: the agent does not know the request of the Hub to wake another device, or it takes
    /// something that is no MAC address.
    #[test]
    fn a_wake_request_needs_a_mac_address() {
        let wake = super::super::parse("sysop.power.wake:02:00:5e:00:53:01").unwrap();
        assert_eq!(wake.kind, MSG_WOL_SEND);
        assert_eq!(wake.payload, json!({ "mac": "02:00:5e:00:53:01" }));
        for bad in ["", "02:00:5e:00:53", "02:00:5e:00:53:0g", "nas01", "--help"] {
            let command = format!("sysop.power.wake:{bad}");
            assert_eq!(super::super::parse(&command), None, "{command}");
        }
        assert_eq!(super::super::parse("sysop.power.wake"), None);
    }

    /// Risk: a request without the name of the process, or with a second command in it, stops
    /// something that nobody chose.
    #[test]
    fn a_stop_needs_the_id_the_way_and_the_name() {
        for bad in [
            "sysop.process.kill",
            "sysop.process.kill:4242",
            "sysop.process.kill:4242:term",
            "sysop.process.kill:4242:term:",
            "sysop.process.kill:4242:hup:nginx",
            "sysop.process.kill:1:kill:systemd",
            "sysop.process.kill:-1:kill:nginx",
            "sysop.process.kill:4242:term:nginx\nid",
            "sysop.service.logs:--since=2020",
            "sysop.processes:name",
        ] {
            assert_eq!(super::super::parse(bad), None, "{bad:?}");
        }
        let stop = super::super::parse("sysop.process.kill:4242:kill:kworker/0:1").unwrap();
        assert_eq!(
            stop.payload,
            json!({ "pid": 4242, "name": "kworker/0:1", "force": true })
        );
    }
}
