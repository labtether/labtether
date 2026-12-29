//! Ephemeral per-run `DOCKER_CONFIG/config.json` directory for private registry sign-in.
//!
//! Credentials live only in a `0700` temp directory (`config.json` mode `0600`) for the
//! duration of one `docker compose` call and are removed immediately on drop.

use std::fs;
use std::path::{Path, PathBuf};

use data_encoding::BASE64;
use labtether_agent_core::fsutil;
use labtether_protocol::{MAX_STACK_REGISTRIES, RegistryAuth};
use serde_json::{Map, Value, json};

const CONFIG_FILE_NAME: &str = "config.json";
const TEMP_PREFIX: &str = "lt-docker-auth-";
const DOCKER_HUB_KEY: &str = "https://index.docker.io/v1/";

/// Ephemeral `DOCKER_CONFIG` directory cleaned automatically on drop.
pub(super) struct EphemeralDockerConfig {
    dir: PathBuf,
}

impl EphemeralDockerConfig {
    /// Creates an isolated `DOCKER_CONFIG` directory containing `config.json` (`0600`).
    pub(super) fn prepare(registries: &[RegistryAuth]) -> Result<Self, String> {
        if registries.len() > MAX_STACK_REGISTRIES {
            return Err(format!(
                "At most {MAX_STACK_REGISTRIES} Docker registries can be used at once."
            ));
        }
        let payload = build_config_json(registries)?;
        let dir = fsutil::create_temp_dir(&std::env::temp_dir(), TEMP_PREFIX)
            .map_err(|err| format!("Could not prepare registry config directory: {err}"))?;
        let guard = Self { dir };
        let path = guard.dir.join(CONFIG_FILE_NAME);
        fsutil::write_atomic(&path, payload.as_bytes(), fsutil::PRIVATE)
            .map_err(|err| format!("Could not write registry config: {err}"))?;
        Ok(guard)
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for EphemeralDockerConfig {
    fn drop(&mut self) {
        let path = self.dir.join(CONFIG_FILE_NAME);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&self.dir);
    }
}

fn build_config_json(registries: &[RegistryAuth]) -> Result<String, String> {
    let mut auths = Map::new();
    for entry in registries {
        let server = docker_config_key(&entry.server)?;
        if entry.username.is_empty()
            || entry.password.is_empty()
            || has_control_or_nul(&entry.username)
            || has_control_or_nul(&entry.password)
            || entry.username.contains(':')
        {
            return Err(format!("Invalid credentials for registry {server}."));
        }
        let encoded = BASE64.encode(format!("{}:{}", entry.username, entry.password).as_bytes());
        auths.insert(server, json!({ "auth": encoded }));
    }
    serde_json::to_string(&Value::Object(Map::from_iter([(
        "auths".to_owned(),
        Value::Object(auths),
    )])))
    .map_err(|err| format!("Could not encode registry config: {err}"))
}

fn docker_config_key(raw: &str) -> Result<String, String> {
    let trimmed = raw
        .trim()
        .strip_prefix("https://")
        .or_else(|| raw.trim().strip_prefix("http://"))
        .unwrap_or_else(|| raw.trim())
        .trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 255 || has_control_or_nul(trimmed) {
        return Err("Invalid Docker registry server address.".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "docker.io" | "index.docker.io" | "index.docker.io/v1" | "registry-1.docker.io"
    ) {
        return Ok(DOCKER_HUB_KEY.to_owned());
    }
    if lower.contains('/') || lower.contains(char::is_whitespace) {
        return Err(format!("Invalid Docker registry server address: {trimmed}"));
    }
    Ok(lower)
}

fn has_control_or_nul(value: &str) -> bool {
    value.bytes().any(|b| b < 0x20 || b == 0x7f)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: writing Docker Hub under the wrong key prevents `docker compose pull`
    /// from authenticating, or leaving `config.json` behind leaks registry tokens.
    #[test]
    fn prepares_normalized_config_and_cleans_up_on_drop() {
        let entries = vec![
            RegistryAuth {
                server: "https://docker.io/".to_owned(),
                username: "alice".to_owned(),
                password: "secret-token".to_owned(),
            },
            RegistryAuth {
                server: "GHCR.IO".to_owned(),
                username: "bob".to_owned(),
                password: "ghp_example".to_owned(),
            },
        ];
        let dir;
        {
            let cfg = EphemeralDockerConfig::prepare(&entries).expect("prepare");
            dir = cfg.dir().to_path_buf();
            let raw = fs::read_to_string(dir.join("config.json")).expect("read config");
            let parsed: Value = serde_json::from_str(&raw).expect("valid json");
            let auths = parsed["auths"].as_object().expect("auths");
            assert_eq!(
                auths["https://index.docker.io/v1/"]["auth"].as_str(),
                Some(BASE64.encode(b"alice:secret-token").as_str())
            );
            assert_eq!(
                auths["ghcr.io"]["auth"].as_str(),
                Some(BASE64.encode(b"bob:ghp_example").as_str())
            );
        }
        assert!(
            !dir.exists(),
            "temp DOCKER_CONFIG directory must be removed on drop"
        );
    }
}
