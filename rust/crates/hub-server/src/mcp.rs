//! Authenticated JSON-RPC 2.0 MCP endpoint backed by [`HubStore`].

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use labtether_hub_core::TokenRegistry;
use labtether_hub_db::{HubStore, MemoryStore, NEVER_SEEN, StoreError};
use serde_json::{Map, Value, json};

use crate::access;
use crate::audit_log::AuditLog;
use crate::http_util::{ct_eq, extract_bearer};

const JSONRPC_VERSION: &str = "2.0";
const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
const MAX_ASSET_ID_BYTES: usize = 255;

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;
const ERR_INTERNAL: i64 = -32603;
/// The caller lacks a scope that the tool needs.
const ERR_NOT_ALLOWED: i64 = -32001;

/// Shared state for the bearer-authenticated MCP JSON-RPC endpoint.
#[derive(Clone)]
pub struct McpState {
    bearer_token: Arc<str>,
    api_tokens: Option<Arc<TokenRegistry>>,
    store: Arc<dyn HubStore>,
    audit: AuditLog,
}

impl McpState {
    pub fn new(store: Arc<dyn HubStore>, bearer_token: impl Into<String>) -> Self {
        Self {
            bearer_token: Arc::from(bearer_token.into()),
            api_tokens: None,
            store,
            audit: AuditLog::default(),
        }
    }

    /// Writes changes to the Hub's shared audit log.
    pub fn with_audit(mut self, audit: AuditLog) -> Self {
        self.audit = audit;
        self
    }

    /// Accepts every token of the shared registry too, so the Hub's own check in front works.
    pub fn with_tokens(mut self, api_tokens: Arc<TokenRegistry>) -> Self {
        self.api_tokens = Some(api_tokens);
        self
    }

    pub fn in_memory(bearer_token: impl Into<String>) -> Self {
        Self::new(Arc::new(MemoryStore::new()), bearer_token)
    }

    pub fn store(&self) -> &Arc<dyn HubStore> {
        &self.store
    }

    fn authorize(&self, headers: &HeaderMap) -> bool {
        let expected = self.bearer_token.as_bytes();
        let candidate = extract_bearer(headers);
        if let (Some(registry), Some(token)) = (&self.api_tokens, candidate)
            && registry.verify(token).is_ok()
        {
            return true;
        }
        matches!(candidate.map(str::as_bytes), Some(t) if !expected.is_empty() && ct_eq(t, expected))
    }
}

/// Mounts `POST /api/v2/mcp` behind bearer authentication.
pub fn mcp_router(state: McpState) -> Router {
    Router::new()
        .route("/api/v2/mcp", post(handle_mcp))
        .with_state(state)
}

async fn handle_mcp(State(state): State<McpState>, headers: HeaderMap, body: String) -> Response {
    if !state.authorize(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized", "message": "missing or invalid bearer token" })),
        )
            .into_response();
    }
    let Ok(request) = serde_json::from_str::<Value>(&body) else {
        return rpc_error(Value::Null, ERR_PARSE, "parse error");
    };
    let Some(obj) = request.as_object() else {
        return rpc_error(
            Value::Null,
            ERR_INVALID_REQUEST,
            "request must be an object",
        );
    };
    let id = match parse_id(obj.get("id")) {
        Ok(id) => id,
        Err(msg) => return rpc_error(Value::Null, ERR_INVALID_REQUEST, msg),
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return rpc_error(id, ERR_INVALID_REQUEST, "jsonrpc must be '2.0'");
    }
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return rpc_error(id, ERR_INVALID_REQUEST, "method must be a string");
    };
    let params = obj.get("params");
    match method {
        "initialize" => handle_initialize(id, params),
        "tools/list" => handle_tools_list(id, params),
        "tools/call" => handle_tools_call(&state, id, params).await,
        _ => rpc_error(id, ERR_METHOD_NOT_FOUND, "method not found"),
    }
}

fn validate_optional_object(params: Option<&Value>) -> Result<(), &'static str> {
    match params {
        None | Some(Value::Null) | Some(Value::Object(_)) => Ok(()),
        Some(_) => Err("params must be an object"),
    }
}

fn handle_initialize(id: Value, params: Option<&Value>) -> Response {
    if let Err(msg) = validate_optional_object(params) {
        return rpc_error(id, ERR_INVALID_PARAMS, msg);
    }
    rpc_result(
        id,
        json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "LabTether", "version": crate::VERSION }
        }),
    )
}

fn tool_spec(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    json!({ "name": name, "description": description, "inputSchema": schema })
}

fn handle_tools_list(id: Value, params: Option<&Value>) -> Response {
    if let Err(msg) = validate_optional_object(params) {
        return rpc_error(id, ERR_INVALID_PARAMS, msg);
    }
    let tools = vec![
        tool_spec(
            "list_nodes",
            "List managed devices and their current status.",
            json!({}),
            &[],
        ),
        tool_spec(
            "list_alerts",
            "List alerts stored in the Hub.",
            json!({ "active_only": { "type": "boolean", "description": "Return only active alerts when true." } }),
            &[],
        ),
        tool_spec(
            "acknowledge_alert",
            "Acknowledge the alert for a device asset ID.",
            json!({ "asset_id": { "type": "string", "description": "Asset ID of the alert to acknowledge." } }),
            &["asset_id"],
        ),
        tool_spec(
            "export_snapshot_summary",
            "Return Hub snapshot version, timestamp, and record counts.",
            json!({}),
            &[],
        ),
    ];
    rpc_result(id, json!({ "tools": tools }))
}

async fn handle_tools_call(state: &McpState, id: Value, params: Option<&Value>) -> Response {
    let Some(params_obj) = params.and_then(Value::as_object) else {
        return rpc_error(id, ERR_INVALID_PARAMS, "params must be an object");
    };
    let Some(name) = params_obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return rpc_error(id, ERR_INVALID_PARAMS, "tool name is required");
    };
    let empty = Map::new();
    let args = match params_obj.get("arguments") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(map)) => map,
        Some(_) => return rpc_error(id, ERR_INVALID_PARAMS, "arguments must be an object"),
    };
    // The route itself needs only one scope, so each tool asks for what its data needs.
    let scopes: &[&str] = match name {
        "list_nodes" => &["assets:read"],
        "list_alerts" => &["alerts:read"],
        "acknowledge_alert" => &["alerts:write"],
        "export_snapshot_summary" => &["assets:read", "alerts:read"],
        _ => &[],
    };
    for scope in scopes {
        if let Err(refusal) = access::require(scope) {
            return rpc_error(id, ERR_NOT_ALLOWED, refusal.message());
        }
    }
    match name {
        "list_nodes" => match state.store.list_assets().await {
            Ok(assets) => {
                let mut nodes = json!(assets);
                for node in nodes.as_array_mut().into_iter().flatten() {
                    if node["last_seen_unix"] == NEVER_SEEN {
                        node["last_seen_unix"] = Value::Null;
                    }
                }
                tool_json(id, &nodes)
            }
            Err(_) => rpc_error(id, ERR_INTERNAL, "failed to list nodes"),
        },
        "list_alerts" => {
            let active_only = match args.get("active_only") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => {
                    return rpc_error(id, ERR_INVALID_PARAMS, "active_only must be a boolean");
                }
            };
            match state.store.list_alerts().await {
                Ok(alerts) => {
                    let out: Vec<_> = alerts
                        .into_iter()
                        .filter(|a| !active_only || a.active)
                        .collect();
                    tool_json(id, &out)
                }
                Err(_) => rpc_error(id, ERR_INTERNAL, "failed to list alerts"),
            }
        }
        "acknowledge_alert" => {
            let asset_id = match require_asset_id(args) {
                Ok(value) => value,
                Err(msg) => return rpc_error(id, ERR_INVALID_PARAMS, msg),
            };
            match state.store.acknowledge_alert(&asset_id).await {
                Ok(alert) => {
                    let audit = &state.audit;
                    audit
                        .record("alert.acknowledged", &alert.asset_id, "applied", "")
                        .await;
                    tool_json(id, &alert)
                }
                Err(StoreError::NotFound(_)) => rpc_result(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": format!("alert not found for asset {asset_id}") }],
                        "isError": true
                    }),
                ),
                Err(_) => rpc_error(id, ERR_INTERNAL, "failed to acknowledge alert"),
            }
        }
        "export_snapshot_summary" => match state.store.export_snapshot().await {
            Ok(snap) => {
                let summary = json!({
                    "format_version": snap.format_version,
                    "exported_unix": snap.exported_unix,
                    "asset_count": snap.assets.len(),
                    "online_asset_count": snap.assets.iter().filter(|a| a.status.eq_ignore_ascii_case("online")).count(),
                    "alert_count": snap.alerts.len(),
                    "active_alert_count": snap.alerts.iter().filter(|a| a.active).count(),
                    "acknowledged_alert_count": snap.alerts.iter().filter(|a| a.acknowledged).count(),
                });
                tool_json(id, &summary)
            }
            Err(_) => rpc_error(id, ERR_INTERNAL, "failed to export snapshot summary"),
        },
        _ => rpc_error(id, ERR_INVALID_PARAMS, "unknown tool"),
    }
}

fn require_asset_id(args: &Map<String, Value>) -> Result<String, &'static str> {
    let raw = args
        .get("asset_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("asset_id is required")?;
    if raw.len() > MAX_ASSET_ID_BYTES {
        return Err("asset_id exceeds 255 byte limit");
    }
    if raw
        .bytes()
        .any(|b| matches!(b, 0 | b'/' | b'\\' | b'\r' | b'\n'))
    {
        return Err("asset_id contains invalid characters");
    }
    Ok(raw.to_owned())
}

fn parse_id(raw: Option<&Value>) -> Result<Value, &'static str> {
    match raw {
        None => Ok(Value::Null),
        Some(v @ (Value::Null | Value::Number(_) | Value::String(_))) => Ok(v.clone()),
        Some(_) => Err("id must be a string, number, or null"),
    }
}

fn tool_json<T: serde::Serialize>(id: Value, value: &T) -> Response {
    match serde_json::to_string_pretty(value) {
        Ok(text) => rpc_result(
            id,
            json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
        ),
        Err(_) => rpc_error(id, ERR_INTERNAL, "failed to encode tool output"),
    }
}

fn rpc_result(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "result": result })),
    )
        .into_response()
}

fn rpc_error(id: Value, code: i64, message: &str) -> Response {
    (
        StatusCode::OK,
        Json(json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "error": { "code": code, "message": message } })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::sync::Arc;

    use axum::http::StatusCode;
    use labtether_hub_db::{HubStore, MemoryStore, StoredAlert, StoredAsset, unix_now};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    use super::{ERR_INVALID_PARAMS, ERR_METHOD_NOT_FOUND, McpState, mcp_router};

    async fn spawn(state: McpState) -> (SocketAddr, oneshot::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mcp_router(state))
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });
        (addr, tx)
    }

    async fn post(addr: SocketAddr, tok: Option<&str>, body: Value) -> (u16, Value) {
        let payload = body.to_string();
        let auth = tok
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        let raw = format!(
            "POST /api/v2/mcp HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        tokio::task::spawn_blocking(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            s.write_all(raw.as_bytes()).unwrap();
            let mut resp = String::new();
            s.read_to_string(&mut resp).unwrap();
            let (head, body) = resp.split_once("\r\n\r\n").unwrap();
            let code = head
                .lines()
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap()
                .parse()
                .unwrap();
            (code, serde_json::from_str(body).unwrap())
        })
        .await
        .unwrap()
    }

    fn text_json(resp: &Value) -> Value {
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// Risk: unauthenticated callers could invoke MCP tools or acknowledge alerts.
    #[tokio::test]
    async fn rejects_unauthenticated_requests() {
        let (addr, tx) = spawn(McpState::in_memory("mcp-secret")).await;
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        assert_eq!(
            post(addr, None, req.clone()).await.0,
            StatusCode::UNAUTHORIZED.as_u16()
        );
        assert_eq!(
            post(addr, Some("wrong"), req).await.0,
            StatusCode::UNAUTHORIZED.as_u16()
        );
        let _ = tx.send(());
    }

    /// Risk: handshake, tool discovery, store tools, or JSON-RPC error codes drift from spec.
    #[tokio::test]
    async fn handles_initialize_list_calls_and_errors() {
        let store = Arc::new(MemoryStore::new());
        store
            .upsert_asset(StoredAsset {
                asset_id: "node-01".into(),
                name: "nas01".into(),
                status: "degraded".into(),
                platform: "linux".into(),
                capabilities: vec!["metrics".into()],
                last_seen_unix: unix_now(),
                ..StoredAsset::default()
            })
            .await
            .unwrap();
        store
            .upsert_alert(StoredAlert {
                asset_id: "node-01".into(),
                asset_name: "nas01".into(),
                summary: "nas01 reported status degraded".into(),
                active: true,
                acknowledged: false,
                updated_unix: unix_now(),
                ..StoredAlert::default()
            })
            .await
            .unwrap();
        let (addr, tx) = spawn(McpState::new(store, "mcp-secret")).await;
        let call = |id, method, params| {
            post(
                addr,
                Some("mcp-secret"),
                json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
            )
        };
        let (st, init) = call(1, "initialize", json!({})).await;
        assert_eq!(
            (st, init["result"]["serverInfo"]["name"].as_str()),
            (200, Some("LabTether"))
        );
        let (_, list) = call(2, "tools/list", json!(null)).await;
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "list_nodes",
                "list_alerts",
                "acknowledge_alert",
                "export_snapshot_summary"
            ]
        );
        let (_, nodes) = call(3, "tools/call", json!({ "name": "list_nodes" })).await;
        assert_eq!(text_json(&nodes)[0]["asset_id"], "node-01");
        let (_, ack) = call(
            4,
            "tools/call",
            json!({ "name": "acknowledge_alert", "arguments": { "asset_id": "node-01" } }),
        )
        .await;
        assert_eq!(text_json(&ack)["acknowledged"], true);
        let (_, sum) = call(
            5,
            "tools/call",
            json!({ "name": "export_snapshot_summary" }),
        )
        .await;
        assert_eq!(text_json(&sum)["acknowledged_alert_count"], 1);
        let (_, bad_tool) = call(
            6,
            "tools/call",
            json!({ "name": "shell_exec", "arguments": {} }),
        )
        .await;
        assert_eq!(bad_tool["error"]["code"], ERR_INVALID_PARAMS);
        let (_, bad_method) = call(7, "resources/list", json!({})).await;
        assert_eq!(bad_method["error"]["code"], ERR_METHOD_NOT_FOUND);
        let _ = tx.send(());
    }
}
