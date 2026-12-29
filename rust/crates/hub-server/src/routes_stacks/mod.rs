//! Compose stacks. The Docker API has no Compose, so the agent of a device runs it. The Hub
//! passes the text of a stack on and keeps none of it.

mod list;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use labtether_client_core::container_spec::stack_name;
use labtether_client_core::stacks::{StackAnswer, StackText};
use labtether_hub_core::TokenRegistry;
use labtether_protocol::{
    ComposeText, MAX_STACK_ENV_BYTES, MAX_STACK_TEXT_BYTES, StackRefusal, StackReply, StackRequest,
};

use crate::access;
use crate::audit_log::AuditLog;
use crate::devices::Devices;
use crate::http_util::{ApiError, finish_or_continue, query_value, read_json_body, require_bearer};
use crate::routes_connectors::ConnectorsApiState;
use crate::ws_broker::{AgentBroker, NoStackAnswer};

/// Reading is quick, but Docker can be slow to answer on a busy device.
const READ_LIMIT: Duration = Duration::from_secs(15);
/// The agent stops Compose itself after less time than this.
const RUN_LIMIT: Duration = Duration::from_secs(90 * 60);
/// Escapes can double the length of Compose and `.env` text.
const MAX_BODY_BYTES: usize = 2 * (MAX_STACK_TEXT_BYTES + MAX_STACK_ENV_BYTES) + 4096;

#[derive(Clone)]
pub struct StacksApiState {
    api_tokens: Arc<TokenRegistry>,
    agents: Arc<AgentBroker>,
    devices: Devices,
    audit: AuditLog,
    connectors: ConnectorsApiState,
}

impl StacksApiState {
    pub fn new(
        api_tokens: Arc<TokenRegistry>,
        agents: Arc<AgentBroker>,
        devices: Devices,
        audit: AuditLog,
        connectors: ConnectorsApiState,
    ) -> Self {
        Self {
            api_tokens,
            agents,
            devices,
            audit,
            connectors,
        }
    }
}

/// Returns an authenticated Axum [`Router`] for `/api/v2/stacks`.
pub fn stacks_router(state: StacksApiState) -> Router {
    const STACK: &str = "/api/v2/stacks/{device}/{name}";
    let under = |path: &str| format!("{STACK}/{path}");
    Router::new()
        .route("/api/v2/stacks", get(list::list))
        .route(STACK, put(deploy).delete(remove))
        .route(&under("file"), get(text))
        .route(&under("output"), get(output))
        .route(&under("check"), post(check))
        .route(&under("start"), post(start))
        .route(&under("stop"), post(stop))
        .route(&under("update"), post(update))
        .with_state(state)
}

/// One stack of one device, checked.
struct Target {
    device: String,
    device_name: String,
    name: String,
}

type Named = Path<(String, String)>;

impl StacksApiState {
    async fn target(&self, headers: &HeaderMap, named: Named) -> Result<Target, ApiError> {
        require_bearer(&self.api_tokens, headers)?;
        let Path((device, name)) = named;
        let name = stack_name(&name).map_err(ApiError::bad_request)?.to_owned();
        let device = self.devices.find(&device).await;
        let device = device.ok_or_else(|| ApiError::not_found("This device does not exist."))?;
        Ok(Target {
            device_name: device.name,
            device: device.asset_id,
            name,
        })
    }

    async fn read(&self, target: &Target, request: StackRequest) -> Result<StackReply, ApiError> {
        let asked = self.agents.ask_stacks(&target.device, request, READ_LIMIT);
        said(&target.device_name, asked.await)
    }

    /// Has the agent run Compose, and writes down who asked for what and how it ended. This
    /// goes on when the person closes the app.
    async fn run(
        self,
        target: Target,
        action: &'static str,
        detail: &'static str,
        request: StackRequest,
    ) -> Result<(StatusCode, Json<StackAnswer>), ApiError> {
        let actor = access::actor();
        let work = async move {
            let asked = self.agents.ask_stacks(&target.device, request, RUN_LIMIT);
            let result = said(&target.device_name, asked.await);
            let on = format!("{} on {}", target.name, target.device_name);
            let kind = format!("stack.{action}");
            let (outcome, detail) = match &result {
                Ok(StackReply::Ran { ok: true, .. }) => ("applied", detail),
                // The output can quote the Compose file, so it is not in the audit log.
                Ok(_) => ("failed", "Compose ended with an error."),
                Err(err) => ("failed", err.message()),
            };
            self.audit
                .record_for(&actor, &kind, &on, outcome, detail)
                .await;
            result.and_then(ran)
        };
        Ok(match finish_or_continue(work).await? {
            Some(answer) => (StatusCode::OK, Json(answer?)),
            None => (StatusCode::ACCEPTED, Json(StackAnswer::default())),
        })
    }
}

/// Turns a refusal or a missing answer into a sentence.
fn said(device: &str, answer: Result<StackReply, NoStackAnswer>) -> Result<StackReply, ApiError> {
    match answer {
        Ok(StackReply::Refused { code, message }) => Err(match code {
            StackRefusal::Exists => ApiError::conflict(message).with_code("stack_exists"),
            StackRefusal::Changed => ApiError::conflict(message).with_code("changed"),
            StackRefusal::Foreign | StackRefusal::Busy => ApiError::conflict(message),
            StackRefusal::NotFound => ApiError::not_found(message),
            StackRefusal::Invalid => ApiError::bad_request(message),
            StackRefusal::Failed => ApiError::bad_gateway(format!("{device}: {message}")),
        }),
        Ok(reply) => Ok(reply),
        Err(NoStackAnswer::NotConnected) => {
            Err(ApiError::conflict(format!("{device} is not connected.")))
        }
        Err(NoStackAnswer::NotOffered) => Err(ApiError::conflict(format!(
            "Docker Compose does not run on {device}."
        ))),
        Err(NoStackAnswer::Lost) => Err(ApiError::bad_gateway(format!(
            "The connection to {device} was lost."
        ))),
        Err(NoStackAnswer::Late) => Err(ApiError::gateway_timeout(format!(
            "No answer from {device}."
        ))),
    }
}

fn ran(reply: StackReply) -> Result<StackAnswer, ApiError> {
    match reply {
        StackReply::Ran { ok, output } => Ok(StackAnswer {
            ok: Some(ok),
            output,
        }),
        _ => Err(ApiError::bad_gateway("The device gave another answer.")),
    }
}

async fn posted_text(body: Body) -> Result<StackText, ApiError> {
    let text: StackText = read_json_body(body, MAX_BODY_BYTES).await?;
    if text.text.len() > MAX_STACK_TEXT_BYTES {
        let kilobytes = MAX_STACK_TEXT_BYTES / 1024;
        return Err(ApiError::bad_request(format!(
            "The Compose file can have at most {kilobytes} KB."
        )));
    }
    if let Some(env) = &text.env
        && env.len() > MAX_STACK_ENV_BYTES
    {
        let kilobytes = MAX_STACK_ENV_BYTES / 1024;
        return Err(ApiError::bad_request(format!(
            "The .env file can have at most {kilobytes} KB."
        )));
    }
    Ok(text)
}

fn non_empty_env(env: Option<String>) -> Option<ComposeText> {
    env.filter(|raw| !raw.trim().is_empty()).map(ComposeText)
}

async fn text(
    State(state): State<StacksApiState>,
    named: Named,
    headers: HeaderMap,
) -> Result<Json<StackText>, ApiError> {
    let target = state.target(&headers, named).await?;
    let name = target.name.clone();
    match state.read(&target, StackRequest::Text { name }).await? {
        StackReply::Text { text, env, version } => Ok(Json(StackText {
            text: text.0,
            env: env.map(|env| env.0),
            replace: true,
            version: Some(version).filter(|version| !version.is_empty()),
        })),
        _ => Err(ApiError::bad_gateway("The device gave another answer.")),
    }
}

/// What Compose wrote the last time.
async fn output(
    State(state): State<StacksApiState>,
    named: Named,
    headers: HeaderMap,
) -> Result<Json<StackAnswer>, ApiError> {
    let target = state.target(&headers, named).await?;
    let name = target.name.clone();
    let reply = state.read(&target, StackRequest::Output { name }).await?;
    Ok(Json(ran(reply)?))
}

async fn check(
    State(state): State<StacksApiState>,
    named: Named,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<StackAnswer>, ApiError> {
    let target = state.target(&headers, named).await?;
    let posted = posted_text(body).await?;
    let request = StackRequest::Check {
        name: target.name.clone(),
        text: ComposeText(posted.text),
        env: non_empty_env(posted.env),
    };
    Ok(Json(ran(state.read(&target, request).await?)?))
}

async fn deploy(
    State(state): State<StacksApiState>,
    named: Named,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<StackAnswer>), ApiError> {
    let target = state.target(&headers, named).await?;
    let StackText {
        text,
        env,
        replace,
        version,
    } = posted_text(body).await?;
    let registries = state.connectors.stack_registry_auth();
    let request = StackRequest::Deploy {
        name: target.name.clone(),
        text: ComposeText(text),
        env: non_empty_env(env),
        registries,
        replace,
        version,
    };
    let action = if replace { "change" } else { "create" };
    state.run(target, action, "", request).await
}

async fn start(
    State(state): State<StacksApiState>,
    named: Named,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<StackAnswer>), ApiError> {
    let target = state.target(&headers, named).await?;
    let name = target.name.clone();
    let registries = state.connectors.stack_registry_auth();
    let request = StackRequest::Start { name, registries };
    state.run(target, "start", "", request).await
}

async fn stop(
    State(state): State<StacksApiState>,
    named: Named,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<StackAnswer>), ApiError> {
    let target = state.target(&headers, named).await?;
    let name = target.name.clone();
    state
        .run(target, "stop", "", StackRequest::Stop { name })
        .await
}

async fn update(
    State(state): State<StacksApiState>,
    named: Named,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<StackAnswer>), ApiError> {
    let target = state.target(&headers, named).await?;
    let name = target.name.clone();
    let registries = state.connectors.stack_registry_auth();
    let request = StackRequest::Update { name, registries };
    state.run(target, "update", "", request).await
}

async fn remove(
    State(state): State<StacksApiState>,
    named: Named,
    uri: Uri,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<StackAnswer>), ApiError> {
    let volumes = query_value(&uri, "volumes") == Some("true");
    let detail = if volumes {
        // This destroys data that nothing brings back.
        access::require("docker-admin:write")?;
        "with its volumes"
    } else {
        ""
    };
    let target = state.target(&headers, named).await?;
    let name = target.name.clone();
    let request = StackRequest::Remove { name, volumes };
    state.run(target, "remove", detail, request).await
}
