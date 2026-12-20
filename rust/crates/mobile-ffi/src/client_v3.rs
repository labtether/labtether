//! Extended UniFFI client exposing typed `HubClient` endpoints and custom CA setup.

use labtether_client_core::HubClient;
use labtether_client_core::endpoints::{ActionRunResponse, ActionStepResult};
use tokio::runtime::{Builder, Runtime};

use crate::MobileError;
use crate::models::{
    MobileAction, MobileAuditEvent, MobileGroup, MobileHealthCheck, MobileLogEntry, MobileSchedule,
    MobileService, MobileWhoAmI,
};
use crate::models_extra::{MobileAlertRule, MobileAlertSilence, MobileTopologyEdge, MobileWebhook};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileActionRunResult {
    pub action_id: String,
    pub status: String,
    pub ran_steps: u32,
}

impl From<ActionRunResponse> for MobileActionRunResult {
    fn from(value: ActionRunResponse) -> Self {
        let (status, ran_steps) = if value.steps.is_empty() {
            let status = value
                .status
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "completed".to_owned());
            (status, value.step_count.unwrap_or(0))
        } else {
            let ran_steps = u32::try_from(value.steps.len()).unwrap_or(u32::MAX);
            let status = summarize_action_status(&value.steps);
            (status, ran_steps)
        };
        Self {
            action_id: value.action_id,
            status,
            ran_steps,
        }
    }
}

fn is_failed_step(step: &ActionStepResult) -> bool {
    step.error
        .as_deref()
        .is_some_and(|err| !err.trim().is_empty())
        || step.exit_code.is_some_and(|code| code != 0)
        || step.status.as_deref().is_some_and(|status| {
            matches!(
                status.trim().to_ascii_lowercase().as_str(),
                "failed" | "error"
            )
        })
}

fn summarize_action_status(steps: &[ActionStepResult]) -> String {
    if steps.is_empty() {
        return "completed".to_owned();
    }
    if steps.iter().any(is_failed_step) {
        return "failed".to_owned();
    }
    if let Some(other) = steps.iter().find_map(|step| {
        let status = step.status.as_deref()?.trim();
        if status.is_empty()
            || matches!(
                status.to_ascii_lowercase().as_str(),
                "succeeded" | "success" | "ok" | "completed"
            )
        {
            None
        } else {
            Some(status.to_owned())
        }
    }) {
        return other;
    }
    "succeeded".to_owned()
}

fn build_client(inner: HubClient) -> Result<MobileV3Client, MobileError> {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| MobileError::Network(e.to_string()))?;
    Ok(MobileV3Client { runtime, inner })
}

#[derive(uniffi::Object)]
pub struct MobileV3Client {
    runtime: Runtime,
    inner: HubClient,
}

#[uniffi::export]
impl MobileV3Client {
    #[uniffi::constructor]
    pub fn new(base_url: String, token: Option<String>) -> Result<Self, MobileError> {
        let inner = HubClient::new(&base_url, token)?;
        build_client(inner)
    }

    #[uniffi::constructor]
    pub fn with_ca_pem(
        base_url: String,
        token: Option<String>,
        ca_pem: Vec<u8>,
        strict_pq: bool,
    ) -> Result<Self, MobileError> {
        let inner = HubClient::with_ca_pem(&base_url, token, &ca_pem, strict_pq)?;
        build_client(inner)
    }

    pub fn whoami(&self) -> Result<MobileWhoAmI, MobileError> {
        let info = self.runtime.block_on(self.inner.whoami())?;
        Ok(MobileWhoAmI::from(info))
    }

    pub fn list_groups(&self) -> Result<Vec<MobileGroup>, MobileError> {
        let groups = self.runtime.block_on(self.inner.list_groups())?;
        Ok(groups.into_iter().map(MobileGroup::from).collect())
    }

    pub fn list_topology_edges(&self) -> Result<Vec<MobileTopologyEdge>, MobileError> {
        let edges = self.runtime.block_on(self.inner.list_topology_edges())?;
        Ok(edges.into_iter().map(MobileTopologyEdge::from).collect())
    }

    pub fn list_services(&self) -> Result<Vec<MobileService>, MobileError> {
        let services = self.runtime.block_on(self.inner.list_services())?;
        Ok(services.into_iter().map(MobileService::from).collect())
    }

    pub fn list_alert_rules(&self) -> Result<Vec<MobileAlertRule>, MobileError> {
        let rules = self.runtime.block_on(self.inner.list_alert_rules())?;
        Ok(rules.into_iter().map(MobileAlertRule::from).collect())
    }

    pub fn list_alert_silences(&self) -> Result<Vec<MobileAlertSilence>, MobileError> {
        let silences = self.runtime.block_on(self.inner.list_alert_silences())?;
        Ok(silences.into_iter().map(MobileAlertSilence::from).collect())
    }

    pub fn list_actions(&self) -> Result<Vec<MobileAction>, MobileError> {
        let actions = self.runtime.block_on(self.inner.list_actions())?;
        Ok(actions.into_iter().map(MobileAction::from).collect())
    }

    pub fn run_action(&self, action_id: String) -> Result<MobileActionRunResult, MobileError> {
        let result = self.runtime.block_on(self.inner.run_action(&action_id))?;
        Ok(MobileActionRunResult::from(result))
    }

    pub fn list_schedules(&self) -> Result<Vec<MobileSchedule>, MobileError> {
        let schedules = self.runtime.block_on(self.inner.list_schedules())?;
        Ok(schedules.into_iter().map(MobileSchedule::from).collect())
    }

    pub fn list_webhooks(&self) -> Result<Vec<MobileWebhook>, MobileError> {
        let webhooks = self.runtime.block_on(self.inner.list_webhooks())?;
        Ok(webhooks.into_iter().map(MobileWebhook::from).collect())
    }

    pub fn list_logs(
        &self,
        asset_id: Option<String>,
        level: Option<String>,
        limit: Option<u32>,
    ) -> Result<Vec<MobileLogEntry>, MobileError> {
        let entries = self.runtime.block_on(self.inner.list_logs(
            asset_id.as_deref(),
            level.as_deref(),
            limit,
        ))?;
        Ok(entries.into_iter().map(MobileLogEntry::from).collect())
    }

    pub fn list_audit_events(
        &self,
        limit: Option<u32>,
    ) -> Result<Vec<MobileAuditEvent>, MobileError> {
        let events = self.runtime.block_on(self.inner.list_audit_events(limit))?;
        Ok(events.into_iter().map(MobileAuditEvent::from).collect())
    }

    pub fn list_health_checks(&self) -> Result<Vec<MobileHealthCheck>, MobileError> {
        let checks = self.runtime.block_on(self.inner.list_health_checks())?;
        Ok(checks.into_iter().map(MobileHealthCheck::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use labtether_client_core::endpoints::{ActionRunResponse, ActionStepResult};

    use super::{MobileActionRunResult, MobileV3Client};
    use crate::MobileError;

    fn step(status: Option<&str>, exit_code: Option<i32>, error: Option<&str>) -> ActionStepResult {
        ActionStepResult {
            name: "reload".to_owned(),
            target: "node-01".to_owned(),
            status: status.map(str::to_owned),
            exit_code,
            error: error.map(str::to_owned),
            duration_ms: Some(120),
        }
    }

    /// Risk: accepting empty or malformed CA PEM bundles would silently build a client
    /// with no valid trust anchor instead of failing closed.
    #[test]
    fn with_ca_pem_rejects_empty_and_invalid_pem() {
        assert!(matches!(
            MobileV3Client::with_ca_pem(
                "https://hub.example.test".to_owned(),
                None,
                Vec::new(),
                true
            ),
            Err(MobileError::Network(_))
        ));
        let invalid =
            b"-----BEGIN CERTIFICATE-----\nnot-valid-der\n-----END CERTIFICATE-----\n".to_vec();
        assert!(matches!(
            MobileV3Client::with_ca_pem("https://hub.example.test".to_owned(), None, invalid, true),
            Err(MobileError::Network(_))
        ));
    }

    /// Risk: accepting malformed Hub URLs or path-traversal action IDs lets iOS callers
    /// send requests to unintended endpoints instead of failing locally.
    #[test]
    fn rejects_invalid_hub_urls_and_action_path_traversal() {
        assert!(matches!(
            MobileV3Client::new("file:///etc/passwd".to_owned(), None),
            Err(MobileError::InvalidUrl(_))
        ));
        assert!(matches!(
            MobileV3Client::new("http:///nodes".to_owned(), None),
            Err(MobileError::InvalidUrl(_))
        ));

        let client = MobileV3Client::new("https://hub.example.test".to_owned(), None)
            .expect("valid https url constructs client");
        for bad in ["", ".", "..", "../evil", "a/b", "a\\b"] {
            assert!(
                matches!(
                    client.run_action(bad.to_owned()),
                    Err(MobileError::InvalidUrl(_))
                ),
                "expected InvalidUrl for {bad:?}"
            );
        }
    }

    /// Risk: misreporting step failures or step counts in `MobileActionRunResult` would
    /// mislead iOS callers into showing failed or incomplete actions as succeeded.
    #[test]
    fn maps_action_run_response_to_mobile_result() {
        let empty = MobileActionRunResult::from(ActionRunResponse {
            action_id: "act-empty".to_owned(),
            status: None,
            step_count: None,
            steps: Vec::new(),
        });
        assert_eq!(
            empty,
            MobileActionRunResult {
                action_id: "act-empty".to_owned(),
                status: "completed".to_owned(),
                ran_steps: 0,
            }
        );

        let queued = MobileActionRunResult::from(ActionRunResponse {
            action_id: "act-queued".to_owned(),
            status: Some("queued".to_owned()),
            step_count: Some(2),
            steps: Vec::new(),
        });
        assert_eq!(
            queued,
            MobileActionRunResult {
                action_id: "act-queued".to_owned(),
                status: "queued".to_owned(),
                ran_steps: 2,
            }
        );

        let blank_status = MobileActionRunResult::from(ActionRunResponse {
            action_id: "act-blank".to_owned(),
            status: Some("   ".to_owned()),
            step_count: Some(3),
            steps: Vec::new(),
        });
        assert_eq!(
            blank_status,
            MobileActionRunResult {
                action_id: "act-blank".to_owned(),
                status: "completed".to_owned(),
                ran_steps: 3,
            }
        );

        let ok = MobileActionRunResult::from(ActionRunResponse {
            action_id: "act-ok".to_owned(),
            status: None,
            step_count: None,
            steps: vec![step(Some("succeeded"), Some(0), None)],
        });
        assert_eq!(
            ok,
            MobileActionRunResult {
                action_id: "act-ok".to_owned(),
                status: "succeeded".to_owned(),
                ran_steps: 1,
            }
        );

        let failed = MobileActionRunResult::from(ActionRunResponse {
            action_id: "act-fail".to_owned(),
            status: None,
            step_count: None,
            steps: vec![
                step(Some("running"), None, None),
                step(Some("succeeded"), Some(1), None),
            ],
        });
        assert_eq!(
            failed,
            MobileActionRunResult {
                action_id: "act-fail".to_owned(),
                status: "failed".to_owned(),
                ran_steps: 2,
            }
        );

        let errored = MobileActionRunResult::from(ActionRunResponse {
            action_id: "act-err".to_owned(),
            status: None,
            step_count: None,
            steps: vec![step(None, None, Some("permission denied"))],
        });
        assert_eq!(errored.status, "failed");
        assert_eq!(errored.ran_steps, 1);

        let status_failed = MobileActionRunResult::from(ActionRunResponse {
            action_id: "act-status-fail".to_owned(),
            status: None,
            step_count: None,
            steps: vec![step(Some(" Error "), None, None)],
        });
        assert_eq!(status_failed.status, "failed");
        assert_eq!(status_failed.ran_steps, 1);

        let running = MobileActionRunResult::from(ActionRunResponse {
            action_id: "act-run".to_owned(),
            status: None,
            step_count: None,
            steps: vec![step(Some("running"), None, None)],
        });
        assert_eq!(running.status, "running");
        assert_eq!(running.ran_steps, 1);
    }
}
