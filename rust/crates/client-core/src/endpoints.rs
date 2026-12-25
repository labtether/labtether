//! Typed v2 Hub API DTOs and endpoint methods for [`HubClient`].

use std::collections::BTreeMap;
use std::fmt;

use http::Method;
#[cfg(not(target_family = "wasm"))]
use labtether_pq_crypto::root_cert_store_from_pem;
use serde::{Deserialize, Serialize};
use url::form_urlencoded::Serializer;

use crate::{ClientError, HubClient};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub parent_group_id: Option<String>,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default)]
    pub node_count: u32,
    #[serde(default)]
    pub updated_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyEdgeSummary {
    pub id: String,
    pub source_asset_id: String,
    pub target_asset_id: String,
    pub relationship_type: String,
    #[serde(default)]
    pub criticality: String,
    #[serde(default)]
    pub origin: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSummary {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub status: String,
    pub host_asset_id: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerSummary {
    pub id: String,
    pub host_asset_id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    #[serde(default)]
    pub ports: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntrySummary {
    pub id: String,
    pub asset_id: String,
    pub source: String,
    pub level: String,
    pub message: String,
    pub timestamp_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertRuleSummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub kind: String,
    pub severity: String,
    #[serde(default)]
    pub target_scope: String,
    #[serde(default)]
    pub updated_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertSilenceSummary {
    pub id: String,
    #[serde(default)]
    pub matchers: BTreeMap<String, String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub created_by: String,
    pub starts_unix: i64,
    pub ends_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub step_count: u32,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub created_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionStepResult {
    pub name: String,
    pub target: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRunResponse {
    pub action_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_count: Option<u32>,
    #[serde(default)]
    pub steps: Vec<ActionStepResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleSummary {
    pub id: String,
    pub name: String,
    pub cron_expr: String,
    #[serde(default)]
    pub targets: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub last_run_unix: Option<i64>,
    #[serde(default)]
    pub next_run_unix: Option<i64>,
    #[serde(default)]
    pub last_run_status: Option<String>,
}

/// Its `Debug` output redacts `url`, which often has a token in it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookSummary {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub events: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub last_triggered_unix: Option<i64>,
}

impl fmt::Debug for WebhookSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookSummary")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("url", &"[REDACTED]")
            .field("events", &self.events)
            .field("enabled", &self.enabled)
            .field("created_by", &self.created_by)
            .field("last_triggered_unix", &self.last_triggered_unix)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEventSummary {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub actor_id: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub decision: Option<String>,
    /// The name of the target, what was asked, or why it failed. That depends on `kind`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub timestamp_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheckSummary {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub check_type: String,
    pub target: String,
    pub interval_seconds: u32,
    pub enabled: bool,
    #[serde(default)]
    pub last_status: Option<String>,
    #[serde(default)]
    pub last_run_unix: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhoAmIResponse {
    pub user_id: String,
    pub role: String,
    pub auth_type: String,
    #[serde(default)]
    pub key_id: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub allowed_assets: Vec<String>,
}

/// Rejects path segments that are empty, `.`, contain slashes, `..`, whitespace, or control chars.
pub fn validate_path_segment<'a>(segment: &'a str, field: &str) -> Result<&'a str, ClientError> {
    if segment.is_empty()
        || segment == "."
        || segment.contains('/')
        || segment.contains('\\')
        || segment.contains("..")
        || segment
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(ClientError::InvalidUrl(format!(
            "invalid {field} path segment"
        )));
    }
    Ok(segment)
}

fn build_query_path(base: &str, params: &[(&str, &str)]) -> String {
    if params.is_empty() {
        return base.to_owned();
    }
    let mut serializer = Serializer::new(String::new());
    for &(key, value) in params {
        serializer.append_pair(key, value);
    }
    format!("{base}?{}", serializer.finish())
}

/// The address of [`HubClient::list_logs`], for [`HubClient::read_if_changed`].
pub fn logs_path(asset_id: Option<&str>, level: Option<&str>, limit: Option<u32>) -> String {
    let limit_text = limit.map(|n| n.to_string());
    let mut params = Vec::new();
    if let Some(id) = asset_id.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(("asset_id", id));
    }
    if let Some(lvl) = level.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(("level", lvl));
    }
    if let Some(ref count) = limit_text {
        params.push(("limit", count.as_str()));
    }
    build_query_path("api/v2/logs", &params)
}

/// The address of [`HubClient::list_audit_events`], for [`HubClient::read_if_changed`].
pub fn audit_events_path(limit: Option<u32>) -> String {
    let limit_text = limit.map(|n| n.to_string());
    let mut params = Vec::new();
    if let Some(ref count) = limit_text {
        params.push(("limit", count.as_str()));
    }
    build_query_path("api/v2/audit/events", &params)
}

impl HubClient {
    /// Creates a Hub client trusting the given PEM-encoded CA certificate bundle.
    #[cfg(not(target_family = "wasm"))]
    pub fn with_ca_pem(
        base_url: &str,
        token: Option<String>,
        ca_pem: &[u8],
        strict_pq: bool,
    ) -> Result<Self, ClientError> {
        let roots =
            root_cert_store_from_pem(ca_pem).map_err(|e| ClientError::Transport(e.to_string()))?;
        Self::with_root_certs(base_url, token, roots, strict_pq)
    }

    pub async fn whoami(&self) -> Result<WhoAmIResponse, ClientError> {
        self.send_json(Method::GET, "api/v2/whoami", Option::<&()>::None)
            .await
    }

    pub async fn list_groups(&self) -> Result<Vec<GroupSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/groups", Option::<&()>::None)
            .await
    }

    pub async fn list_topology_edges(&self) -> Result<Vec<TopologyEdgeSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/edges", Option::<&()>::None)
            .await
    }

    pub async fn list_services(&self) -> Result<Vec<ServiceSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/web-services", Option::<&()>::None)
            .await
    }

    pub async fn list_alert_rules(&self) -> Result<Vec<AlertRuleSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/alerts/rules", Option::<&()>::None)
            .await
    }

    pub async fn list_alert_silences(&self) -> Result<Vec<AlertSilenceSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/alerts/silences", Option::<&()>::None)
            .await
    }

    pub async fn list_actions(&self) -> Result<Vec<ActionSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/actions", Option::<&()>::None)
            .await
    }

    pub async fn run_action(&self, id: &str) -> Result<ActionRunResponse, ClientError> {
        let id = validate_path_segment(id, "action id")?;
        self.send_json(
            Method::POST,
            &format!("api/v2/actions/{id}/run"),
            Option::<&()>::None,
        )
        .await
    }

    pub async fn list_schedules(&self) -> Result<Vec<ScheduleSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/schedules", Option::<&()>::None)
            .await
    }

    pub async fn list_webhooks(&self) -> Result<Vec<WebhookSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/webhooks", Option::<&()>::None)
            .await
    }

    pub async fn list_logs(
        &self,
        asset_id: Option<&str>,
        level: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Vec<LogEntrySummary>, ClientError> {
        let path = logs_path(asset_id, level, limit);
        self.send_json(Method::GET, &path, Option::<&()>::None)
            .await
    }

    pub async fn list_audit_events(
        &self,
        limit: Option<u32>,
    ) -> Result<Vec<AuditEventSummary>, ClientError> {
        let path = audit_events_path(limit);
        self.send_json(Method::GET, &path, Option::<&()>::None)
            .await
    }

    pub async fn list_health_checks(&self) -> Result<Vec<HealthCheckSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/synthetic-checks", Option::<&()>::None)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use serde::Serialize;
    use serde::de::DeserializeOwned;

    use super::{
        ActionRunResponse, ActionSummary, AlertRuleSummary, AlertSilenceSummary, AuditEventSummary,
        ContainerSummary, GroupSummary, HealthCheckSummary, LogEntrySummary, ScheduleSummary,
        ServiceSummary, TopologyEdgeSummary, WebhookSummary, WhoAmIResponse, audit_events_path,
        logs_path, validate_path_segment,
    };
    use crate::{ClientError, HubClient};

    fn assert_json_round_trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(raw: &str) {
        let expected: serde_json::Value = serde_json::from_str(raw).expect("parse fixture json");
        let decoded: T = serde_json::from_str(raw).expect("decode dto");
        let reencoded = serde_json::to_value(&decoded).expect("encode dto");
        assert_eq!(reencoded, expected);
        let reparsed: T = serde_json::from_value(reencoded).expect("re-decode dto");
        assert_eq!(reparsed, decoded);
    }

    /// Risk: unsafe path segments let callers traverse Hub API routes or inject control bytes.
    #[test]
    fn validate_path_segment_rejects_traversal_and_unsafe_characters() {
        const BAD: &[&str] = &[
            "", ".", "..", "../esc", "a/b", "a\\b", "a..b", " a", "a ", "a b", "a\nb", "a\tb",
            "a\0b", "a\x1bb", "a\x7fb",
        ];
        for bad in BAD {
            assert!(
                matches!(
                    validate_path_segment(bad, "action id"),
                    Err(ClientError::InvalidUrl(_))
                ),
                "expected rejection for {bad:?}"
            );
        }
        assert_eq!(
            validate_path_segment("act_01", "action id").unwrap(),
            "act_01"
        );
        assert_eq!(
            validate_path_segment("node-01.example", "asset id").unwrap(),
            "node-01.example"
        );
    }

    /// Risk: empty or malformed CA PEM input must fail closed instead of constructing a client
    /// with an empty trust store.
    #[test]
    fn with_ca_pem_rejects_invalid_or_empty_pem() {
        assert!(matches!(
            HubClient::with_ca_pem("https://hub.example.test", None, b"", true),
            Err(ClientError::Transport(_))
        ));
        let invalid = b"-----BEGIN CERTIFICATE-----\nnot-valid-der\n-----END CERTIFICATE-----\n";
        assert!(matches!(
            HubClient::with_ca_pem("https://hub.example.test", None, invalid, true),
            Err(ClientError::Transport(_))
        ));
    }

    /// Risk: unescaped query parameters or empty filters can alter Hub log/audit queries.
    #[test]
    fn query_paths_encode_parameters_and_omit_blank_filters() {
        assert_eq!(logs_path(None, Some("  "), None), "api/v2/logs");
        assert_eq!(
            logs_path(Some("node 01&x=1"), Some("error"), Some(50)),
            "api/v2/logs?asset_id=node+01%26x%3D1&level=error&limit=50"
        );
        assert_eq!(audit_events_path(None), "api/v2/audit/events");
        assert_eq!(audit_events_path(Some(25)), "api/v2/audit/events?limit=25");
    }

    /// Risk: serde renames or missing fields break wire compatibility between Hub and clients.
    #[test]
    fn endpoint_dtos_round_trip_json() {
        assert_json_round_trip::<GroupSummary>(
            r#"{"id":"grp-1","name":"Core","slug":"core","parent_group_id":"grp-root","sort_order":1,"node_count":4,"updated_unix":1700000001}"#,
        );
        assert_json_round_trip::<TopologyEdgeSummary>(
            r#"{"id":"edge-1","source_asset_id":"node-01","target_asset_id":"node-02","relationship_type":"hosts","criticality":"high","origin":"manual"}"#,
        );
        assert_json_round_trip::<ServiceSummary>(
            r#"{"id":"svc-1","name":"Proxy","category":"Network","status":"online","host_asset_id":"node-01","url":"https://proxy.example.test"}"#,
        );
        assert_json_round_trip::<ContainerSummary>(
            r#"{"id":"ctr-1","host_asset_id":"node-01","name":"caddy","image":"caddy:2","state":"running","status":"Up 2 days","ports":["443/tcp"]}"#,
        );
        assert_json_round_trip::<LogEntrySummary>(
            r#"{"id":"log-1","asset_id":"node-01","source":"systemd","level":"warn","message":"disk queue high","timestamp_unix":1700000005}"#,
        );
        assert_json_round_trip::<AlertRuleSummary>(
            r#"{"id":"rule-1","name":"High CPU","status":"enabled","kind":"threshold","severity":"warning","target_scope":"fleet","updated_unix":1700000006}"#,
        );
        assert_json_round_trip::<AlertSilenceSummary>(
            r#"{"id":"sil-1","matchers":{"asset_id":"node-01"},"reason":"maintenance","created_by":"demo-user","starts_unix":1700000000,"ends_unix":1700003600}"#,
        );
        assert_json_round_trip::<ActionSummary>(
            r#"{"id":"act-1","name":"Restart proxy","description":"Reloads proxy","step_count":1,"targets":["node-01"],"created_by":"demo-user"}"#,
        );
        assert_json_round_trip::<ActionRunResponse>(
            r#"{"action_id":"act-1","steps":[{"name":"reload","target":"node-01","status":"succeeded","exit_code":0,"error":null,"duration_ms":120}]}"#,
        );
        assert_json_round_trip::<ScheduleSummary>(
            r#"{"id":"sch-1","name":"Nightly check","cron_expr":"0 3 * * *","targets":["node-01"],"enabled":true,"last_run_unix":1700000008,"next_run_unix":1700086408,"last_run_status":"succeeded"}"#,
        );
        assert_json_round_trip::<WebhookSummary>(
            r#"{"id":"wh-1","name":"Alert hook","url":"https://hooks.example.test/alerts","events":["alert.firing"],"enabled":true,"created_by":"demo-user","last_triggered_unix":null}"#,
        );
        assert_json_round_trip::<AuditEventSummary>(
            r#"{"id":"aud-1","type":"action.run","actor_id":"demo-user","target":"node-01","decision":"allowed","summary":"Check disks","timestamp_unix":1700000010}"#,
        );
        assert_json_round_trip::<HealthCheckSummary>(
            r#"{"id":"chk-1","name":"Hub health","check_type":"http","target":"https://hub.example.test/healthz","interval_seconds":60,"enabled":true,"last_status":"up","last_run_unix":1700000011}"#,
        );
        assert_json_round_trip::<WhoAmIResponse>(
            r#"{"user_id":"demo-user","role":"admin","auth_type":"api_key","key_id":"key-1","scopes":["assets:read"],"allowed_assets":["node-01"]}"#,
        );
    }

    /// Risk: `hub-server` fleet/admin payloads carry both legacy (`created_unix`, `metric`) and
    /// canonical (`updated_unix`, `kind`) fields, or omit optional fields; clients must decode them.
    #[test]
    fn endpoint_dtos_decode_hub_server_fleet_and_admin_payloads() {
        let group: GroupSummary = serde_json::from_str(
            r#"{"id":"grp-1","name":"Core","slug":"core","description":"Primary","asset_ids":["node-01"],"node_count":1,"maintenance_windows":[],"created_unix":1700000001,"updated_unix":1700000001}"#,
        )
        .expect("decode fleet group");
        assert_eq!(group.slug, "core");
        assert_eq!(group.node_count, 1);
        assert_eq!(group.updated_unix, 1_700_000_001);

        let action: ActionSummary = serde_json::from_str(
            r#"{"id":"act-1","name":"Restart","description":"Reload","steps":[],"step_count":0,"targets":[],"created_unix":1700000002}"#,
        )
        .expect("decode fleet action");
        assert_eq!(action.created_by, "");

        let run: ActionRunResponse = serde_json::from_str(
            r#"{"id":"run-1","action_id":"act-1","status":"queued","step_count":2,"created_unix":1700000003}"#,
        )
        .expect("decode fleet action run");
        assert_eq!(run.status.as_deref(), Some("queued"));
        assert_eq!(run.step_count, Some(2));
        assert!(run.steps.is_empty());

        let hook: WebhookSummary = serde_json::from_str(
            r#"{"id":"wh-1","name":"Alerts","url":"https://hooks.example.test","events":["alert.firing"],"has_secret":true,"enabled":true,"created_unix":1700000004}"#,
        )
        .expect("decode fleet webhook");
        assert_eq!(hook.created_by, "");

        let rule: AlertRuleSummary = serde_json::from_str(
            r#"{"id":"rule-1","name":"High CPU","metric":"cpu_percent","kind":"cpu_percent","status":"enabled","comparator":"gt","threshold":90.0,"severity":"warning","target_scope":"fleet","enabled":true,"created_unix":1700000005,"updated_unix":1700000005}"#,
        )
        .expect("decode admin alert rule");
        assert_eq!(rule.kind, "cpu_percent");
        assert_eq!(rule.status, "enabled");
        assert_eq!(rule.target_scope, "fleet");
        assert_eq!(rule.updated_unix, 1_700_000_005);

        let silence: AlertSilenceSummary = serde_json::from_str(
            r#"{"id":"sil-1","starts_unix":1700000000,"ends_unix":1700003600}"#,
        )
        .expect("decode admin alert silence");
        assert_eq!(silence.created_by, "");
    }
}
