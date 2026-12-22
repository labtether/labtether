//! Local CLI commands (`settings`, `identity`, `help`, `--version`), ported
//! from Go's `internal/agentcore/settings_cli.go`.

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use labtether_agent_config::agent_settings::{
    KEY_ALLOW_REMOTE_OVERRIDES, KEY_DOCKER_ENABLED, KEY_DOCKER_ENDPOINT, KEY_FILES_ROOT_MODE,
    definition_by_key, format_values_json, install_env_vars, normalize_value_with_outbound,
    values_from_settings,
};
use labtether_agent_config::docker::DEFAULT_DOCKER_ENDPOINT;
use labtether_agent_config::{Environment, Settings, settings_file};
use labtether_agent_core::{fsutil, identity};

use crate::v3_setup;

use crate::cli_help::{
    print_identity_help, print_settings_help, print_subcommand_help, print_top_level_help,
    print_version,
};

/// Removes daemon host flags (`--console`) before dispatching CLI commands.
pub fn split_runtime_args(args: &[String]) -> (Vec<String>, bool) {
    let mut cli_args = Vec::with_capacity(args.len());
    let mut force_console = false;
    for arg in args {
        if arg.trim().eq_ignore_ascii_case("--console") {
            force_console = true;
            continue;
        }
        cli_args.push(arg.clone());
    }
    (cli_args, force_console)
}

/// Runs a local CLI command when `args` is non-empty. Returns `None` when no
/// CLI command was requested (start daemon normally).
pub fn handle(settings: &Settings, hub_env: &Environment, args: &[String]) -> Option<ExitCode> {
    if args.is_empty() {
        return None;
    }
    let mut stdout = io::stdout().lock();
    let mut stdin = io::stdin().lock();
    let code = run_with_io(settings, hub_env, args, &mut stdin, &mut stdout);
    Some(if code == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn run_with_io<R: BufRead, W: Write>(
    settings: &Settings,
    hub_env: &Environment,
    args: &[String],
    input: &mut R,
    out: &mut W,
) -> i32 {
    let cmd = args[0].trim().to_ascii_lowercase();
    match cmd.as_str() {
        "settings" => run_settings(settings, hub_env, &args[1..], input, out),
        "identity" => run_identity(settings, &args[1..], out),
        "-v" | "--version" => {
            print_version(settings, out);
            0
        }
        "help" | "-h" | "--help" => {
            if args.len() > 1 {
                print_subcommand_help(settings, &args[1], out)
            } else {
                print_top_level_help(settings, out);
                0
            }
        }
        _ => {
            let _ = writeln!(out, "unknown command: {}", args[0]);
            print_top_level_help(settings, out);
            1
        }
    }
}

fn normalize_for_cli(settings: &Settings, key: &str, raw: &str) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        let outbound = labtether_agent_security::Outbound::new(&settings.outbound);
        let check = |url: &str| outbound.validate_url(url);
        normalize_value_with_outbound(key, raw, Some(&check))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = settings;
        normalize_value_with_outbound(key, raw, None)
    }
}

fn save_settings_map(
    settings: &Settings,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let bytes = {
        let outbound = labtether_agent_security::Outbound::new(&settings.outbound);
        let check = |url: &str| outbound.validate_url(url);
        settings_file::encode_settings_file(values, Some(&check))?
    };
    #[cfg(not(target_os = "linux"))]
    let bytes = settings_file::encode_settings_file(values, None)?;
    fsutil::write_atomic(&settings.settings_file, &bytes, fsutil::PRIVATE)
        .map_err(|err| err.to_string())
}

fn run_settings<R: BufRead, W: Write>(
    settings: &Settings,
    hub_env: &Environment,
    args: &[String],
    input: &mut R,
    out: &mut W,
) -> i32 {
    if args.is_empty() {
        print_settings_help(settings, out);
        return 0;
    }
    match args[0].trim().to_ascii_lowercase().as_str() {
        "help" | "-h" | "--help" => {
            print_settings_help(settings, out);
            0
        }
        "show" => {
            let values = values_from_settings(settings);
            let _ = writeln!(out, "{}", format_values_json(&values));
            0
        }
        "set" => run_settings_set(settings, &args[1..], out),
        "wizard" => match v3_setup::wizard(hub_env, input, out) {
            Ok(saved) => {
                let code = run_settings_wizard(settings, input, out);
                if saved && code == 0 {
                    let _ = writeln!(out, "Then check the connection: labtether-agent-rs status");
                }
                code
            }
            Err(message) => {
                let _ = writeln!(out, "{message}");
                1
            }
        },
        "test" => run_settings_test(settings, &args[1..], out),
        _ => {
            let _ = writeln!(out, "unknown settings command: {}", args[0]);
            1
        }
    }
}

fn run_settings_set<W: Write>(settings: &Settings, args: &[String], out: &mut W) -> i32 {
    if args.len() < 2 {
        let _ = writeln!(out, "usage: labtether-agent-rs settings set <key> <value>");
        return 1;
    }
    let raw_key = args[0].trim();
    let value = args[1..].join(" ");
    let Some(def) = definition_by_key(raw_key) else {
        let _ = writeln!(out, "unknown setting key: {raw_key}");
        return 1;
    };
    let normalized = match normalize_for_cli(settings, def.key, value.trim()) {
        Ok(v) => v,
        Err(err) => {
            let _ = writeln!(out, "invalid value: {err}");
            return 1;
        }
    };
    let mut current = match settings_file::load_raw_map(&settings.settings_file) {
        Ok(map) => map,
        Err(err) => {
            let _ = writeln!(out, "failed to load settings file: {err}");
            return 1;
        }
    };
    current.insert(def.key.to_owned(), normalized.clone());
    if let Err(err) = save_settings_map(settings, &current) {
        let _ = writeln!(out, "failed to save settings file: {err}");
        return 1;
    }
    let _ = writeln!(out, "saved {}={normalized}", def.key);
    let env_vars = install_env_vars(def.key);
    if !env_vars.is_empty() {
        let _ = writeln!(
            out,
            "if {} is set in the service environment (for example agent.env), that value is used instead.",
            env_vars.join(" or ")
        );
    }
    let _ = writeln!(out, "Restart the agent to use the new settings.");
    0
}

fn run_settings_wizard<R: BufRead, W: Write>(
    settings: &Settings,
    input: &mut R,
    out: &mut W,
) -> i32 {
    let mut file_values = match settings_file::load_raw_map(&settings.settings_file) {
        Ok(map) => map,
        Err(err) => {
            let _ = writeln!(out, "failed to load settings file: {err}");
            return 1;
        }
    };
    let mut current = values_from_settings(settings);
    for (k, v) in &file_values {
        current.insert(k.clone(), v.clone());
    }
    let cur = |key: &str| current.get(key).map(String::as_str).unwrap_or("");
    let mode = prompt_with_default(
        input,
        out,
        "Docker mode (auto|true|false)",
        cur(KEY_DOCKER_ENABLED),
    );
    let mut endpoint = cur(KEY_DOCKER_ENDPOINT).to_owned();
    if mode.trim().eq_ignore_ascii_case("true") || mode.trim().eq_ignore_ascii_case("auto") {
        let label = format!("Docker endpoint ({DEFAULT_DOCKER_ENDPOINT}, unix://..., https://...)");
        endpoint = prompt_with_default(input, out, &label, &endpoint);
    }
    let files_root = prompt_with_default(
        input,
        out,
        "File access scope (home|full)",
        cur(KEY_FILES_ROOT_MODE),
    );
    let allow_remote = prompt_with_default(
        input,
        out,
        "Allow remote hub overrides (true|false)",
        cur(KEY_ALLOW_REMOTE_OVERRIDES),
    );
    for (key, value) in [
        (KEY_DOCKER_ENABLED, mode),
        (KEY_DOCKER_ENDPOINT, endpoint),
        (KEY_FILES_ROOT_MODE, files_root),
        (KEY_ALLOW_REMOTE_OVERRIDES, allow_remote),
    ] {
        match normalize_for_cli(settings, key, &value) {
            Ok(normalized) => {
                file_values.insert(key.to_owned(), normalized);
            }
            Err(err) => {
                let _ = writeln!(out, "invalid {key} value: {err}");
                return 1;
            }
        }
    }
    if let Err(err) = save_settings_map(settings, &file_values) {
        let _ = writeln!(out, "failed to save settings: {err}");
        return 1;
    }
    let _ = writeln!(
        out,
        "settings saved to {}",
        settings.settings_file.display()
    );
    let _ = writeln!(out, "Restart the agent to use the new settings.");
    0
}

fn run_settings_test<W: Write>(settings: &Settings, args: &[String], out: &mut W) -> i32 {
    if args.is_empty() {
        let _ = writeln!(
            out,
            "usage: labtether-agent-rs settings test docker [endpoint]"
        );
        return 1;
    }
    let sub = args[0].trim().to_ascii_lowercase();
    if sub != "docker" {
        let _ = writeln!(out, "unknown test target: {sub}");
        return 1;
    }
    #[cfg(target_os = "linux")]
    {
        let endpoint = if args.len() >= 2 {
            let raw = args[1..].join(" ");
            match normalize_for_cli(settings, KEY_DOCKER_ENDPOINT, raw.trim()) {
                Ok(v) => v,
                Err(err) => {
                    let _ = writeln!(out, "invalid docker endpoint: {err}");
                    return 1;
                }
            }
        } else {
            settings.docker.endpoint.trim().to_owned()
        };
        match labtether_agent_capabilities::test_docker_endpoint(&endpoint, &settings.outbound) {
            Ok(()) => {
                let _ = writeln!(out, "docker endpoint reachable: {endpoint}");
                0
            }
            Err(err) => {
                let _ = writeln!(out, "docker endpoint check failed: {err}");
                1
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = settings;
        let _ = writeln!(
            out,
            "docker endpoint testing is not available in the monitoring edition"
        );
        1
    }
}

fn run_identity<W: Write>(settings: &Settings, args: &[String], out: &mut W) -> i32 {
    if let Some(first) = args.first() {
        let sub = first.trim().to_ascii_lowercase();
        if matches!(sub.as_str(), "help" | "-h" | "--help") {
            print_identity_help(settings, out);
            return 0;
        }
        if sub != "show" {
            let _ = writeln!(out, "unknown identity command: {first}");
            return 1;
        }
    }
    match identity::ensure(settings) {
        Ok(device) => {
            let _ = writeln!(out, "Hostname: {}", settings.hostname.trim());
            let _ = writeln!(out, "Fingerprint: {}", device.fingerprint);
            let _ = writeln!(out, "Key Algorithm: {}", device.key_algorithm());
            let _ = writeln!(out, "Private Key: {}", settings.device_key_file.display());
            let _ = writeln!(
                out,
                "Public Key: {}",
                settings.device_public_key_file.display()
            );
            let _ = writeln!(
                out,
                "Fingerprint File: {}",
                settings.device_fingerprint_file.display()
            );
            0
        }
        Err(err) => {
            let _ = writeln!(out, "failed to load device identity: {err}");
            1
        }
    }
}

fn prompt_with_default<R: BufRead, W: Write>(
    input: &mut R,
    out: &mut W,
    label: &str,
    default_value: &str,
) -> String {
    let default_value = default_value.trim();
    if default_value.is_empty() {
        let _ = write!(out, "{label}: ");
    } else {
        let _ = write!(out, "{label} [{default_value}]: ");
    }
    let _ = out.flush();
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(_) => {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                default_value.to_owned()
            } else {
                trimmed.to_owned()
            }
        }
        Err(_) => default_value.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use labtether_agent_config::{HostFacts, load};

    use super::*;

    fn test_settings(dir: &std::path::Path) -> Settings {
        let p = |name: &str| dir.join(name).display().to_string();
        let env = Environment::from_pairs([
            ("LABTETHER_TOKEN_FILE", p("agent-token")),
            ("LABTETHER_AGENT_SETTINGS_FILE", p("agent-config.json")),
            ("LABTETHER_DEVICE_KEY_FILE", p("device-key")),
            ("LABTETHER_DEVICE_PUBLIC_KEY_FILE", p("device-key.pub")),
            ("LABTETHER_DEVICE_FINGERPRINT_FILE", p("device-fingerprint")),
        ]);
        let host = HostFacts {
            hostname: "nas01".into(),
            version: "2.0.0-test".into(),
        };
        load(&env, &host).unwrap().settings
    }

    fn run(settings: &Settings, args: &[&str], stdin: &str) -> (i32, String) {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let mut input = Cursor::new(stdin.as_bytes());
        let mut out = Vec::new();
        let env = Environment::default();
        let code = run_with_io(settings, &env, &owned, &mut input, &mut out);
        (code, String::from_utf8_lossy(&out).into_owned())
    }

    // Risk: settings set writes broken JSON or fails to persist normalized
    // values, or identity show fails to generate/display device fingerprint.
    #[test]
    fn settings_show_set_wizard_and_identity_work() {
        let dir = std::env::temp_dir().join(format!("lt-cli-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = test_settings(&dir);

        let (code, out) = run(&settings, &["settings", "show"], "");
        assert_eq!(code, 0);
        assert!(out.contains("\"collect_interval_sec\": \"10\""));
        assert!(out.contains("\"files_root_mode\": \"home\""));

        let (code, out) = run(&settings, &["settings", "set", "log_level", "DEBUG"], "");
        assert_eq!(code, 0);
        assert!(out.contains("saved log_level=debug"));
        let saved = settings_file::load_raw_map(&settings.settings_file).unwrap();
        assert_eq!(saved.get("log_level").map(String::as_str), Some("debug"));

        let (code, _) = run(&settings, &["settings", "set", "unknown_key", "1"], "");
        assert_eq!(code, 1);

        let (code, out) = run(&settings, &["settings", "wizard"], "\nfalse\nfull\nfalse\n");
        assert_eq!(code, 0, "{out}");
        let saved = settings_file::load_raw_map(&settings.settings_file).unwrap();
        assert_eq!(
            saved.get("docker_enabled").map(String::as_str),
            Some("false")
        );
        assert_eq!(
            saved.get("files_root_mode").map(String::as_str),
            Some("full")
        );
        assert_eq!(
            saved.get("allow_remote_overrides").map(String::as_str),
            Some("false")
        );

        let (code, out) = run(&settings, &["identity"], "");
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("Hostname: nas01"));
        assert!(out.contains("Fingerprint: LT-"));
        assert!(out.contains("Key Algorithm: ed25519"));

        let (code, out) = run(&settings, &["--version"], "");
        assert_eq!(code, 0);
        assert_eq!(out.trim(), "labtether-agent-rs 2.0.0-test");

        // Risk: the command list offers a command that `help` then denies.
        for command in [
            "settings",
            "identity",
            "status",
            "trust-hub",
            "update",
            "healthcheck",
        ] {
            let (code, out) = run(&settings, &["help", command], "");
            assert_eq!(code, 0, "{out}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
