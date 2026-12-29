//! Docker Compose action dispatch (`docker.compose.action` and
//! `docker.compose.action.v2` -> `docker.compose.result`), endpoint pinning,
//! label selection, CLI detection, and sanitized subprocess execution.
//! Ported from Go's `internal/agentcore/docker/{compose.go,compose_endpoint.go,compose_selection.go}`.

use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use data_encoding::HEXLOWER;
use labtether_agent_config::docker::trim_unix_scheme;
use labtether_agent_config::gourl;
use labtether_agent_platform::look_path;
use labtether_agent_security::outbound::Outbound;
use labtether_agent_security::{Capture, CommandPolicy, RunRequest, go_outcome};
use labtether_protocol::{
    DockerComposeActionData, DockerComposeResultData, MSG_DOCKER_COMPOSE_ACTION_V2,
};
use sha2::{Digest, Sha256};

use super::compose::{self, Selection, valid_project_name};
use super::compose_deploy::{default_compose_stacks_root, prepare_compose_deploy};
use super::compose_memory::files_exist;
use super::compose_tls::ComposeTlsMaterial;
use super::discovery::Inventory;
use super::engine::{ComposeLookupError, block_on_once};
use super::transport::EngineEndpoint;

const COMPOSE_ACTION_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const COMPOSE_DETECT_TIMEOUT: Duration = Duration::from_secs(5);
const COMPOSE_ACTION_OUTPUT_LIMIT: usize = 64 * 1024;
pub(crate) const COMPOSE_ACTION_VERSION: i64 = 2;
const COMPOSE_HTTPS_UNSUPPORTED: &str =
    "HTTPS Compose requires Docker Compose v2 with verified collector TLS trust.";

/// Computes Go's `composeEndpointID`: lowercase SHA-256 of
/// `"labtether-compose-endpoint-v2\0" + raw_endpoint`.
pub(crate) fn compose_endpoint_id(raw_endpoint: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"labtether-compose-endpoint-v2\0");
    hasher.update(raw_endpoint.as_bytes());
    HEXLOWER.encode(&hasher.finalize())
}

/// Converts a collector endpoint to the `DOCKER_HOST` / `--host` form Compose
/// accepts, matching Go's `composeDaemonHost`.
pub(crate) fn compose_daemon_host(
    raw_endpoint: &str,
    outbound: Option<&Outbound>,
) -> Result<String, String> {
    let mut endpoint = raw_endpoint.trim();
    if endpoint.to_ascii_lowercase().starts_with("npipe://") {
        #[cfg(windows)]
        {
            let rest = &endpoint["npipe://".len()..];
            if rest.starts_with("//./pipe/")
                && rest.len() > "//./pipe/".len()
                && !rest.contains('\\')
            {
                return Ok(format!("npipe://{rest}"));
            }
            return Err("Docker endpoint cannot be represented by Compose".to_owned());
        }
        #[cfg(not(windows))]
        return Err("Docker named pipes require Windows".to_owned());
    }
    if let Some(stripped) = trim_unix_scheme(endpoint) {
        endpoint = stripped;
    }
    if endpoint.starts_with('/')
        && !endpoint.starts_with("//")
        && !endpoint.starts_with("/\\")
        && !endpoint.contains('\0')
    {
        return Ok(format!("unix://{endpoint}"));
    }
    let clean = endpoint.trim_end_matches('/');
    let parsed = gourl::parse(clean)
        .ok_or_else(|| "Docker endpoint cannot be represented by Compose".to_owned())?;
    if parsed.hostname().is_empty()
        || parsed.user.is_some()
        || !parsed.raw_query.is_empty()
        || parsed.force_query
        || clean.contains('?')
        || clean.contains('#')
    {
        return Err("Docker endpoint cannot be represented by Compose".to_owned());
    }
    let scheme = parsed.scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("unsupported Docker Compose endpoint".to_owned());
    }
    if let Some(rules) = outbound {
        let resolved = Outbound::name_to_resolve(clean).and_then(|host| {
            (host.as_str(), 0u16)
                .to_socket_addrs()
                .ok()
                .map(|iter| iter.map(|a| a.ip()).collect::<Vec<_>>())
        });
        rules.check_url(clean, resolved.as_deref())?;
    }
    let port = if parsed.port().is_empty() {
        if scheme == "https" { "443" } else { "80" }
    } else {
        parsed.port()
    };
    let host_part = if parsed.hostname().contains(':') {
        format!("[{}]:{port}", parsed.hostname())
    } else {
        format!("{}:{port}", parsed.hostname())
    };
    let path = parsed.escaped_path();
    let raw_path = String::from_utf8_lossy(&parsed.path);
    if !path.is_empty() && (raw_path != path || crate::files::clean_path_for_docker(&path) != path)
    {
        return Err("Docker endpoint path cannot round-trip through Compose".to_owned());
    }
    Ok(format!("tcp://{host_part}{path}"))
}

/// Returns `(COMPOSE_ACTION_VERSION, endpoint_id)` when `endpoint` can be
/// represented by the Compose CLI, matching Go's `composeWireContract`.
pub(crate) fn compose_wire_contract(endpoint: &EngineEndpoint) -> Option<(i64, String)> {
    compose_daemon_host(endpoint.raw(), endpoint.outbound()).ok()?;
    Some((COMPOSE_ACTION_VERSION, compose_endpoint_id(endpoint.raw())))
}

/// Explicit environment overrides passed to Compose subprocesses, preventing a
/// project `.env` from reintroducing ambient Docker or proxy variables.
pub(crate) fn compose_env_overrides(host: &str, project: &str) -> Vec<(String, String)> {
    vec![
        ("DOCKER_HOST".to_owned(), host.to_owned()),
        ("DOCKER_CONTEXT".to_owned(), String::new()),
        ("DOCKER_TLS".to_owned(), String::new()),
        ("DOCKER_TLS_VERIFY".to_owned(), String::new()),
        ("DOCKER_CERT_PATH".to_owned(), String::new()),
        ("DOCKER_API_VERSION".to_owned(), String::new()),
        ("HTTP_PROXY".to_owned(), String::new()),
        ("HTTPS_PROXY".to_owned(), String::new()),
        ("ALL_PROXY".to_owned(), String::new()),
        ("NO_PROXY".to_owned(), "*".to_owned()),
        ("http_proxy".to_owned(), String::new()),
        ("https_proxy".to_owned(), String::new()),
        ("all_proxy".to_owned(), String::new()),
        ("no_proxy".to_owned(), "*".to_owned()),
        ("COMPOSE_PROJECT_NAME".to_owned(), project.to_owned()),
    ]
}

pub(crate) fn compose_command_args(
    version: u8,
    host: &str,
    selection: &Selection,
    action: &str,
    extra: &[&str],
    tls_flags: &[String],
) -> (String, Vec<String>) {
    let name = if version == 2 {
        "docker"
    } else {
        "docker-compose"
    };
    let mut args = vec!["--host".to_owned(), host.to_owned()];
    if !tls_flags.is_empty() {
        args.extend(tls_flags.iter().cloned());
    }
    if version == 2 {
        args.push("compose".to_owned());
    }
    args.push("--project-directory".to_owned());
    args.push(selection.dir.clone());
    args.push("-p".to_owned());
    args.push(selection.name.clone());
    for file in &selection.files {
        args.push("-f".to_owned());
        args.push(file.clone());
    }
    args.push(action.to_owned());
    args.extend(extra.iter().map(|s| (*s).to_owned()));
    (name.to_owned(), args)
}

/// Checks if `docker compose` (v2) or `docker-compose` (v1) is installed.
pub(crate) fn detect_compose_cli(policy: &CommandPolicy) -> Option<u8> {
    let mut probe = RunRequest::new("docker", ["compose", "version"]);
    probe.timeout = Some(COMPOSE_DETECT_TIMEOUT);
    if let Ok(finished) = policy.run(&probe)
        && finished.succeeded()
        && String::from_utf8_lossy(&finished.output).contains("Docker Compose")
    {
        return Some(2);
    }
    if look_path("docker-compose", policy.search_path()).is_ok() {
        return Some(1);
    }
    None
}

/// Handles `docker.compose.action` and `docker.compose.action.v2`.
pub(crate) fn handle_compose_action(
    msg_type: &str,
    req: DockerComposeActionData,
    endpoint: &EngineEndpoint,
    inventory: &Inventory,
    policy: &CommandPolicy,
    stacks_root_override: Option<&Path>,
    on_mutated: impl FnOnce(),
) -> DockerComposeResultData {
    let request_id = req.request_id.clone();
    let fail = |msg: String, output: String| DockerComposeResultData {
        request_id: request_id.clone(),
        success: false,
        output,
        error: msg,
    };

    let versioned = msg_type == MSG_DOCKER_COMPOSE_ACTION_V2;
    let expected_endpoint_id = compose_endpoint_id(endpoint.raw());
    if versioned && (req.endpoint_id != expected_endpoint_id || req.endpoint_id.len() != 64) {
        return fail(
            "Compose endpoint changed or missing; refresh and resubmit the action".to_owned(),
            String::new(),
        );
    }
    let host = match compose_daemon_host(endpoint.raw(), endpoint.outbound()) {
        Ok(host) => host,
        Err(err) => return fail(err, String::new()),
    };
    if !valid_project_name(&req.stack_name) {
        return fail(
            "invalid native Compose project name".to_owned(),
            String::new(),
        );
    }
    if !matches!(
        req.action.as_str(),
        "up" | "down" | "restart" | "pull" | "deploy"
    ) {
        return fail("unsupported compose action".to_owned(), String::new());
    }

    let Some(cli_version) = detect_compose_cli(policy) else {
        return fail(
            "docker compose CLI not available on this host".to_owned(),
            String::new(),
        );
    };

    let mut tls_material: Option<ComposeTlsMaterial> = None;
    if endpoint.is_https() {
        if cli_version != 2 {
            return fail(COMPOSE_HTTPS_UNSUPPORTED.to_owned(), String::new());
        }
        match ComposeTlsMaterial::prepare(endpoint) {
            Ok(material) => tls_material = Some(material),
            Err(err) => return fail(err, String::new()),
        }
    }

    let stacks_root: PathBuf = stacks_root_override
        .map(Path::to_path_buf)
        .unwrap_or_else(default_compose_stacks_root);
    let selected = if req.action == "deploy" {
        prepare_compose_deploy(endpoint, &stacks_root, &req)
    } else {
        resolve_compose_selection(endpoint, inventory, &req, versioned)
    };
    let selected = match selected {
        Ok(s) => s,
        Err(err) => {
            if let Some(mut mat) = tls_material
                && mat.close().is_err()
            {
                return fail(
                    "Compose TLS trust file cleanup failed".to_owned(),
                    String::new(),
                );
            }
            return fail(err, String::new());
        }
    };

    let (action, extra): (&str, &[&str]) = if req.action == "deploy" || req.action == "up" {
        ("up", &["-d"])
    } else {
        (req.action.as_str(), &[])
    };
    let tls_flags = tls_material
        .as_ref()
        .map_or_else(Vec::new, ComposeTlsMaterial::flags);
    let (program, args) =
        compose_command_args(cli_version, &host, &selected, action, extra, &tls_flags);

    let mut run_req = RunRequest::new(program, args);
    run_req.capture = Capture::Combined;
    run_req.output_limit = COMPOSE_ACTION_OUTPUT_LIMIT;
    run_req.timeout = Some(COMPOSE_ACTION_TIMEOUT);
    run_req.current_dir = Some(PathBuf::from(&selected.dir));
    run_req.env_overrides = compose_env_overrides(&host, &selected.name);

    let run_result = policy.run(&run_req);
    let tls_cleanup_failed = tls_material
        .as_mut()
        .is_some_and(|material| material.close().is_err());

    let (mut output, error) = match run_result {
        Ok(finished) => {
            let truncated = finished.truncated;
            let mut text = String::from_utf8_lossy(&finished.output).trim().to_owned();
            if truncated {
                text.push_str("\n...output truncated");
            }
            let err = if finished.timed_out {
                Some("context deadline exceeded".to_owned())
            } else if !finished.status.success() {
                let outcome = go_outcome(Ok(finished), COMPOSE_ACTION_OUTPUT_LIMIT);
                outcome
                    .error
                    .or_else(|| Some("compose command failed".to_owned()))
            } else {
                None
            };
            (text, err)
        }
        Err(err) => (String::new(), Some(err.to_string())),
    };

    if tls_cleanup_failed {
        return DockerComposeResultData {
            request_id,
            success: false,
            output,
            error: "Compose TLS trust file cleanup failed".to_owned(),
        };
    }
    if let Some(err) = error {
        return DockerComposeResultData {
            request_id,
            success: false,
            output,
            error: err,
        };
    }
    on_mutated();
    if output.is_empty() {
        output = String::new();
    }
    DockerComposeResultData {
        request_id,
        success: true,
        output,
        error: String::new(),
    }
}

fn resolve_compose_selection(
    endpoint: &EngineEndpoint,
    inventory: &Inventory,
    req: &DockerComposeActionData,
    versioned: bool,
) -> Result<Selection, String> {
    if !valid_project_name(&req.stack_name) {
        return Err("invalid native Compose project name".to_owned());
    }
    let rows = match block_on_once(endpoint.compose_project_containers(&req.stack_name))? {
        Ok(rows) => rows,
        Err(ComposeLookupError::NoContainers) if req.action == "up" || req.action == "pull" => {
            if let Some(remembered) = inventory.lookup_compose(&req.stack_name) {
                if remembered.dir != req.config_dir
                    || (versioned && remembered.files != req.config_files)
                {
                    return Err(
                        "Compose selection changed; refresh and resubmit the action".to_owned()
                    );
                }
                validate_compose_files(&remembered)?;
                return Ok(remembered);
            }
            return Err(ComposeLookupError::NoContainers.to_string());
        }
        Err(err) => return Err(err.to_string()),
    };

    let stacks = compose::infer(&rows, false);
    if stacks.len() != 1 || !stacks[0].selection_error.is_empty() {
        return Err("Compose project labels are missing or inconsistent".to_owned());
    }
    let stack = &stacks[0];
    let selected = Selection {
        name: stack.name.clone(),
        dir: stack.config_dir.clone(),
        files: stack.config_files.clone(),
    };
    if selected.dir != req.config_dir || (versioned && selected.files != req.config_files) {
        return Err("Compose selection changed; refresh and resubmit the action".to_owned());
    }
    validate_compose_files(&selected)?;
    Ok(selected)
}

fn validate_compose_files(selected: &Selection) -> Result<(), String> {
    if !std::fs::metadata(&selected.dir).is_ok_and(|meta| meta.is_dir()) {
        return Err("Compose project directory is unavailable".to_owned());
    }
    if !files_exist(selected) {
        return Err("Compose config file is not a readable regular file".to_owned());
    }
    Ok(())
}
