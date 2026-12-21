//! Help and version text printers for `labtether-agent-rs` CLI commands.

use std::io::Write;

use labtether_agent_config::Settings;
use labtether_agent_config::agent_settings::definitions;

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
    let _ = writeln!(out, "  healthcheck Probe the local agent /healthz endpoint");
    let _ = writeln!(out, "  help        Show this help message");
    let _ = writeln!(out);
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
        _ => {
            let _ = writeln!(out, "unknown command: {command}");
            let _ = writeln!(out);
            let _ = writeln!(out, "Available commands: settings, identity");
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
        "  labtether-agent-rs settings wizard                      Interactive setup wizard"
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
