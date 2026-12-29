use std::sync::mpsc;

use labtether_agent_core::v3_loop::{V3CommandExecutor, V3StackService};
use labtether_protocol::{StackRefusal, StackReply, StackRequest};

use super::quiet::{Next, next, work_limit};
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

#[derive(Default)]
struct Echo {
    stacks: Option<Arc<SlowStacks>>,
}

impl V3CommandExecutor for Echo {
    fn execute(&self, command: CommandRequestData) -> AgentCommandReply {
        AgentCommandReply {
            status: "ok".to_owned(),
            output: command.command,
            exit_code: Some(0),
        }
    }

    fn stacks(&self) -> Option<Arc<dyn V3StackService>> {
        let stacks = Arc::clone(self.stacks.as_ref()?);
        Some(stacks)
    }
}

/// Every Compose run lasts until the test lets it end.
struct SlowStacks(Mutex<mpsc::Receiver<()>>);

impl V3StackService for SlowStacks {
    fn look(&self) {}

    fn is_available(&self) -> bool {
        true
    }

    fn answer(&self, _: StackRequest) -> StackReply {
        self.0.lock().unwrap().recv().unwrap();
        StackReply::Ran {
            ok: true,
            output: String::new(),
        }
    }
}

/// Risk: a package update starts just before the agent restarts and is cut off, or a device
/// whose agent cannot be updated says that it was.
#[test]
fn a_restarting_agent_takes_no_new_command() {
    let settings = Environment::from_pairs([("LABTETHER_UPDATES", "off")]);
    let updates = AgentUpdates::begin(&settings, "3.0.0");
    let commands = updates.commands(Echo::default());
    let run = |text: &str| {
        commands.execute(CommandRequestData {
            command: text.to_owned(),
            ..CommandRequestData::default()
        })
    };
    assert_eq!(run("hostname").output, "hostname");
    assert_eq!(run("sysop.agent.update:3.0.1:a1").status, "error");
    assert_eq!(updates.capabilities(), None);

    updates.shared.restarting.store(true, Ordering::SeqCst);
    let refused = run("sysop.packages.update:");
    assert_eq!(refused.status, "error");
    assert!(refused.output.contains("restarts for an update"));
}

/// Risk: an update cuts off work, or a terminal that somebody forgot keeps a device on an old
/// agent for ever.
#[test]
fn work_is_never_cut_off_and_open_terminals_only_after_a_while() {
    let minutes = |count: u64| Duration::from_secs(count * 60);
    let limit = work_limit(&Environment::default());
    let next = |is_busy, sessions, waited| next(is_busy, sessions, waited, limit);
    assert_eq!(next(false, 0, minutes(0)), Next::Restart);
    assert_eq!(next(false, 2, minutes(4)), Next::Wait(Waits::Sessions));
    assert_eq!(next(false, 2, minutes(5)), Next::Restart);
    assert_eq!(next(true, 2, minutes(29)), Next::Wait(Waits::Work));
    assert_eq!(next(true, 0, minutes(30)), Next::GiveUp);
}

/// Risk: the agent restarts in the middle of a Compose run, which leaves a stack half done, or
/// starts one that it cuts off a second later.
#[test]
fn an_update_waits_for_a_compose_run() {
    let (end, ended) = mpsc::channel();
    let device = Echo {
        stacks: Some(Arc::new(SlowStacks(Mutex::new(ended)))),
    };
    let updates = AgentUpdates::begin(&Environment::default(), "3.0.0");
    let shared = Arc::clone(&updates.shared);
    let offered = updates.commands(device).stacks().unwrap();
    let start = || StackRequest::Start {
        name: "media".to_owned(),
        registries: Vec::new(),
    };
    let run = {
        let offered = Arc::clone(&offered);
        thread::spawn(move || offered.answer(start()))
    };
    while shared.working.load(Ordering::SeqCst) == 0 {
        thread::yield_now();
    }
    let update = {
        let shared = Arc::clone(&shared);
        thread::spawn(move || shared.wait_until_quiet(&Echo::default()))
    };
    thread::sleep(Duration::from_millis(300));
    assert!(!update.is_finished());
    assert_eq!(*shared.waits.lock().unwrap(), Some(Waits::Work));

    end.send(()).unwrap();
    assert!(matches!(run.join(), Ok(StackReply::Ran { ok: true, .. })));
    assert_eq!(update.join().unwrap(), Ok(0));
    let refused = offered.answer(start());
    let StackReply::Refused { code, .. } = refused else {
        panic!("a Compose run starts while the agent restarts");
    };
    assert_eq!(code, StackRefusal::Busy);
}
