//! Safe Rust Home Assistant add-on supervisor (`labtether-hub-rs addon-init`).
//!
//! Prepares `/data` subdirectories, loads or generates credentials from `/data/options.json`,
//! drops child process privileges to UID/GID 10001 via `CommandExt` without any `unsafe` code,
//! launches bundled PostgreSQL (when `database_url` is omitted) and the Hub server, and forwards
//! `SIGTERM` cleanly to managed children.

mod runtime;

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use aws_lc_rs::rand;
use data_encoding::BASE64URL_NOPAD;
use serde_json::Value;

pub use runtime::run_addon_init;

/// Default unprivileged UID/GID used when dropping privileges for child processes.
pub const DEFAULT_ADDON_UID: u32 = 10001;
pub const DEFAULT_ADDON_GID: u32 = 10001;

const DEFAULT_DATA_DIR: &str = "/data";
const DEFAULT_PG_BIN_DIR: &str = "/usr/lib/postgresql/19/bin";
const DEFAULT_LISTEN_ADDR: &str = "0.0.0.0:8080";
pub(super) const DEFAULT_LOCAL_PG_USER: &str = "labtether";
const DEFAULT_LOCAL_PG_DB: &str = "labtether";

/// Parsed configuration for `labtether-hub-rs addon-init`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonInitConfig {
    pub data_dir: PathBuf,
    pub uid: u32,
    pub gid: u32,
    pub postgres_bin_dir: PathBuf,
    pub hub_bin: Option<PathBuf>,
    pub dry_run: bool,
}

impl Default for AddonInitConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from(DEFAULT_DATA_DIR),
            uid: DEFAULT_ADDON_UID,
            gid: DEFAULT_ADDON_GID,
            postgres_bin_dir: PathBuf::from(DEFAULT_PG_BIN_DIR),
            hub_bin: None,
            dry_run: false,
        }
    }
}

/// Prepared runtime directories and environment for launching bundled Postgres and Hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedAddonEnv {
    pub pgdata_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub certs_dir: PathBuf,
    pub run_dir: PathBuf,
    pub use_local_postgres: bool,
    pub database_url: String,
    pub env_vars: BTreeMap<String, String>,
}

/// Parses `addon-init` subcommand flags (excluding `argv[0]`).
pub fn parse_addon_init_args(args: &[String]) -> Result<Option<AddonInitConfig>, String> {
    let Some((first, rest)) = args.split_first() else {
        return Ok(None);
    };
    if first != "addon-init" {
        return Ok(None);
    }
    let mut cfg = AddonInitConfig::default();
    let mut idx = 0;
    while idx < rest.len() {
        let arg = rest[idx].as_str();
        if arg == "--data-dir" {
            idx += 1;
            let val = rest
                .get(idx)
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| "missing value for --data-dir".to_owned())?;
            cfg.data_dir = PathBuf::from(val);
        } else if let Some(val) = arg.strip_prefix("--data-dir=") {
            if val.trim().is_empty() {
                return Err("missing value for --data-dir".to_owned());
            }
            cfg.data_dir = PathBuf::from(val);
        } else if arg == "--uid" {
            idx += 1;
            cfg.uid = parse_u32_flag("--uid", rest.get(idx).map(String::as_str))?;
        } else if let Some(val) = arg.strip_prefix("--uid=") {
            cfg.uid = parse_u32_flag("--uid", Some(val))?;
        } else if arg == "--gid" {
            idx += 1;
            cfg.gid = parse_u32_flag("--gid", rest.get(idx).map(String::as_str))?;
        } else if let Some(val) = arg.strip_prefix("--gid=") {
            cfg.gid = parse_u32_flag("--gid", Some(val))?;
        } else if arg == "--postgres-bin" {
            idx += 1;
            let val = rest
                .get(idx)
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| "missing value for --postgres-bin".to_owned())?;
            cfg.postgres_bin_dir = PathBuf::from(val);
        } else if arg == "--hub-bin" {
            idx += 1;
            let val = rest
                .get(idx)
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| "missing value for --hub-bin".to_owned())?;
            cfg.hub_bin = Some(PathBuf::from(val));
        } else if arg == "--dry-run" {
            cfg.dry_run = true;
        } else {
            return Err(format!("unknown argument '{arg}' for addon-init"));
        }
        idx += 1;
    }
    Ok(Some(cfg))
}

/// Creates `/data` layout, loads `/data/options.json` if present, and persists generated secrets.
pub fn prepare_addon_environment(cfg: &AddonInitConfig) -> Result<PreparedAddonEnv, String> {
    let pgdata_dir = cfg.data_dir.join("postgres");
    let backups_dir = cfg.data_dir.join("backups");
    let certs_dir = cfg.data_dir.join("certs");
    let run_dir = cfg.data_dir.join("run");

    for dir in [
        &cfg.data_dir,
        &pgdata_dir,
        &backups_dir,
        &certs_dir,
        &run_dir,
    ] {
        fs::create_dir_all(dir)
            .map_err(|e| format!("create addon directory '{}': {e}", dir.display()))?;
    }
    set_dir_mode(&pgdata_dir, 0o700)?;
    set_dir_mode(&certs_dir, 0o700)?;
    set_dir_mode(&run_dir, 0o755)?;

    let options = load_options_json(&cfg.data_dir.join("options.json"))?;
    let persisted = load_persisted_env(&cfg.data_dir.join(".addon-secrets.env"))?;

    let api_token = option_str(&options, "labtether_api_token")
        .or_else(|| option_str(&options, "labtether_owner_token"))
        .or_else(|| persisted.get("LABTETHER_API_TOKEN").cloned())
        .unwrap_or_else(generate_secret_token);
    let agent_token = option_str(&options, "labtether_agent_token")
        .or_else(|| persisted.get("LABTETHER_AGENT_TOKEN").cloned())
        .unwrap_or_else(generate_secret_token);
    let pg_password = option_str(&options, "postgres_password")
        .or_else(|| persisted.get("POSTGRES_PASSWORD").cloned())
        .unwrap_or_else(generate_secret_token);

    let external_db = option_str(&options, "database_url");
    let use_local_postgres = external_db.is_none();
    let database_url = external_db.unwrap_or_else(|| {
        format!(
            "postgres://{DEFAULT_LOCAL_PG_USER}:{pg_password}@127.0.0.1:5432/{DEFAULT_LOCAL_PG_DB}"
        )
    });
    let listen_addr =
        option_str(&options, "listen_addr").unwrap_or_else(|| DEFAULT_LISTEN_ADDR.to_owned());

    let mut secrets_to_save = BTreeMap::new();
    secrets_to_save.insert("LABTETHER_API_TOKEN".to_owned(), api_token.clone());
    secrets_to_save.insert("LABTETHER_AGENT_TOKEN".to_owned(), agent_token.clone());
    secrets_to_save.insert("POSTGRES_PASSWORD".to_owned(), pg_password);
    write_persisted_env(&cfg.data_dir.join(".addon-secrets.env"), &secrets_to_save)?;

    let mut env_vars = BTreeMap::new();
    env_vars.insert("DATABASE_URL".to_owned(), database_url.clone());
    env_vars.insert("LABTETHER_API_TOKEN".to_owned(), api_token);
    env_vars.insert("LABTETHER_AGENT_TOKEN".to_owned(), agent_token);
    env_vars.insert("LABTETHER_LISTEN_ADDR".to_owned(), listen_addr);
    env_vars.insert(
        "PGDATA".to_owned(),
        pgdata_dir.to_string_lossy().into_owned(),
    );
    if let Some(strict) = option_str(&options, "tls_strict_pq") {
        env_vars.insert("LABTETHER_TLS_STRICT_PQ".to_owned(), strict);
    }
    if let Some(password) = option_str(&options, "labtether_admin_password") {
        env_vars.insert("LABTETHER_ADMIN_PASSWORD".to_owned(), password);
    }

    Ok(PreparedAddonEnv {
        pgdata_dir,
        backups_dir,
        certs_dir,
        run_dir,
        use_local_postgres,
        database_url,
        env_vars,
    })
}

#[cfg(unix)]
fn set_dir_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("chmod '{}': {e}", path.display()))
}

#[cfg(not(unix))]
fn set_dir_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

fn load_options_json(path: &Path) -> Result<BTreeMap<String, Value>, String> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let raw = fs::read(path).map_err(|e| format!("read '{}': {e}", path.display()))?;
    let val: Value =
        serde_json::from_slice(&raw).map_err(|e| format!("parse '{}': {e}", path.display()))?;
    Ok(val
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default())
}

fn option_str(opts: &BTreeMap<String, Value>, key: &str) -> Option<String> {
    match opts.get(key)? {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        }
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn load_persisted_env(path: &Path) -> Result<BTreeMap<String, String>, String> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("read '{}': {e}", path.display()))?;
    let mut map = BTreeMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=')
            && !k.trim().is_empty()
            && !v.trim().is_empty()
        {
            map.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    Ok(map)
}

fn write_persisted_env(path: &Path, vars: &BTreeMap<String, String>) -> Result<(), String> {
    let mut content = String::new();
    for (k, v) in vars {
        content.push_str(k);
        content.push('=');
        content.push_str(v);
        content.push('\n');
    }
    let tmp = path.with_extension("env.tmp");
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| format!("create '{}': {e}", tmp.display()))?;
    file.write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("write '{}': {e}", tmp.display()))?;
    drop(file);
    fs::rename(&tmp, path).map_err(|e| format!("rename '{}': {e}", path.display()))
}

fn generate_secret_token() -> String {
    let mut bytes = [0_u8; 24];
    let _ = rand::fill(&mut bytes);
    BASE64URL_NOPAD.encode(&bytes)
}

fn parse_u32_flag(flag: &str, raw: Option<&str>) -> Result<u32, String> {
    let val = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing value for {flag}"))?;
    val.parse::<u32>()
        .map_err(|_| format!("invalid {flag} value '{val}': expected non-negative integer"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{
        AddonInitConfig, DEFAULT_ADDON_GID, DEFAULT_ADDON_UID, parse_addon_init_args,
        prepare_addon_environment,
    };

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    /// Risk: broken `addon-init` argument parsing prevents the Home Assistant add-on from
    /// configuring `/data`, unprivileged UID/GID 10001, or falling through to server mode.
    #[test]
    fn parses_addon_init_args_and_defaults_to_uid_gid_10001() {
        assert_eq!(parse_addon_init_args(&[]), Ok(None));
        assert_eq!(parse_addon_init_args(&args(&["migrate"])), Ok(None));

        let parsed = parse_addon_init_args(&args(&[
            "addon-init",
            "--data-dir",
            "/tmp/lt-addon",
            "--dry-run",
        ]))
        .expect("parse valid args")
        .expect("addon-init matched");
        assert_eq!(parsed.data_dir, PathBuf::from("/tmp/lt-addon"));
        assert_eq!(parsed.uid, DEFAULT_ADDON_UID);
        assert_eq!(parsed.gid, DEFAULT_ADDON_GID);
        assert!(parsed.dry_run);

        assert!(parse_addon_init_args(&args(&["addon-init", "--uid", "abc"])).is_err());
        assert!(parse_addon_init_args(&args(&["addon-init", "--unknown"])).is_err());
    }

    /// Risk: missing `/data` subdirs, loose permissions, or rotating auto-generated secrets on
    /// every restart breaks Home Assistant add-on persistence and token stability.
    #[test]
    fn prepares_data_dirs_and_persists_stable_generated_tokens() {
        let dir = std::env::temp_dir().join(format!("lt-addon-init-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let cfg = AddonInitConfig {
            data_dir: dir.clone(),
            dry_run: true,
            ..AddonInitConfig::default()
        };
        let first = prepare_addon_environment(&cfg).expect("first prepare");
        assert!(first.use_local_postgres);
        assert!(first.pgdata_dir.is_dir());
        assert!(first.backups_dir.is_dir());
        assert!(first.certs_dir.is_dir());
        assert!(first.run_dir.is_dir());

        let second = prepare_addon_environment(&cfg).expect("second prepare");
        assert_eq!(
            first.env_vars.get("LABTETHER_API_TOKEN"),
            second.env_vars.get("LABTETHER_API_TOKEN")
        );
        assert_eq!(
            first.env_vars.get("LABTETHER_AGENT_TOKEN"),
            second.env_vars.get("LABTETHER_AGENT_TOKEN")
        );
        assert_eq!(first.database_url, second.database_url);

        fs::write(
            dir.join("options.json"),
            r#"{"database_url":"postgres://demo:pw@192.0.2.10:5432/labtether","labtether_api_token":"opt-tok","labtether_admin_password":"correct horse battery"}"#,
        )
        .expect("write options.json");
        let ext = prepare_addon_environment(&cfg).expect("external db prepare");
        assert!(!ext.use_local_postgres);
        assert_eq!(
            ext.database_url,
            "postgres://demo:pw@192.0.2.10:5432/labtether"
        );
        assert_eq!(
            ext.env_vars.get("LABTETHER_API_TOKEN").map(String::as_str),
            Some("opt-tok")
        );
        // Risk: the "Owner password" option is ignored and nobody can sign in.
        assert_eq!(
            ext.env_vars
                .get("LABTETHER_ADMIN_PASSWORD")
                .map(String::as_str),
            Some("correct horse battery")
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
