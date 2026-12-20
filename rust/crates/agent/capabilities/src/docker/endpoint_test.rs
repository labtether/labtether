//! Interactive `docker.endpoint.test` -> `docker.endpoint.test.result` handler
//! with single-flight busy rejection, outbound validation, and asset-ID
//! correlation.
//! Ported from Go's `internal/agentcore/docker_endpoint_test_handler.go`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use labtether_agent_core::RequestContext;
use labtether_agent_security::outbound::Outbound;
use labtether_protocol::{
    DockerEndpointTestCode, DockerEndpointTestData, DockerEndpointTestResultData,
    DockerEndpointTestStatus, MSG_DOCKER_ENDPOINT_TEST_RESULT, Message,
};

use super::engine::{EngineError, check_endpoint};
use super::transport::normalize_docker_endpoint;

const DOCKER_ENDPOINT_TEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub(crate) struct EndpointTester {
    in_flight: Arc<AtomicBool>,
    outbound: Outbound,
}

impl EndpointTester {
    pub fn new(outbound: Outbound) -> Self {
        Self {
            in_flight: Arc::new(AtomicBool::new(false)),
            outbound,
        }
    }

    pub fn handle(&self, msg: &Message, ctx: &RequestContext) -> Option<Message> {
        self.handle_with_probe(msg, ctx, |endpoint| {
            check_endpoint(endpoint, &self.outbound, DOCKER_ENDPOINT_TEST_TIMEOUT)
        })
    }

    pub(crate) fn handle_with_probe<F>(
        &self,
        msg: &Message,
        ctx: &RequestContext,
        probe: F,
    ) -> Option<Message>
    where
        F: FnOnce(&str) -> Result<(), EngineError>,
    {
        let (request, mut result, valid) = validate_request(&self.outbound, msg, &ctx.asset_id);
        if !valid {
            return build_result(&msg.id, &result);
        }

        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            result.endpoint = request.endpoint;
            result.status = DockerEndpointTestStatus::REJECTED;
            result.code = DockerEndpointTestCode::BUSY;
            result.message = "another Docker endpoint test is already in progress".to_owned();
            return build_result(&msg.id, &result);
        }
        let _guard = InFlightGuard(&self.in_flight);

        let probe_res = probe(&request.endpoint);
        result.endpoint = request.endpoint;
        match probe_res {
            Ok(()) => {
                result.status = DockerEndpointTestStatus::REACHABLE;
                result.code = DockerEndpointTestCode::default();
                result.message = "Docker endpoint is reachable".to_owned();
            }
            Err(EngineError::Timeout) => {
                result.status = DockerEndpointTestStatus::FAILED;
                result.code = DockerEndpointTestCode::TIMEOUT;
                result.message = "Docker endpoint test timed out".to_owned();
            }
            Err(EngineError::Io(ref err)) if err.kind() == std::io::ErrorKind::TimedOut => {
                result.status = DockerEndpointTestStatus::FAILED;
                result.code = DockerEndpointTestCode::TIMEOUT;
                result.message = "Docker endpoint test timed out".to_owned();
            }
            Err(_) => {
                result.status = DockerEndpointTestStatus::FAILED;
                result.code = DockerEndpointTestCode::UNREACHABLE;
                result.message = "Docker endpoint is unreachable".to_owned();
            }
        }
        build_result(&msg.id, &result)
    }
}

struct InFlightGuard<'a>(&'a AtomicBool);

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn validate_request(
    outbound: &Outbound,
    msg: &Message,
    asset_id: &str,
) -> (DockerEndpointTestData, DockerEndpointTestResultData, bool) {
    let current_asset = asset_id.trim();
    let envelope_id = msg.id.trim();
    let mut result = DockerEndpointTestResultData {
        request_id: envelope_id.to_owned(),
        asset_id: current_asset.to_owned(),
        endpoint: String::new(),
        status: DockerEndpointTestStatus::REJECTED,
        code: DockerEndpointTestCode::INVALID_REQUEST,
        message: "invalid Docker endpoint test request".to_owned(),
    };

    let mut request: DockerEndpointTestData = match msg.decode() {
        Ok(req) => req,
        Err(_) => return (DockerEndpointTestData::default(), result, false),
    };
    if request.validate().is_err() || request.request_id != envelope_id {
        return (request, result, false);
    }

    result.request_id = request.request_id.clone();
    let normalized = match normalize_docker_endpoint(&request.endpoint, outbound) {
        Ok(ep) => ep,
        Err(_) => return (request, result, false),
    };
    request.endpoint = normalized.clone();
    result.endpoint = normalized;

    if current_asset.is_empty() || request.asset_id != current_asset {
        result.status = DockerEndpointTestStatus::REJECTED;
        result.code = DockerEndpointTestCode::ASSET_MISMATCH;
        result.message = "Docker endpoint test asset does not match this agent".to_owned();
        return (request, result, false);
    }

    (request, result, true)
}

fn build_result(envelope_id: &str, result: &DockerEndpointTestResultData) -> Option<Message> {
    let envelope_id = envelope_id.trim();
    if envelope_id != result.request_id || result.validate().is_err() {
        return None;
    }
    Message::with_data(MSG_DOCKER_ENDPOINT_TEST_RESULT, envelope_id, result).ok()
}
