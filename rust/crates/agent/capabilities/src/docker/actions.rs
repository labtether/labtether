//! Docker lifecycle action handler (`docker.action` -> `docker.action.result`).
//! Ported from Go's `internal/agentcore/docker/actions.go`.

use std::time::Duration;

use labtether_protocol::{DockerActionData, DockerActionResultData};

use super::engine::block_on_once;
use super::engine_ops::{CreateContainerRequest, PortBinding};
use super::log_decode::collect_container_logs;
use super::transport::EngineEndpoint;

const DOCKER_ACTION_TIMEOUT: Duration = Duration::from_secs(30);

/// Matches Go's `^[a-zA-Z0-9][a-zA-Z0-9_.\-]*$` with max length 128.
pub(crate) fn is_valid_container_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 128 {
        return false;
    }
    let mut bytes = id.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Executes one `docker.action` request and triggers `on_mutated` when a
/// mutating action succeeds.
pub(crate) fn handle_docker_action(
    endpoint: &EngineEndpoint,
    req: DockerActionData,
    on_mutated: impl FnOnce(),
) -> DockerActionResultData {
    let needs_id = matches!(
        req.action.as_str(),
        "container.start"
            | "container.stop"
            | "container.restart"
            | "container.kill"
            | "container.remove"
            | "container.pause"
            | "container.unpause"
            | "container.logs"
    );
    if needs_id && !is_valid_container_id(&req.container_id) {
        return DockerActionResultData {
            request_id: req.request_id,
            success: false,
            error: format!("invalid container ID {:?}", req.container_id),
            data: String::new(),
        };
    }

    let action = req.action.clone();
    let outcome = block_on_once(dispatch_docker_action(endpoint, &req)).unwrap_or_else(Err);

    match outcome {
        Ok(data) => {
            if action != "container.logs" {
                on_mutated();
            }
            DockerActionResultData {
                request_id: req.request_id,
                success: true,
                error: String::new(),
                data,
            }
        }
        Err(err) => DockerActionResultData {
            request_id: req.request_id,
            success: false,
            error: err,
            data: String::new(),
        },
    }
}

async fn dispatch_docker_action(
    endpoint: &EngineEndpoint,
    req: &DockerActionData,
) -> Result<String, String> {
    let param = |key: &str| req.params.get(key).map(String::as_str).unwrap_or("");
    match req.action.as_str() {
        "container.create" => {
            let image = param("image").trim();
            if image.is_empty() {
                return Err("image is required".to_owned());
            }
            let create = CreateContainerRequest {
                name: param("name").trim().to_owned(),
                image: image.to_owned(),
                command: split_docker_param_list(param("command"), ' '),
                environment: split_docker_param_list(param("env"), ','),
                port_bindings: parse_docker_port_bindings(param("ports")),
            };
            let id = endpoint
                .create_container(&create, DOCKER_ACTION_TIMEOUT)
                .await?;
            if let Err(err) = endpoint.start_container(&id, DOCKER_ACTION_TIMEOUT).await {
                return Err(format!(
                    "container created ({id}) but failed to start: {err}"
                ));
            }
            Ok(id)
        }
        "container.start" => {
            endpoint
                .start_container(&req.container_id, DOCKER_ACTION_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "container.stop" => {
            let timeout = parse_int_or(param("timeout"), 10);
            endpoint
                .stop_container(&req.container_id, timeout, DOCKER_ACTION_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "container.restart" => {
            let timeout = parse_int_or(param("timeout"), 10);
            endpoint
                .restart_container(&req.container_id, timeout, DOCKER_ACTION_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "container.kill" => {
            let signal = match param("signal") {
                "" => "SIGKILL",
                other => other,
            };
            endpoint
                .kill_container(&req.container_id, signal, DOCKER_ACTION_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "container.remove" => {
            let force = param("force") == "true";
            endpoint
                .remove_container(&req.container_id, force, DOCKER_ACTION_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "container.pause" => {
            endpoint
                .pause_container(&req.container_id, DOCKER_ACTION_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "container.unpause" => {
            endpoint
                .unpause_container(&req.container_id, DOCKER_ACTION_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "container.logs" => {
            let mut tail = parse_int_or(param("tail"), 200);
            if tail <= 0 {
                tail = 200;
            }
            if tail > 5000 {
                tail = 5000;
            }
            let timestamps = param("timestamps").trim().eq_ignore_ascii_case("true");
            collect_container_logs(
                endpoint,
                &req.container_id,
                tail,
                timestamps,
                DOCKER_ACTION_TIMEOUT,
            )
            .await
        }
        "image.pull" => {
            let image_ref = if !req.image_ref.is_empty() {
                req.image_ref.as_str()
            } else {
                param("image")
            };
            if image_ref.is_empty() {
                return Err("image reference required".to_owned());
            }
            endpoint
                .pull_image(image_ref, DOCKER_ACTION_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "image.remove" => {
            let image_ref = if !req.image_ref.is_empty() {
                req.image_ref.as_str()
            } else {
                param("image")
            };
            let force = param("force") == "true";
            endpoint
                .remove_image(image_ref, force, DOCKER_ACTION_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        other => Err(format!("unsupported Docker action: {other}")),
    }
}

fn parse_int_or(raw: &str, default: i64) -> i64 {
    raw.trim().parse().unwrap_or(default)
}

pub(crate) fn split_docker_param_list(raw: &str, preferred_separator: char) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let parts: Vec<&str> = if preferred_separator == ',' {
        trimmed.split([',', '\n', '\r']).collect()
    } else if trimmed.contains('\n') || trimmed.contains('\r') {
        trimmed.split(['\n', '\r']).collect()
    } else {
        trimmed.split_whitespace().collect()
    };
    parts
        .into_iter()
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

pub(crate) fn parse_docker_port_bindings(raw: &str) -> Vec<PortBinding> {
    let entries = split_docker_param_list(raw, ',');
    let mut result = Vec::with_capacity(entries.len());
    for entry in entries {
        let parts: Vec<&str> = entry.split(':').collect();
        if parts.len() != 2 {
            continue;
        }
        let host_port = parts[0].trim();
        let container_part = parts[1].trim();
        if host_port.is_empty() || container_part.is_empty() {
            continue;
        }
        let (container_port, protocol) = match container_part.split_once('/') {
            Some((port, proto)) => {
                let p = proto.trim();
                (port.trim(), if p.is_empty() { "tcp" } else { p })
            }
            None => (container_part, "tcp"),
        };
        if container_port.is_empty() {
            continue;
        }
        result.push(PortBinding {
            host_port: host_port.to_owned(),
            container_port: container_port.to_owned(),
            protocol: protocol.to_ascii_lowercase(),
        });
    }
    result
}
