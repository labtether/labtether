//! Help and version text printers for `labtether-agent-rs` CLI commands.

use std::io::Write;

use labtether_agent_config::Settings;
use labtether_agent_config::agent_settings::definitions;

const STATUS_HELP: &str = "\
Show whether this device is connected to its Hub.

Usage:
  labtether-agent-rs status                    Device, Hub, connection and last error
  labtether-agent-rs status --wait <seconds>   Wait for the connection first

Exits 0 when connected, 1 when not. With --wait it exits 3 when the Hub refuses
this device.
";

const TRUST_HUB_HELP: &str = "\
Save the Hub's CA certificate, only if it has the fingerprint you give.
The Hub prints the fingerprint in its log.

Usage:
  labtether-agent-rs trust-hub --hub-url <url> --fingerprint <sha256> --out <file>
";

const UPDATE_HELP: &str = "\
Update this agent to the version that its Hub offers.
The agent checks the signature of LabTether first, and goes back to the earlier
version when the new one does not connect to the Hub.

Usage:
  labtether-agent-rs update                  Install a newer version
  labtether-agent-rs update --allow-older    Also go back to an older version

Settings in agent.env:
  LABTETHER_UPDATES=on       Updates by hand and automatically (default)
  LABTETHER_UPDATES=manual   Only updates that a person starts
  LABTETHER_UPDATES=off      No updates
";

const CONFIGURE_HELP: &str = "\
Change a setting of this agent and start it again. Needs administrator rights.
What the Hub does on this device at that moment ends.

Usage:
  labtether-agent-rs configure LABTETHER_REMOTE_VIEW=off|ask|on
      Who may see the screen of this device: nobody, people you allow each
      time, or everybody with access to this device on the Hub
  labtether-agent-rs configure LABTETHER_UPDATES=on|manual
      Install updates of LabTether by themselves, or only when a person asks

It ends when the agent runs again. Exits 1 when something went wrong.
Other settings are in agent.env.
";

const RESTART_HELP: &str = "\
Stop the agent and start it again. Needs administrator rights.
What the Hub does on this device at that moment ends.

Usage:
  labtether-agent-rs restart
";

#[cfg(unix)]
const APP_HELP: &str = "\
Install or remove the LabTether Agent app of this device. Needs administrator rights.
install-agent.sh uses it.

Usage:
  labtether-agent-rs app install <file>   Put the app of a release in its place, and
                                          start it with the session of each person
  labtether-agent-rs app keep             Only start the app that is there already
  labtether-agent-rs app remove           Remove the app
  labtether-agent-rs app wanted           Exit 0 when this device has a desktop or the app
";

const HEALTHCHECK_HELP: &str = "\
Exit 0 when the agent is healthy, 1 when not. Used by the container image.
With a v3 Hub it checks the connection, otherwise the local /healthz address.

Usage:
  labtether-agent-rs healthcheck [--timeout-secs <seconds>]
";

const SCREEN_HELP: &str = "\
Show the screen of this session to people who have access to this device on the Hub.
It starts with each session and shows nothing until LABTETHER_REMOTE_VIEW in the
settings of the agent is 'ask' or 'on'.

Usage:
  labtether-agent-rs screen
";

pub(crate) fn print_version<W: Write>(settings: &Settings, out: &mut W) {
    let version = settings.version.trim();
    let version = if version.is_empty() { "dev" } else { version };
    let _ = writeln!(out, "labtether-agent-rs {version}");
}

pub(crate) fn print_top_level_help<W: Write>(settings: &Settings, out: &mut W) {
    print_version(settings, out);
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "LabTether endpoint agent for telemetry, remote access, and automation."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "Usage:");
    let _ = writeln!(
        out,
        "  labtether-agent-rs                         Start the agent daemon"
    );
    let _ = writeln!(
        out,
        "  labtether-agent-rs <command> [options]     Run a CLI command"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "Commands:");
    let _ = writeln!(
        out,
        "  settings    Manage agent settings (show, set, wizard, test)"
    );
    let _ = writeln!(
        out,
        "  identity    Show device identity and key fingerprint"
    );
    let _ = writeln!(
        out,
        "  status      Show the Hub, the connection and the last error"
    );
    let _ = writeln!(
        out,
        "  configure   Change who may see the screen, or how updates are installed"
    );
    let _ = writeln!(out, "  restart     Stop the agent and start it again");
    let _ = writeln!(
        out,
        "  trust-hub   Save the Hub's CA after checking its fingerprint"
    );
    let _ = writeln!(
        out,
        "  update      Update this agent to the version of its Hub"
    );
    let _ = writeln!(
        out,
        "  healthcheck Exit 0 when the agent is healthy (for containers)"
    );
    let _ = writeln!(
        out,
        "  screen      Show the screen of this session (starts by itself)"
    );
    let _ = writeln!(out, "  help        Show this help message");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "To connect this device to a Hub, run 'labtether-agent-rs settings wizard'."
    );
    let _ = writeln!(
        out,
        "Run 'labtether-agent-rs help <command>' for detailed usage of a command."
    );
}

pub(crate) fn print_subcommand_help<W: Write>(
    settings: &Settings,
    command: &str,
    out: &mut W,
) -> i32 {
    match command.trim().to_ascii_lowercase().as_str() {
        "settings" => {
            print_settings_help(settings, out);
            0
        }
        "identity" => {
            print_identity_help(settings, out);
            0
        }
        "status" => {
            let _ = out.write_all(STATUS_HELP.as_bytes());
            0
        }
        "configure" => {
            let _ = out.write_all(CONFIGURE_HELP.as_bytes());
            0
        }
        #[cfg(unix)]
        "app" => {
            let _ = out.write_all(APP_HELP.as_bytes());
            0
        }
        "restart" => {
            let _ = out.write_all(RESTART_HELP.as_bytes());
            0
        }
        "trust-hub" => {
            let _ = out.write_all(TRUST_HUB_HELP.as_bytes());
            0
        }
        "screen" => {
            let _ = out.write_all(SCREEN_HELP.as_bytes());
            0
        }
        "update" => {
            let _ = out.write_all(UPDATE_HELP.as_bytes());
            0
        }
        "healthcheck" => {
            let _ = out.write_all(HEALTHCHECK_HELP.as_bytes());
            0
        }
        _ => {
            let _ = writeln!(out, "unknown command: {command}");
            let _ = writeln!(out);
            let _ = writeln!(
                out,
                "Available commands: settings, identity, status, configure, restart, trust-hub, screen, update, healthcheck"
            );
            1
        }
    }
}

pub(crate) fn print_settings_help<W: Write>(settings: &Settings, out: &mut W) {
    let _ = writeln!(out, "Manage agent settings.");
    let _ = writeln!(out);
    let _ = writeln!(out, "Usage:");
    let _ = writeln!(
        out,
        "  labtether-agent-rs settings show                        Show current settings as JSON"
    );
    let _ = writeln!(
        out,
        "  labtether-agent-rs settings set <key> <value>           Set a single setting"
    );
    let _ = writeln!(
        out,
        "  labtether-agent-rs settings wizard                      Set the Hub, token and other settings"
    );
    let _ = writeln!(
        out,
        "  labtether-agent-rs settings test docker [endpoint]      Test Docker endpoint connectivity"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "Settings file:");
    let _ = writeln!(out, "  {}", settings.settings_file.display());
    let _ = writeln!(out);
    let _ = writeln!(out, "Available setting keys:");
    for def in definitions() {
        if def.default_value.is_empty() {
            let _ = writeln!(out, "  {:<50} {}", def.key, def.description);
        } else {
            let _ = writeln!(
                out,
                "  {:<50} {} (default: {})",
                def.key, def.description, def.default_value
            );
        }
    }
}

pub(crate) fn print_identity_help<W: Write>(settings: &Settings, out: &mut W) {
    let _ = writeln!(out, "Show device identity and key fingerprint.");
    let _ = writeln!(out);
    let _ = writeln!(out, "Usage:");
    let _ = writeln!(
        out,
        "  labtether-agent-rs identity              Show device identity (default)"
    );
    let _ = writeln!(
        out,
        "  labtether-agent-rs identity show         Show device identity"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "Key files:");
    let _ = writeln!(
        out,
        "  Private key:   {}",
        settings.device_key_file.display()
    );
    let _ = writeln!(
        out,
        "  Public key:    {}",
        settings.device_public_key_file.display()
    );
    let _ = writeln!(
        out,
        "  Fingerprint:   {}",
        settings.device_fingerprint_file.display()
    );
}
