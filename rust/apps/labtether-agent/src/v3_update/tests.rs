use std::sync::mpsc;

use labtether_agent_core::v3_loop::V3CommandExecutor;
use labtether_protocol::{StackRefusal, StackReply, StackRequest};

use super::stacks::close;
use super::*;

/// Risk: a Hub asks for more than a version: a path, an older version, or an automatic update
/// that looks like one a person started.
#[test]
fn a_request_names_a_version_and_nothing_else() {
    let by_hand = Request::parse("3.0.1:a1b2").unwrap();
    assert!(!by_hand.automatic && !by_hand.wanted.0.allow_older);
    assert_eq!(by_hand.wanted.version(), "3.0.1");
    assert!(Request::parse("3.0.1:a1b2:auto").unwrap().automatic);
    for bad in [
        "",
        "3.0.1",
        "3.0.1:",
        ":a1",
        "../3.0.1:a1",
        "3.0.1:a1:allow-older",
        "3.0.1:a1:auto:x",
        "3.0.1:a 1",
        "https://192.0.2.10/a:a1",
    ] {
        assert_eq!(Request::parse(bad), None, "{bad:?}");
    }
}

struct Echo;

impl V3CommandExecutor for Echo {
    fn execute(&self, command: CommandRequestData) -> AgentCommandReply {
        AgentCommandReply {
            status: "ok".to_owned(),
            output: command.command,
            exit_code: Some(0),
        }
    }
}

/// Risk: a package update starts just before the agent restarts and is cut off, or a device
/// whose agent cannot be updated says that it was.
#[test]
fn a_restarting_agent_takes_no_new_command() {
    let settings = Environment::from_pairs([("LABTETHER_UPDATES", "off")]);
    let updates = AgentUpdates::begin(&settings, "3.0.0");
    let commands = updates.commands(Echo);
    let run = |text: &str| {
        commands.execute(CommandRequestData {
            command: text.to_owned(),
            ..CommandRequestData::default()
        })
    };
    assert_eq!(run("hostname").output, "hostname");
    assert_eq!(run("sysop.agent.update:3.0.1:a1").status, "error");
    assert_eq!(updates.capabilities(), None);

    updates.shared.restarting.send_replace(true);
    let refused = run("sysop.packages.update:");
    assert_eq!(refused.status, "error");
    assert!(refused.output.contains("restarts for an update"));
}

/// Runs Compose until it is told to end.
struct Slow {
    started: mpsc::SyncSender<()>,
    end: Mutex<mpsc::Receiver<()>>,
}

impl V3StackService for Slow {
    fn look(&self) {}

    fn is_available(&self) -> bool {
        true
    }

    fn answer(&self, _request: StackRequest) -> StackReply {
        self.started.send(()).unwrap();
        self.end.lock().unwrap().recv().unwrap();
        StackReply::Ran {
            ok: true,
            output: String::new(),
        }
    }
}

/// Risk: an update restarts the agent while Compose replaces the containers of a stack, and
/// the stack stays half changed.
#[test]
fn an_update_and_a_change_of_a_stack_do_not_overlap() {
    let (started, has_started) = mpsc::sync_channel(4);
    let (tell, end) = mpsc::channel();
    let gate = Arc::new(StackGate::default());
    let end = Mutex::new(end);
    let stacks = Arc::new(GatedStacks {
        inner: Arc::new(Slow { started, end }),
        gate: Arc::clone(&gate),
    });
    let name = || "web".to_owned();
    let change = {
        let stacks = Arc::clone(&stacks);
        thread::spawn(move || stacks.answer(StackRequest::Update { name: name() }))
    };
    has_started.recv().unwrap();
    assert!(close(&gate, Duration::ZERO).is_err(), "Compose runs");
    tell.send(()).unwrap();
    assert!(matches!(
        change.join().unwrap(),
        StackReply::Ran { ok: true, .. }
    ));

    let closed = close(&gate, Duration::from_secs(20)).unwrap();
    let refused = stacks.answer(StackRequest::Stop { name: name() });
    let is_busy = |reply| {
        let busy = StackRefusal::Busy;
        matches!(reply, StackReply::Refused { code, .. } if code == busy)
    };
    assert!(is_busy(refused));
    // An update that did not work out opens it again.
    drop(closed);
    tell.send(()).unwrap();
    assert!(!is_busy(stacks.answer(StackRequest::Stop { name: name() })));
}
