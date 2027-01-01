//! Carries out the fixed `sysop.*` commands a v3 Hub sends: device lists,
//! stop a process, start, stop and restart a service, install and update packages, restart
//! and shut down. Each one is turned into the request the older protocol
//! already used and answered by the same page, so nothing here starts a
//! program. Anything not in the table is refused.

mod device_page;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use labtether_agent_config::Settings;
use labtether_agent_core::v3_loop::{
    LogQueue, V3FileService, V3LogReader, V3StackService, V3Terminals,
};
use labtether_agent_core::ws_transport::AgentCommandReply;
use labtether_agent_core::{Features, RequestContext};
use labtether_protocol::{
    FILES_CAPABILITY, MSG_CRON_LIST, MSG_DISK_LIST, MSG_NETWORK_LIST, MSG_PACKAGE_ACTION,
    MSG_PACKAGE_LIST, MSG_POWER_ACTION, MSG_SERVICE_ACTION, MSG_SERVICE_LIST, MSG_USERS_LIST,
    Message,
};
use serde_json::{Map, Value, json};

const PREFIX: &str = "sysop.";
const MAX_COMMAND_BYTES: usize = 16 * 1024;
const MAX_NAME_BYTES: usize = 256;
/// Below the transport's frame limit, with room for the reply around it.
const MAX_LIST_BYTES: usize = 200 * 1024;
const MAX_REASON_CHARS: usize = 300;
/// The end of a program's output, which holds its error, is kept.
const MAX_OUTPUT_CHARS: usize = 16 * 1024;

/// One allowed command, as the request its page takes.
#[derive(Debug, PartialEq)]
struct Request {
    kind: &'static str,
    payload: Value,
    /// What the reply says about the request; `None` for a list.
    echo: Option<Value>,
}

impl Request {
    fn list(kind: &'static str) -> Self {
        Self {
            kind,
            payload: json!({}),
            echo: None,
        }
    }

    fn packages(inventory: &str) -> Self {
        Self {
            kind: MSG_PACKAGE_LIST,
            payload: json!({ "inventory": inventory }),
            echo: None,
        }
    }

    fn action(kind: &'static str, payload: Value) -> Self {
        Self {
            kind,
            echo: Some(payload.clone()),
            payload,
        }
    }
}

fn parse(command: &str) -> Option<Request> {
    let (verb, argument) = match command.split_once(':') {
        Some((verb, argument)) => (verb, Some(argument)),
        None => (command, None),
    };
    let request = match (verb, argument) {
        ("sysop.services", None) => Request::list(MSG_SERVICE_LIST),
        ("sysop.disks", None) => Request::list(MSG_DISK_LIST),
        ("sysop.network", None) => Request::list(MSG_NETWORK_LIST),
        ("sysop.cron", None) => Request::list(MSG_CRON_LIST),
        ("sysop.users", None) => Request::list(MSG_USERS_LIST),
        ("sysop.packages.installed", None) => Request::packages("installed"),
        ("sysop.packages.upgradable", None) => Request::packages("upgradable"),
        ("sysop.power.reboot", None) => {
            Request::action(MSG_POWER_ACTION, json!({ "action": "reboot" }))
        }
        ("sysop.power.shutdown", None) => {
            Request::action(MSG_POWER_ACTION, json!({ "action": "shutdown" }))
        }
        ("sysop.service.start" | "sysop.service.stop" | "sysop.service.restart", Some(service))
            if is_service_name(service, cfg!(windows)) =>
        {
            Request::action(
                MSG_SERVICE_ACTION,
                json!({ "action": verb.rsplit('.').next(), "service": service }),
            )
        }
        ("sysop.packages.install" | "sysop.packages.update", Some(list)) => {
            let packages: Vec<&str> = list.split(',').filter(|name| !name.is_empty()).collect();
            let action = verb.rsplit('.').next();
            if !packages.iter().all(|name| is_name(name))
                || (packages.is_empty() && action == Some("install"))
            {
                return None;
            }
            Request::action(
                MSG_PACKAGE_ACTION,
                json!({ "action": action, "packages": packages }),
            )
        }
        _ => return device_page::parse(verb, argument),
    };
    Some(request)
}

/// A service or package name. A leading dash would be read as an option.
fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && !name.starts_with('-')
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'-' | b'_' | b'.' | b'@' | b':' | b'+' | b'~' | b'\\')
        })
}

/// A service. Windows has names like `Bonjour Service` and `MSSQL$SQLEXPRESS`, and takes the name
/// as it is, without a command line.
fn is_service_name(name: &str, windows: bool) -> bool {
    if windows {
        labtether_agent_platform::windows::validate_existing_service_name(name).is_ok()
    } else {
        is_name(name)
    }
}

/// The device commands this build and this machine can carry out.
pub struct HubActions {
    features: Features,
    terminals: Option<Arc<dyn V3Terminals>>,
    files: Option<Arc<dyn V3FileService>>,
    stacks: Option<Arc<dyn V3StackService>>,
    logs: Option<Arc<dyn V3LogReader>>,
    asset_id: String,
    next_id: AtomicU64,
}

impl HubActions {
    pub fn new(
        settings: &Settings,
        commands: &labtether_agent_capabilities::Commands,
        asset_id: String,
    ) -> Self {
        let features = labtether_agent_capabilities::hub_commands(settings, commands);
        Self {
            terminals: labtether_agent_capabilities::hub_terminals(commands),
            files: labtether_agent_capabilities::hub_files(settings),
            stacks: labtether_agent_capabilities::hub_stacks(settings, commands),
            logs: labtether_agent_capabilities::hub_logs(settings, commands),
            ..Self::with_features(features, asset_id)
        }
    }

    pub fn with_features(features: Features, asset_id: String) -> Self {
        Self {
            features,
            terminals: None,
            files: None,
            stacks: None,
            logs: None,
            asset_id,
            next_id: AtomicU64::new(1),
        }
    }

    /// The shells of this device, when it offers a terminal.
    pub fn terminals(&self) -> Option<Arc<dyn V3Terminals>> {
        self.terminals.clone()
    }

    /// The words the Hub reads before it offers an action for this device.
    pub fn capabilities(&self) -> Vec<String> {
        let optional = [
            (MSG_POWER_ACTION, "power"),
            (MSG_SERVICE_ACTION, "services"),
            (MSG_PACKAGE_ACTION, "packages"),
        ];
        ["heartbeat", "exec"]
            .into_iter()
            .chain(
                optional
                    .into_iter()
                    .filter(|(kind, _)| self.features.handles(kind))
                    .map(|(_, word)| word),
            )
            .chain(self.terminals.is_some().then_some("terminal"))
            .chain(self.files.is_some().then_some(FILES_CAPABILITY))
            .chain(device_page::words(&self.features))
            .map(str::to_owned)
            .collect()
    }

    pub fn files(&self) -> Option<Arc<dyn V3FileService>> {
        self.files.clone()
    }

    pub fn stacks(&self) -> Option<Arc<dyn V3StackService>> {
        self.stacks.clone()
    }

    pub fn logs(&self) -> Option<Arc<LogQueue>> {
        self.logs.as_ref().map(|reader| reader.follow())
    }

    /// Answers a `sysop.*` command; `None` when `command` is something else.
    pub fn run(&self, command: &str) -> Option<AgentCommandReply> {
        if !command.starts_with(PREFIX) {
            return None;
        }
        let request = (command.len() <= MAX_COMMAND_BYTES)
            .then(|| parse(command))
            .flatten();
        let Some(request) = request else {
            return Some(rejected("This command is not allowed on this device."));
        };
        let Some(page) = self.features.handler_with_context(request.kind) else {
            return Some(rejected("This device cannot do that."));
        };
        if let Some(echo) = &request.echo {
            log::info!("the Hub asked for {echo}");
        }
        let context = RequestContext {
            asset_id: self.asset_id.clone(),
            ..RequestContext::default()
        };
        let answer = self
            .message(&request)
            .and_then(|message| page(&message, &context))
            .and_then(|message| message.decode::<Map<String, Value>>().ok());
        Some(match (answer, request.echo) {
            (None, _) => {
                failed(json!({ "status": "failed", "error": "The agent gave no answer." }))
            }
            (Some(mut answer), None) => {
                device_page::without_guesses(request.kind, &mut answer);
                list_reply(answer)
            }
            (Some(answer), Some(echo)) => action_reply(answer, echo),
        })
    }

    fn message(&self, request: &Request) -> Option<Message> {
        let id = format!("v3-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let mut payload = request.payload.clone();
        payload["request_id"] = json!(id);
        if request.kind == MSG_POWER_ACTION {
            payload["asset_id"] = json!(self.asset_id);
        }
        Message::with_data(request.kind, &id, &payload).ok()
    }
}

fn text<'a>(answer: &'a Map<String, Value>, key: &str) -> &'a str {
    answer.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list_reply(mut answer: Map<String, Value>) -> AgentCommandReply {
    answer.remove("request_id");
    let has_error = !text(&answer, "error").is_empty();
    shorten_list(&mut answer);
    let output = Value::Object(answer);
    if has_error {
        failed(output)
    } else {
        ok(output)
    }
}

/// Drops rows from the end until the list fits one frame, and says so.
fn shorten_list(answer: &mut Map<String, Value>) {
    let size = |answer: &Map<String, Value>| {
        serde_json::to_string(answer).map_or(usize::MAX, |text| text.len())
    };
    let mut now = size(answer);
    let Some(key) = answer
        .iter()
        .find(|(_, value)| value.is_array())
        .map(|(key, _)| key.clone())
    else {
        return;
    };
    while now > MAX_LIST_BYTES {
        let Some(rows) = answer.get_mut(&key).and_then(Value::as_array_mut) else {
            return;
        };
        let total = rows.len();
        if total == 0 {
            return;
        }
        rows.truncate((total * MAX_LIST_BYTES / now).min(total - 1));
        answer.entry("total").or_insert_with(|| json!(total));
        answer.insert("truncated".to_owned(), json!(true));
        now = size(answer);
    }
}

fn action_reply(answer: Map<String, Value>, mut result: Value) -> AgentCommandReply {
    // Services and packages answer `ok`; power answers `status`.
    let accepted = text(&answer, "status") == "accepted";
    let done = accepted || answer.get("ok").and_then(Value::as_bool) == Some(true);
    result["status"] = json!(match (done, accepted) {
        (true, true) => "accepted",
        (true, false) => "succeeded",
        _ => "failed",
    });
    let output = text(&answer, "output");
    if !output.is_empty() {
        let skip = output.chars().count().saturating_sub(MAX_OUTPUT_CHARS);
        result["output"] = json!(output.chars().skip(skip).collect::<String>());
    }
    if let Some(reboot) = answer.get("reboot_required") {
        result["reboot_required"] = reboot.clone();
    }
    if done {
        return ok(result);
    }
    let error = [text(&answer, "error"), text(&answer, "message")]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or("The device gave no reason.");
    let said = error
        .starts_with("exit status")
        .then(|| program_reason(output, result.get("service").is_some()))
        .flatten();
    result["error"] = json!(said.as_deref().unwrap_or(error));
    failed(result)
}

/// The line in which the program says why it failed: the first one from
/// systemctl, the last one from a package manager.
fn program_reason(output: &str, service: bool) -> Option<String> {
    let mut lines = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let line = if service {
        lines.next()
    } else {
        lines.next_back()
    }?;
    // "Failed to restart x.service: Unit x.service not found."
    let reason = line
        .strip_prefix("Failed to ")
        .and_then(|rest| rest.split_once(": "))
        .map_or(line, |(_, reason)| reason);
    Some(reason.chars().take(MAX_REASON_CHARS).collect())
}

fn ok(output: Value) -> AgentCommandReply {
    AgentCommandReply {
        status: "ok".to_owned(),
        output: output.to_string(),
        exit_code: Some(0),
    }
}

fn failed(output: Value) -> AgentCommandReply {
    AgentCommandReply {
        status: "error".to_owned(),
        output: output.to_string(),
        exit_code: Some(1),
    }
}

fn rejected(message: &str) -> AgentCommandReply {
    AgentCommandReply {
        status: "rejected".to_owned(),
        output: message.to_owned(),
        exit_code: Some(126),
    }
}

#[cfg(test)]
mod tests {
    use labtether_protocol::{MSG_POWER_RESULT, MSG_SERVICE_RESULT, ServiceActionData};

    use super::*;

    fn actions() -> HubActions {
        let mut features = Features::new();
        features.on_request(
            MSG_SERVICE_ACTION,
            MSG_SERVICE_RESULT,
            |req: &ServiceActionData| &req.request_id,
            |req: ServiceActionData| {
                let ok = req.service == "nginx.service" && req.action == "restart";
                json!({ "request_id": req.request_id, "ok": ok, "error": if ok { "" } else { "exit status 5" },
                    "output": if ok { "" } else { "Failed to restart nope.service: Unit nope.service not found.\n" } })
            },
        );
        features.on_message_with_context(MSG_POWER_ACTION, |message, context| {
            let request: Value = message.decode().unwrap();
            assert_eq!(request["asset_id"], json!(context.asset_id));
            assert_eq!(request["request_id"], json!(message.id));
            let reply = json!({ "status": "accepted", "action": request["action"] });
            Message::with_data(MSG_POWER_RESULT, &message.id, &reply).ok()
        });
        HubActions::with_features(features, "nas01".to_owned())
    }

    fn output(reply: &AgentCommandReply) -> Value {
        serde_json::from_str(&reply.output).unwrap()
    }

    /// Risk: the Hub shows "Restarted" for a service that failed to restart,
    /// or offers a restart on a device that cannot do one.
    #[test]
    fn replies_report_what_the_device_did() {
        let actions = actions();
        assert_eq!(
            actions.capabilities(),
            ["heartbeat", "exec", "power", "services"]
        );
        let good = actions.run("sysop.service.restart:nginx.service").unwrap();
        assert_eq!((good.status.as_str(), good.exit_code), ("ok", Some(0)));
        assert_eq!(output(&good)["status"], "succeeded");
        assert_eq!(output(&good)["service"], "nginx.service");

        let bad = actions.run("sysop.service.restart:nope.service").unwrap();
        assert_eq!((bad.status.as_str(), bad.exit_code), ("error", Some(1)));
        assert_eq!(output(&bad)["error"], "Unit nope.service not found.");

        let power = actions.run("sysop.power.reboot").unwrap();
        assert_eq!(power.status, "ok");
        assert_eq!(output(&power)["status"], "accepted");

        let missing = actions.run("sysop.packages.update:").unwrap();
        assert_eq!(missing.status, "rejected");
    }

    /// Risk: a name read as an option or a second command gives whoever
    /// reaches the Hub more than the listed actions.
    #[test]
    fn refuses_anything_outside_the_table() {
        for bad in [
            "sysop.",
            "sysop.power.reboot:now",
            "sysop.power.halt",
            "sysop.process.kill:1:kill",
            "sysop.service.restart",
            "sysop.service.restart:",
            "sysop.service.enable:nginx.service",
            "sysop.service.restart:nginx\nid",
            "sysop.packages.install:",
            "sysop.packages.install:-o=x",
            "sysop.packages.remove:nginx",
            "sysop.packages.install:nginx,$(id)",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
        for bad in ["--help", "nginx ssh", "nginx;id", "MSSQL$X"] {
            assert!(!is_service_name(bad, false), "{bad:?}");
        }
        // Risk: services that Windows itself lists cannot be started or stopped.
        for good in ["W32Time", "Bonjour Service", "MSSQL$SQLEXPRESS"] {
            assert!(is_service_name(good, true), "{good:?}");
        }
        for bad in ["", "a/b", "a\\b", "a\nb"] {
            assert!(!is_service_name(bad, true), "{bad:?}");
        }
        let update = parse("sysop.packages.update:openssl,libstdc++6").unwrap();
        assert_eq!(update.payload["packages"], json!(["openssl", "libstdc++6"]));
        assert!(actions().run("uptime").is_none());
    }

    /// Risk: one long package list exceeds the frame limit and drops the
    /// device's connection each time someone opens the page.
    #[test]
    fn long_lists_fit_one_frame() {
        let row = json!({ "name": "x".repeat(200), "version": "1" });
        let mut answer = Map::new();
        answer.insert("packages".to_owned(), json!(vec![row; 3000]));
        let reply = list_reply(answer);
        assert!(reply.output.len() <= MAX_LIST_BYTES);
        assert_eq!(output(&reply)["total"], 3000);
        assert_eq!(output(&reply)["truncated"], true);
    }
}
