//! Real shells behind a link, with the test in the place of the Hub.

use std::time::{Duration, Instant};

use data_encoding::BASE64;
use labtether_agent_config::{Environment, HostFacts, load};
use labtether_agent_platform::process_handle::ProcessHandle;

use super::*;

const LIMIT: Duration = Duration::from_secs(10);

fn policy(extra: &[(&str, &str)]) -> Arc<CommandPolicy> {
    let mut pairs = vec![("PATH", "/usr/local/bin:/usr/bin:/bin")];
    pairs.extend_from_slice(extra);
    let env = Environment::from_pairs(pairs);
    let host = HostFacts {
        hostname: "nas01".into(),
        version: "0.1.0".into(),
    };
    let settings = load(&env, &host).unwrap().settings;
    Arc::new(CommandPolicy::new(&settings.command_security, &env))
}

struct Hub {
    link: Option<Box<dyn V3TerminalLink>>,
    frames: mpsc::Receiver<AgentWsFrame>,
    output: Vec<u8>,
    closed: Option<String>,
    started: bool,
}

impl Hub {
    /// Opens the shell `term-1` of 80 by 24.
    fn open() -> Self {
        let (sender, frames) = mpsc::channel(64);
        let shells = HubTerminals::new(policy(&[])).expect("a shell is allowed here");
        let mut hub = Self {
            link: Some(shells.connect(sender)),
            frames,
            output: Vec::new(),
            closed: None,
            started: false,
        };
        hub.send(AgentWsFrame::TerminalStart {
            session_id: "term-1".to_owned(),
            cols: 80,
            rows: 24,
            serial_device: None,
            baud_rate: None,
        });
        // As the Hub does: nothing is typed before the shell runs.
        assert!(hub.read(LIMIT, |hub| hub.started));
        hub
    }

    fn send(&self, frame: AgentWsFrame) {
        self.link.as_ref().expect("connected").receive(frame);
    }

    fn type_text(&self, text: &str) {
        self.send(AgentWsFrame::TerminalChunk {
            session_id: "term-1".to_owned(),
            data: BASE64.encode(text.as_bytes()),
        });
    }

    fn ack(&self, bytes: usize) {
        self.send(AgentWsFrame::TerminalAck {
            session_id: "term-1".to_owned(),
            bytes: bytes as u64,
        });
    }

    /// Reads until `done`, or until nothing came for `quiet`.
    fn read(&mut self, quiet: Duration, mut done: impl FnMut(&Self) -> bool) -> bool {
        let mut last = Instant::now();
        while last.elapsed() < quiet {
            match self.frames.try_recv() {
                Ok(AgentWsFrame::TerminalChunk { data, .. }) => {
                    let bytes = BASE64.decode(data.as_bytes()).unwrap();
                    assert_eq!(bytes.len() as u64, decoded_len(&data));
                    self.output.extend(bytes);
                    last = Instant::now();
                }
                Ok(AgentWsFrame::TerminalClose { reason, .. }) => self.closed = Some(reason),
                Ok(AgentWsFrame::TerminalStarted { .. }) => self.started = true,
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
            if done(self) {
                return true;
            }
        }
        false
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.output).into_owned()
    }
}

/// Risk: a program that prints without end fills the memory of the Hub, or
/// the shell hangs for good once its window was full.
#[test]
fn output_waits_for_the_person_and_goes_on_after() {
    let mut hub = Hub::open();
    hub.type_text("yes labtether\n");
    let window = WINDOW_BYTES as usize;
    hub.read(Duration::from_secs(1), |hub| hub.output.len() > window);
    let first = hub.output.len();
    assert!(first <= window, "{first} bytes without an answer");
    assert!(first > window / 2, "only {first} bytes came");

    hub.ack(first);
    assert!(hub.read(LIMIT, |hub| hub.output.len() > first + window / 2));
    // Ctrl-C still reaches the program, and the prompt comes back.
    let before = hub.output.len();
    hub.ack(before - first);
    hub.type_text("\x03");
    hub.type_text("echo $((40 + 2))-done\n");
    let mut acked = before;
    while !hub.text().contains("42-done") {
        assert!(hub.read(LIMIT, |hub| hub.output.len() > acked), "stuck");
        hub.ack(hub.output.len() - acked);
        acked = hub.output.len();
    }
}

/// Risk: the Hub is gone or a person lost access, and their shell goes on
/// running as root because it ignores the hang-up.
#[test]
fn no_shell_outlives_its_connection() {
    let mut hub = Hub::open();
    hub.type_text("trap '' HUP; echo pid=$$; sleep 300\n");
    let pid_of = |text: &str| {
        text.split("pid=")
            .filter_map(|rest| rest.split(['\r', '\n']).next()?.parse::<u32>().ok())
            .last()
    };
    assert!(hub.read(LIMIT, |hub| pid_of(&hub.text()).is_some()));
    let pid = i64::from(pid_of(&hub.text()).unwrap());
    assert!(ProcessHandle::open(pid).is_ok());
    hub.link = None;
    let started = Instant::now();
    while ProcessHandle::open(pid).is_ok() {
        assert!(started.elapsed() < LIMIT, "the shell still runs");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Risk: `exit` seems to do nothing because a program in the background still
/// holds the terminal, and the ended shell counts against the limit for good.
#[test]
fn a_background_program_does_not_keep_an_ended_shell_open() {
    let mut hub = Hub::open();
    // Subshell avoids zsh's interactive CHECK_JOBS prompt while keeping the
    // background process attached to the PTY slave descriptor.
    hub.type_text("(sleep 20 &) && exit\n");
    assert!(hub.read(LIMIT, |hub| hub.closed.is_some()));
    assert_eq!(hub.closed.as_deref(), Some("shell exited"));
}

/// Risk: a device whose owner blocked shells still offers a terminal.
#[test]
fn a_device_that_blocks_shells_offers_no_terminal() {
    let blocked = policy(&[("LABTETHER_EXEC_BLOCKED_BINARIES", "bash,zsh,sh,ash,dash")]);
    assert!(HubTerminals::new(blocked).is_none());
}
