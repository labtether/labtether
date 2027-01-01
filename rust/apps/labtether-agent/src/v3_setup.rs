//! Connects a new device to a v3 Hub: the settings file the installers and
//! `settings wizard` write, and `trust-hub`, which saves the Hub's CA after
//! checking its fingerprint.

use std::io::{BufRead, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use labtether_agent_config::files::{MAX_SECRET_FILE_BYTES, read_bounded};
use labtether_agent_config::{Environment, Settings};
use labtether_agent_core::v3_loop::{set_aside, set_aside_path};
use labtether_agent_core::{fsutil, hub_ca};

use crate::v3_status;

const ENV_FILE_NAME: &str = "agent.env";
const TOKEN_FILE_NAME: &str = "agent-token";
const CA_FILE_NAME: &str = "ca.crt";
const HUB_URL: &str = "LABTETHER_HUB_URL";
const TOKEN_FILE: &str = "LABTETHER_AGENT_TOKEN_FILE";
const CA_FILE: &str = "LABTETHER_TLS_CA_FILE";
const SAVED_FOLDERS: [&str; 2] = ["labtether-2.0", "labtether-v3"];
/// Settings that would override the ones the wizard saves.
const REPLACED: [&str; 5] = [
    "LABTETHER_WS_URL",
    "LABTETHER_API_BASE_URL",
    "LABTETHER_AGENT_TOKEN",
    "LABTETHER_ENROLLMENT_TOKEN_FILE",
    "LABTETHER_CA_CERT",
];

fn config_dir(env: &Environment) -> PathBuf {
    if let Some(dir) = env.get("LABTETHER_AGENT_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    #[cfg(target_os = "windows")]
    return labtether_agent_platform::windows::windows_default_config_dir(env.get("ProgramData"));
    #[cfg(not(target_os = "windows"))]
    PathBuf::from("/etc/labtether")
}

/// Where the settings of this agent are, for messages.
pub fn settings_file(env: &Environment) -> PathBuf {
    config_dir(env).join(ENV_FILE_NAME)
}

/// Adds the files with the access of this device to those that a command may not read. The
/// list in the settings has the files of a 2.0 agent.
pub fn protect_own_files(settings: &mut Settings, env: &Environment) {
    let folder = config_dir(env);
    let credential = v3_status::credential_path(env);
    let mut files = vec![
        folder.join(ENV_FILE_NAME),
        folder.join(TOKEN_FILE_NAME),
        set_aside_path(&credential),
        credential,
    ];
    files.extend(env.get(TOKEN_FILE).map(PathBuf::from));
    let is_own = |folder: &&Path| {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        name.to_lowercase().contains("labtether")
    };
    let folders = files.iter().filter_map(|file| file.parent());
    let mut paths: Vec<PathBuf> = folders.filter(is_own).map(Path::to_owned).collect();
    // The guide for the move from 2.0 renames the folder to these.
    paths.extend(SAVED_FOLDERS.iter().map(|name| folder.with_file_name(name)));
    paths.extend(files);
    let paths = paths.iter().map(|path| path.to_string_lossy().into_owned());
    settings.command_security.secret_paths.extend(paths);
}

/// The process environment, with `agent.env` filling in what it leaves out.
/// systemd passes that file itself; Windows, macOS and a shell do not.
///
/// `quiet` leaves out the message when a command run without administrator
/// rights cannot read the file.
pub fn load_environment(quiet: bool) -> Environment {
    let process = Environment::from_process();
    let path = config_dir(&process).join(ENV_FILE_NAME);
    match std::fs::read_to_string(&path) {
        Ok(text) => merge(&process, &text),
        Err(err)
            if err.kind() == ErrorKind::NotFound
                || (quiet && err.kind() == ErrorKind::PermissionDenied) =>
        {
            process
        }
        Err(err) => {
            eprintln!("labtether-agent-rs: cannot read {}: {err}", path.display());
            process
        }
    }
}

fn merge(process: &Environment, text: &str) -> Environment {
    let from_file = env_lines(text)
        .filter(|(key, _)| process.get(key).is_none())
        .map(|(key, value)| (key.to_owned(), value.to_owned()));
    let from_process = process
        .raw_pairs()
        .map(|(key, value)| (key.to_owned(), value.to_owned()));
    Environment::from_pairs(from_process.chain(from_file).collect::<Vec<_>>())
}

fn env_lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), unquote(value.trim())))
        .filter(|(key, _)| !key.is_empty())
}

fn unquote(value: &str) -> &str {
    ['"', '\'']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(value)
}

/// Downloads the Hub's CA, checks its fingerprint and saves it.
fn save_ca(hub_url: &str, fingerprint: &str, strict_pq: bool, path: &Path) -> Result<(), String> {
    let fingerprint = hub_ca::parse_fingerprint(fingerprint)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to start: {err}"))?;
    let pem = runtime.block_on(hub_ca::fetch(hub_url, fingerprint, strict_pq))?;
    write(path, pem.as_bytes(), fsutil::PUBLIC)
}

fn write(path: &Path, data: &[u8], mode: u32) -> Result<(), String> {
    fsutil::write_atomic(path, data, mode).map_err(|err| match err.kind() {
        ErrorKind::PermissionDenied => {
            format!(
                "Cannot write {}. Run this as an administrator.",
                path.display()
            )
        }
        _ => format!("Cannot write {}: {err}", path.display()),
    })
}

/// `trust-hub --hub-url <url> --fingerprint <sha256> --out <file>`
pub fn run_trust_hub(args: &[String], strict_pq: bool) -> ExitCode {
    const USAGE: &str =
        "Usage: labtether-agent-rs trust-hub --hub-url <url> --fingerprint <sha256> --out <file>";
    let (mut hub, mut fingerprint, mut out) = (None, None, None);
    for pair in args.chunks(2) {
        let slot = match pair[0].as_str() {
            "--hub-url" => &mut hub,
            "--fingerprint" => &mut fingerprint,
            "--out" => &mut out,
            _ => &mut None,
        };
        *slot = pair.get(1);
        if pair.len() != 2 || !pair[0].starts_with("--") {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    }
    let (Some(hub), Some(fingerprint), Some(out)) = (hub, fingerprint, out) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match save_ca(hub, fingerprint, strict_pq, Path::new(out)) {
        Ok(()) => {
            println!("The fingerprint matches. CA saved to {out}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn ask<R: BufRead, W: Write>(input: &mut R, out: &mut W, label: &str) -> String {
    let _ = write!(out, "{label}: ");
    let _ = out.flush();
    let mut line = String::new();
    let _ = input.read_line(&mut line);
    line.trim().to_owned()
}

/// The Hub part of `settings wizard`. Enter keeps what is set; no address
/// skips it. Returns true when something was saved.
pub fn wizard<R: BufRead, W: Write>(
    env: &Environment,
    input: &mut R,
    out: &mut W,
) -> Result<bool, String> {
    let dir = config_dir(env);
    let current = env.get(HUB_URL).unwrap_or_default();
    let label = if current.is_empty() {
        "Hub address, like https://192.0.2.10:8443 (Enter to skip)".to_owned()
    } else {
        format!("Hub address [{current}]")
    };
    let answer = ask(input, out, &label);
    let hub = match (answer.is_empty(), current.is_empty()) {
        (true, true) => return Ok(false),
        (true, false) => current.to_owned(),
        _ => with_scheme(&answer),
    };
    let token_path = dir.join(TOKEN_FILE_NAME);
    let credential = v3_status::credential_path(env);
    let has_token = env.get(TOKEN_FILE).is_some() && (token_path.is_file() || credential.is_file());
    let token = ask(
        input,
        out,
        if has_token {
            "Token (Enter to keep the current access)"
        } else {
            "Token"
        },
    );
    if token.is_empty() && !has_token {
        return Err("A token is needed. Nothing was saved.".to_owned());
    }
    let fingerprint = ask(
        input,
        out,
        "CA fingerprint from the Hub's log (Enter to skip)",
    );

    let ca_path = dir.join(CA_FILE_NAME);
    if !fingerprint.is_empty() {
        let strict_pq = !matches!(env.get("LABTETHER_TLS_STRICT_PQ"), Some("false" | "0"));
        save_ca(&hub, &fingerprint, strict_pq, &ca_path)?;
    }
    if !token.is_empty() {
        write(&token_path, token.as_bytes(), fsutil::PRIVATE)?;
        // The new token goes before the access this device has.
        set_aside(&credential)
            .map_err(|err| format!("Cannot rename {}: {err}", credential.display()))?;
    }
    let env_path = dir.join(ENV_FILE_NAME);
    let old = match read_bounded(&env_path, MAX_SECRET_FILE_BYTES) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) if !env_path.exists() => String::new(),
        Err(err) => return Err(format!("Cannot read {}: {err}", env_path.display())),
    };
    let mut set = vec![
        (HUB_URL, hub),
        (TOKEN_FILE, token_path.display().to_string()),
    ];
    if !fingerprint.is_empty() {
        set.push((CA_FILE, ca_path.display().to_string()));
    }
    write(
        &env_path,
        update_env_file(&old, &set).as_bytes(),
        fsutil::PRIVATE,
    )?;
    let _ = writeln!(out, "Hub settings saved to {}", env_path.display());
    Ok(true)
}

fn with_scheme(address: &str) -> String {
    let address = address.trim_end_matches('/');
    if address.contains("://") {
        address.to_owned()
    } else {
        format!("https://{address}")
    }
}

/// Sets `set` in an `agent.env` text and drops what would override it.
fn update_env_file(old: &str, set: &[(&str, String)]) -> String {
    let mut text = String::new();
    for line in old.lines() {
        let key = line.split_once('=').map(|(key, _)| key.trim());
        if key
            .is_some_and(|key| REPLACED.contains(&key) || set.iter().any(|(name, _)| *name == key))
        {
            continue;
        }
        text.push_str(line);
        text.push('\n');
    }
    for (key, value) in set {
        text.push_str(&format!("{key}={value}\n"));
    }
    text
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// Risk: a person answers the wizard, restarts the agent, and an older
    /// address or token in the file still wins.
    #[test]
    fn wizard_saves_settings_the_agent_then_reads() {
        let dir = std::env::temp_dir().join(format!("lt-v3-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(ENV_FILE_NAME),
            "# kept\nLABTETHER_WS_URL=wss://old.example.test/ws/agent\nLABTETHER_LOG_LEVEL=debug\n",
        )
        .unwrap();
        let process =
            Environment::from_pairs([("LABTETHER_AGENT_CONFIG_DIR", dir.display().to_string())]);
        let mut out = Vec::new();
        let mut input = Cursor::new("hub.example.test:8443/\ntok-example\n\n");
        assert_eq!(wizard(&process, &mut input, &mut out), Ok(true));

        let text = std::fs::read_to_string(dir.join(ENV_FILE_NAME)).unwrap();
        let env = merge(&process, &text);
        let cfg = crate::v3_mode::v3_config_from(&env, "nas01", "3.0.0")
            .unwrap()
            .unwrap();
        assert_eq!(
            cfg.transport.url,
            "wss://hub.example.test:8443/api/v2/agents/ws"
        );
        assert_eq!(cfg.access.secret(), "tok-example");
        assert_eq!(env.get("LABTETHER_LOG_LEVEL"), Some("debug"));

        // A setting in the process environment wins over the file.
        let other = Environment::from_pairs([(HUB_URL, "https://192.0.2.10:8443")]);
        assert_eq!(
            merge(&other, &text).get(HUB_URL),
            Some("https://192.0.2.10:8443")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
