//! Written commands of a v3 Hub, with programs that the test made.

use super::*;
use crate::tests::fakebin::{FakeBin, serial};

const FILE: &str = "/etc/labtether/agent.env";

fn commands(bin: &FakeBin, blocked: &[&str]) -> DeviceCommands {
    DeviceCommands::new(&Commands::new(bin.policy(blocked)), FILE.to_owned())
}

fn run(commands: &DeviceCommands, command: &str) -> AgentCommandReply {
    commands.run(command, 5, &CommandStop::default())
}

/// Risk: a command that this device does not allow runs, or the person is not told which
/// setting to change.
#[test]
fn a_refused_command_does_not_start_and_names_the_setting() {
    let _serial = serial();
    let bin = FakeBin::new();
    for name in ["zpool", "cat", "uptime"] {
        bin.program(name, "echo started");
    }
    let commands = commands(&bin, &["uptime"]);
    for (command, words) in [
        (
            "zpool status -x",
            "add the command to LABTETHER_SHELL_COMMAND_ALLOWLIST_PREFIXES and zpool to \
             LABTETHER_EXEC_ALLOWED_BINARIES in /etc/labtether/agent.env",
        ),
        ("uptime", "LABTETHER_EXEC_BLOCKED_BINARIES"),
        (
            "cat /etc/shadow",
            "Reading /etc/shadow is not allowed here.",
        ),
        ("cat /etc/hosts > /tmp/a", "No shell reads the command"),
        ("cat reboot", "always blocked: shutdown, reboot"),
        ("rm -rf /", "LABTETHER_SHELL_COMMAND_BLOCKED_SUBSTRINGS"),
    ] {
        let reply = run(&commands, command);
        assert_eq!(reply.status, "rejected", "{command}");
        assert_eq!(reply.exit_code, Some(126), "{command}");
        assert!(reply.output.contains(words), "{command}: {}", reply.output);
    }
    for name in ["zpool", "cat", "uptime"] {
        assert_eq!(bin.calls(name), None, "{name} started");
    }
}

/// Risk: a failed command counts as done, or a command sees the token of the agent.
#[test]
fn an_allowed_command_gives_its_own_result_and_sees_no_secret() {
    let _serial = serial();
    let bin = FakeBin::new();
    bin.program("df", "echo \"got $*\"");
    bin.program("ls", "echo 'no such folder' >&2; exit 2");
    bin.program("du", "echo started; exec /bin/sleep 5");
    let commands = commands(&bin, &[]);

    let done = run(&commands, "df -h '/mnt/two words'");
    let want = ("ok", "got -h /mnt/two words", Some(0));
    assert_eq!((&*done.status, &*done.output, done.exit_code), want);
    let environment = bin.env("df").join("\n");
    assert!(environment.contains("PATH="), "{environment}");
    assert!(!environment.contains("LABTETHER"), "{environment}");

    let failed = run(&commands, "ls /nowhere");
    let want = ("failed", "no such folder", Some(2));
    assert_eq!((&*failed.status, &*failed.output, failed.exit_code), want);

    let slow = commands.run("du -s /", 1, &CommandStop::default());
    assert_eq!((&*slow.status, slow.exit_code), ("timed_out", None));
    assert!(slow.output.starts_with("started"), "{}", slow.output);

    let missing = run(&commands, "free");
    assert_eq!(missing.output, "free was not found on this device.");
    assert_eq!(missing.exit_code, Some(127));
}

/// Risk: a command goes on, with nobody to end it, after the agent stopped or lost the Hub.
#[test]
fn a_stop_ends_the_command_and_what_it_started() {
    let _serial = serial();
    let bin = FakeBin::new();
    bin.program("du", "/bin/sleep 30 & echo $!; wait");
    let commands = commands(&bin, &[]);
    let stop = CommandStop::default();
    let from = Instant::now();
    let reply = std::thread::scope(|scope| {
        let running = scope.spawn(|| commands.run("du -s /", 20, &stop));
        while bin.calls("du").is_none() {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(200));
        stop.stop();
        running.join().unwrap()
    });
    assert_eq!((&*reply.status, reply.exit_code), ("stopped", None));
    assert!(from.elapsed() < Duration::from_secs(10));
    let child = reply.output.lines().next().unwrap();
    let alive = || {
        let stat = std::fs::read_to_string(format!("/proc/{child}/stat"));
        stat.is_ok_and(|stat| !stat.contains(") Z "))
    };
    while alive() {
        assert!(
            from.elapsed() < Duration::from_secs(10),
            "{child} still runs"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(commands.run("du -s /", 20, &stop).status, "stopped");
    assert_eq!(bin.calls("du").unwrap().len(), 1);
}
