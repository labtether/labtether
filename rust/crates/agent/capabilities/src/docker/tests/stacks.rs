//! Compose stacks for a v3 Hub, with a stand-in engine and a stand-in `docker`.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use labtether_agent_config::{Environment, HostFacts, load};
use labtether_agent_core::v3_loop::V3StackService;
use labtether_agent_security::CommandPolicy;
use labtether_protocol::{ComposeText, DeviceStack, StackRefusal, StackReply, StackRequest};

use super::Folder;
use super::engine::{Reply, StandIn};
use crate::docker::stacks::HubStacks;
use crate::docker::transport::EngineEndpoint;

/// Writes down how it is called. `config` refuses a file that says "wrong", and `up` one that
/// says "gone".
const DOCKER: &str = r#"#!/bin/sh
if [ "$1 $2" = "compose version" ]; then echo "Docker Compose version v5.0.0"; exit 0; fi
echo "$*" >> "@DIR@/calls"
file=; action=
while [ $# -gt 0 ]; do
  case "$1" in
    --host|--project-directory|-p) shift ;;
    -f) shift; file=$1 ;;
    compose) ;;
    *) action=$1; break ;;
  esac
  shift
done
text=; [ -z "$file" ] || while read -r line || [ -n "$line" ]; do text="$text $line"; done < "$file"
case "$action $text" in
  config*wrong*) echo "$file: services must be a mapping"; exit 1 ;;
  up*gone*) echo "manifest unknown"; exit 1 ;;
esac
echo "$action done"
"#;

struct Device {
    folder: Folder,
    stacks: HubStacks,
    _engine: StandIn,
}

impl Device {
    /// It has one stack that somebody made by hand.
    fn new() -> Self {
        let rows = r#"[{"Id":"c1","Names":["/media-app-1"],"Image":"media:1","State":"running",
            "Status":"Up 2 hours","Labels":{"com.docker.compose.project":"media",
            "com.docker.compose.project.working_dir":"/srv/media",
            "com.docker.compose.project.config_files":"/srv/media/compose.yml"}}]"#;
        let engine = StandIn::start(
            "stacks",
            vec![
                ("/_ping".into(), Reply::ok("OK")),
                ("/containers/json?all=1".into(), Reply::ok(rows)),
            ],
        );
        let folder = Folder::new("stacks", &BTreeMap::new());
        let dir = folder.path().display().to_string();
        let docker = folder.path().join("docker");
        std::fs::write(&docker, DOCKER.replace("@DIR@", &dir)).unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = Environment::from_pairs([
            ("PATH".to_owned(), dir.clone()),
            ("LABTETHER_TOKEN_FILE".to_owned(), format!("{dir}/token")),
            (
                "LABTETHER_AGENT_SETTINGS_FILE".to_owned(),
                format!("{dir}/config.json"),
            ),
        ]);
        let host = HostFacts {
            hostname: "nas01".into(),
            version: "0.1.0".into(),
        };
        let settings = load(&env, &host).unwrap().settings;
        let policy = CommandPolicy::new(&settings.command_security, &env);
        let endpoint = EngineEndpoint::unix(engine.socket.clone());
        let stacks = HubStacks::with(endpoint, Arc::new(policy), folder.path().join("stacks"));
        Self {
            folder,
            stacks,
            _engine: engine,
        }
    }

    fn deploy(&self, name: &str, text: &str, replace: bool) -> StackReply {
        self.stacks.answer(StackRequest::Deploy {
            name: name.to_owned(),
            text: ComposeText(text.to_owned()),
            replace,
            version: None,
        })
    }

    /// Its text and the version of it.
    fn read(&self, name: &str) -> (String, String) {
        let name = name.to_owned();
        match self.stacks.answer(StackRequest::Text { name }) {
            StackReply::Text { text, version } => (text.0, version),
            other => panic!("no text: {other:?}"),
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        let folder = self.folder.path().join("stacks").join(name);
        folder.join("docker-compose.yml")
    }

    /// What `docker` was asked for since the last time.
    fn calls(&self) -> Vec<String> {
        let path = self.folder.path().join("calls");
        let calls = std::fs::read_to_string(&path).unwrap_or_default();
        let _ = std::fs::remove_file(path);
        calls.lines().map(str::to_owned).collect()
    }

    fn list(&self) -> Vec<DeviceStack> {
        match self.stacks.answer(StackRequest::List) {
            StackReply::Stacks { stacks } => stacks,
            other => panic!("no list: {other:?}"),
        }
    }
}

fn ran(reply: StackReply) -> (bool, String) {
    match reply {
        StackReply::Ran { ok, output } => (ok, output),
        other => panic!("Compose did not run: {other:?}"),
    }
}

fn refusal(reply: StackReply) -> StackRefusal {
    match reply {
        StackReply::Refused { code, .. } => code,
        other => panic!("not refused: {other:?}"),
    }
}

// Fault: a change that Compose cannot carry out leaves the stack broken or loses the text that
// worked, a new stack that failed leaves something behind, or its reason is lost.
#[test]
fn a_broken_change_brings_the_old_stack_back() {
    let device = Device::new();
    const GOOD: &str = "services:\n  app:\n    image: web:1\n";
    let (ok, output) = ran(device.deploy("web", GOOD, false));
    assert!(ok, "{output}");
    let folder = device.folder.path().join("stacks/web");
    let folder = folder.display();
    let up = format!(
        "compose --project-directory {folder} -p web -f {folder}/docker-compose.yml \
         up --detach --remove-orphans"
    );
    assert!(device.calls().iter().any(|call| call.ends_with(&up)));
    let mode = std::fs::metadata(device.file("web")).unwrap().permissions();
    assert_eq!(mode.mode() & 0o777, 0o600, "the text can hold passwords");

    // Compose refuses the text: nothing is touched, and the path of the agent stays out.
    let (ok, output) = ran(device.deploy("web", "wrong", true));
    assert_eq!(
        (ok, output.as_str()),
        (false, "docker-compose.yml: services must be a mapping")
    );
    assert!(!device.calls().iter().any(|call| call.contains(" up ")));

    let (ok, output) = ran(device.deploy("web", "gone", true));
    assert!(!ok && output.starts_with("manifest unknown"), "{output}");
    assert!(output.ends_with("The stack is back as it was before."));
    assert_eq!(std::fs::read_to_string(device.file("web")).unwrap(), GOOD);
    let ups = device.calls();
    assert_eq!(ups.iter().filter(|call| call.contains(" up ")).count(), 2);
    let stacks = device.list();
    let web = stacks.iter().find(|stack| stack.name == "web").unwrap();
    assert_eq!(web.last_run.as_ref().unwrap().ok, Some(false));

    let (ok, output) = ran(device.deploy("new", "gone", false));
    assert!(!ok && output.ends_with("Nothing of the stack is left."));
    assert!(!device.file("new").exists());
    assert!(!device.list().iter().any(|stack| stack.name == "new"));
    let name = "new".to_owned();
    let told = ran(device.stacks.answer(StackRequest::Output { name }));
    assert_eq!(told, (false, output), "the Hub can still ask why");
    let left = std::fs::read_dir(device.folder.path().join("stacks")).unwrap();
    let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["web"], "no folder of a check stays");
}

// Fault: two people edit one stack, and the second one takes back what the first one changed
// without knowing it, or a stack that was removed meanwhile comes back.
#[test]
fn a_text_that_changed_meanwhile_is_not_replaced() {
    let device = Device::new();
    let change = |text: &str, version: &str| {
        device.stacks.answer(StackRequest::Deploy {
            name: "web".to_owned(),
            text: ComposeText(text.to_owned()),
            replace: true,
            version: Some(version.to_owned()),
        })
    };
    assert!(ran(device.deploy("web", "one", false)).0);
    let (_, seen) = device.read("web");
    assert!(ran(change("two", &seen)).0);
    device.calls();
    assert_eq!(refusal(change("three", &seen)), StackRefusal::Changed);
    assert_eq!(device.calls(), Vec::<String>::new());
    let (text, now) = device.read("web");
    assert_eq!(text, "two");
    assert!(ran(change("three", &now)).0);

    let (_, seen) = device.read("web");
    let remove = StackRequest::Remove {
        name: "web".to_owned(),
        volumes: false,
    };
    assert!(ran(device.stacks.answer(remove)).0);
    assert_eq!(refusal(change("four", &seen)), StackRefusal::NotFound);
    assert!(!device.file("web").exists());
}

// Fault: a stack that somebody made by hand is overwritten or updated from a file the agent
// does not have, or a name leads out of the folder of the agent.
#[test]
fn a_stack_made_elsewhere_keeps_its_file() {
    let device = Device::new();
    let named = |name: &str| device.list().into_iter().find(|stack| stack.name == name);
    let media = named("media").unwrap();
    assert!(!media.managed);
    assert_eq!(media.file, "/srv/media/compose.yml");
    let text = "services: {}";
    for replace in [false, true] {
        let refused = refusal(device.deploy("media", text, replace));
        assert_eq!(refused, StackRefusal::Foreign);
    }
    let name = || "media".to_owned();
    for request in [
        StackRequest::Update { name: name() },
        StackRequest::Text { name: name() },
    ] {
        assert_eq!(
            refusal(device.stacks.answer(request)),
            StackRefusal::Foreign
        );
    }
    assert_eq!(device.calls(), Vec::<String>::new());
    assert!(!device.file("media").exists());

    // It can be stopped by its name. Compose is not pointed at any file.
    assert!(ran(device.stacks.answer(StackRequest::Stop { name: name() })).0);
    let calls = device.calls();
    assert!(calls[0].ends_with(" compose -p media stop"), "{calls:?}");

    assert!(ran(device.deploy("web", text, false)).0);
    assert_eq!(
        refusal(device.deploy("web", text, false)),
        StackRefusal::Exists
    );
    for bad in ["../web", ".check-1", "Web", "", "-p"] {
        assert_eq!(
            refusal(device.deploy(bad, text, true)),
            StackRefusal::Invalid
        );
    }
}
