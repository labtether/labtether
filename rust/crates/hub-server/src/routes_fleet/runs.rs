//! Runs commands on devices, step by step, for saved actions and schedules.

use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use labtether_client_core::endpoints::ActionStepResult;
use labtether_client_core::hub_records::RunStep;
use labtether_hub_db::pg_automation_runs::PgActionLastRun;
use labtether_hub_db::unix_now;

use crate::access;
use crate::http_util::finish_within;

use super::models::{ActionRunRecord, ActionStep, SavedActionRecord};
use super::{ApiError, FleetApiState, require_bearer};

pub(super) const SUCCEEDED: &str = "succeeded";
pub(super) const FAILED: &str = "failed";
pub(super) const RUNNING: &str = "running";
const SKIPPED: &str = "skipped";
/// Longer than one command may take, and shorter than the desktop app waits.
pub(super) const RUN_ANSWER_WITHIN: Duration = Duration::from_secs(32);

/// What came of running a list of steps.
pub(super) struct StepsDone {
    pub steps: Vec<RunStep>,
    /// Why the run stopped, when it did not finish.
    pub error: Option<ApiError>,
    /// The same for the audit log, without what a command printed.
    pub brief: String,
    /// Whether no step reached a device.
    pub nothing_sent: bool,
}

impl StepsDone {
    pub fn status(&self) -> &'static str {
        if self.error.is_some() {
            FAILED
        } else {
            SUCCEEDED
        }
    }
}

impl FleetApiState {
    /// Refuses when a maintenance window that `blocks` covers one of the devices.
    pub(super) fn check_maintenance(
        &self,
        devices: &[String],
        blocks: impl Fn(&super::MaintenanceWindowRecord) -> bool,
    ) -> Result<(), ApiError> {
        let now = unix_now();
        let blocking = self.read(|data| {
            let blocked = data.groups.values().find(|group| {
                let covers = group.asset_ids.iter().any(|id| devices.contains(id));
                let mut windows = group.maintenance_windows.iter();
                covers && windows.any(|w| blocks(w) && w.start_unix <= now && now < w.end_unix)
            });
            blocked.map(|group| group.name.clone())
        });
        match blocking {
            Some(name) => Err(ApiError::conflict(format!(
                "A maintenance window on {name} blocks this."
            ))),
            None => Ok(()),
        }
    }

    /// Refuses when a maintenance window blocks updates on one of the devices.
    pub(crate) fn check_updates_allowed(&self, devices: &[String]) -> Result<(), ApiError> {
        self.check_maintenance(devices, |window| window.block_updates)
    }

    /// Runs `steps` in order and stops at the first failure.
    pub(super) async fn run_steps(&self, steps: Vec<ActionStep>) -> StepsDone {
        let mut done = StepsDone {
            steps: Vec::with_capacity(steps.len()),
            error: None,
            brief: String::new(),
            nothing_sent: true,
        };
        for step in steps {
            let mut result = ActionStepResult {
                name: step.name,
                target: step.target,
                status: Some(SKIPPED.to_owned()),
                exit_code: None,
                error: None,
                duration_ms: None,
            };
            let mut output = String::new();
            if done.error.is_none() {
                let started = Instant::now();
                let devices = &self.devices;
                let ran = devices
                    .run_step(&result.target, &result.name, &step.command)
                    .await;
                let nothing_happened =
                    (ran.failure.as_ref()).is_some_and(|failure| failure.error.nothing_happened());
                if !nothing_happened {
                    done.nothing_sent = false;
                    result.duration_ms = i64::try_from(started.elapsed().as_millis()).ok();
                }
                result.exit_code = ran.exit_code.and_then(|code| i32::try_from(code).ok());
                output = ran.output;
                let status = match ran.failure {
                    None => SUCCEEDED,
                    Some(failure) => {
                        result.error = Some(failure.error.to_string());
                        done.error = Some(failure.error.into());
                        done.brief = failure.brief;
                        FAILED
                    }
                };
                result.status = Some(status.to_owned());
            }
            done.steps.push(RunStep { result, output });
        }
        done
    }

    /// Returns the steps of a saved action with every group replaced by its devices.
    pub(super) async fn action_steps(&self, action_id: &str) -> Result<Vec<ActionStep>, ApiError> {
        let _groups_stay = self.group_changes.lock().await;
        let action = self
            .read(|data| data.actions.get(action_id).cloned())
            .ok_or_else(|| ApiError::not_found("This action no longer exists."))?;
        let mut steps = Vec::with_capacity(action.steps.len());
        for step in action.steps {
            let devices = self.expand_target(&step.target).await?;
            steps.extend(devices.into_iter().map(|target| ActionStep {
                target,
                ..step.clone()
            }));
        }
        Ok(steps)
    }

    /// Runs a saved action and stores the result as its last run.
    pub(super) async fn run_saved_action(
        &self,
        action_id: &str,
        steps: Vec<ActionStep>,
        actor: &str,
    ) -> Result<(ActionRunRecord, StepsDone), ApiError> {
        let started = unix_now();
        let done = self.run_steps(steps).await;
        let error = done.error.as_ref().map(|err| err.message().to_owned());
        let run = self.write(|data| {
            let run = ActionRunRecord {
                id: data.next_prefixed_id("run"),
                action_id: action_id.to_owned(),
                status: done.status().to_owned(),
                step_count: done.steps.len(),
                created_unix: started,
                steps: done.steps.clone(),
            };
            if let Some(action) = data.actions.get_mut(action_id) {
                note_run(action, &run, error.clone());
            }
            run
        });
        if let Some(pg) = &self.pg {
            let last = PgActionLastRun {
                id: action_id.to_owned(),
                last_run_unix: started,
                last_run_status: run.status.clone(),
                last_run_error: error.clone(),
            };
            pg.automation
                .set_action_last_run(&last)
                .await
                .map_err(|err| ApiError::internal(format!("persist action run: {err}")))?;
        }
        let audit = &self.audit;
        audit
            .record_for(actor, "action.run", action_id, &run.status, &done.brief)
            .await;
        Ok((run, done))
    }
}

fn note_run(action: &mut SavedActionRecord, run: &ActionRunRecord, error: Option<String>) {
    action.last_run_id = Some(run.id.clone());
    action.last_run_unix = Some(run.created_unix);
    action.last_run_status = Some(run.status.clone());
    action.last_run_error = error;
}

pub(super) async fn run_action(
    State(state): State<FleetApiState>,
    Path(action_id): Path<String>,
    headers: HeaderMap,
    // Read to its end. Otherwise the connection can close in the middle of a long answer.
    _body: Bytes,
) -> Result<Json<ActionRunRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    let steps = state.action_steps(&action_id).await?;
    let devices: Vec<String> = steps.iter().map(|step| step.target.clone()).collect();
    state.check_maintenance(&devices, |window| window.block_actions)?;

    let still_running = ActionRunRecord {
        id: String::new(),
        action_id: action_id.clone(),
        status: RUNNING.to_owned(),
        step_count: steps.len(),
        created_unix: unix_now(),
        steps: Vec::new(),
    };
    let actor = access::actor();
    let work = async move { state.run_saved_action(&action_id, steps, &actor).await };
    let Some(result) = finish_within(RUN_ANSWER_WITHIN, work).await? else {
        return Ok(Json(still_running));
    };
    let (run, done) = result?;
    match done.error {
        Some(error) if done.nothing_sent => Err(error),
        _ => Ok(Json(run)),
    }
}
