//! Recurring schedule definitions and deterministic due-task claiming.

use std::collections::BTreeMap;

use aws_lc_rs::digest::{SHA256, digest};
use data_encoding::HEXLOWER;
use labtether_protocol::cron::CronExpr;
use serde::{Deserialize, Serialize};

use super::{AutomationError, CommandPolicy};

pub const MAX_SCHEDULES_GLOBAL: usize = 4096;
pub const MAX_SCHEDULES_PER_ACTOR: usize = 512;

/// Supported schedule cadence specifications (evaluated in UTC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ScheduleSpec {
    IntervalSecs(u64),
    Cron(String),
}

impl ScheduleSpec {
    /// Validates the schedule specification without requiring a reference timestamp.
    pub fn validate(&self) -> Result<(), AutomationError> {
        match self {
            Self::IntervalSecs(0) => Err(AutomationError::InvalidSchedule(
                "interval must be at least 1 second".to_owned(),
            )),
            Self::IntervalSecs(secs) => {
                i64::try_from(*secs).map_err(|_| {
                    AutomationError::InvalidSchedule("interval exceeds supported range".to_owned())
                })?;
                Ok(())
            }
            Self::Cron(expr) => {
                CronExpr::parse(expr)?;
                Ok(())
            }
        }
    }

    /// Returns the next UTC Unix timestamp strictly after `after_unix`.
    pub fn next_run_unix(&self, after_unix: i64) -> Result<i64, AutomationError> {
        if after_unix < 0 {
            return Err(AutomationError::InvalidSchedule(
                "reference timestamp must be non-negative".to_owned(),
            ));
        }
        match self {
            Self::IntervalSecs(0) => Err(AutomationError::InvalidSchedule(
                "interval must be at least 1 second".to_owned(),
            )),
            Self::IntervalSecs(secs) => {
                let delta = i64::try_from(*secs).map_err(|_| {
                    AutomationError::InvalidSchedule("interval exceeds supported range".to_owned())
                })?;
                after_unix.checked_add(delta).ok_or_else(|| {
                    AutomationError::InvalidSchedule("next run timestamp overflowed".to_owned())
                })
            }
            Self::Cron(expr) => Ok(CronExpr::parse(expr)?.next_run_unix(after_unix)?),
        }
    }
}

/// Stored recurring task definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: String,
    pub name: String,
    pub spec: ScheduleSpec,
    pub action_id: Option<String>,
    pub command: String,
    pub targets: Vec<String>,
    pub group_id: Option<String>,
    pub enabled: bool,
    pub created_by: String,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub last_run_unix: Option<i64>,
    pub next_run_unix: Option<i64>,
    pub last_run_job_id: Option<String>,
}

/// Request payload for creating a scheduled task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateScheduleRequest {
    pub id: String,
    pub name: String,
    pub spec: ScheduleSpec,
    pub action_id: Option<String>,
    pub command: String,
    pub targets: Vec<String>,
    pub group_id: Option<String>,
    pub enabled: bool,
    pub created_by: String,
}

/// Occurrence snapshot produced when a due schedule is claimed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleClaim {
    pub job_id: String,
    pub schedule_id: String,
    pub schedule_name: String,
    pub scheduled_for_unix: i64,
    pub action_id: Option<String>,
    pub command: String,
    pub targets: Vec<String>,
    pub group_id: Option<String>,
    pub actor_id: String,
}

/// In-memory schedule registry and deterministic due-task claimer.
#[derive(Debug, Clone)]
pub struct ScheduleManager {
    tasks: BTreeMap<String, ScheduledTask>,
    /// `None` when each device decides what it runs.
    policy: Option<CommandPolicy>,
    max_global: usize,
    max_per_actor: usize,
}

impl Default for ScheduleManager {
    fn default() -> Self {
        Self::new(CommandPolicy::default())
    }
}

impl ScheduleManager {
    pub fn new(policy: CommandPolicy) -> Self {
        Self {
            tasks: BTreeMap::new(),
            policy: Some(policy),
            max_global: MAX_SCHEDULES_GLOBAL,
            max_per_actor: MAX_SCHEDULES_PER_ACTOR,
        }
    }

    /// Accepts every command: the agent on the device checks what it is allowed to run.
    pub fn checked_by_devices() -> Self {
        Self {
            policy: None,
            ..Self::default()
        }
    }

    /// Adds a stored schedule. Runs missed while the Hub was off are not made up for.
    pub fn import(
        &mut self,
        mut task: ScheduledTask,
        now_unix: i64,
    ) -> Result<(), AutomationError> {
        task.next_run_unix = if task.enabled {
            Some(task.spec.next_run_unix(now_unix)?)
        } else {
            None
        };
        self.tasks.insert(task.id.clone(), task);
        Ok(())
    }

    pub fn with_limits(mut self, max_global: usize, max_per_actor: usize) -> Self {
        self.max_global = max_global.max(1);
        self.max_per_actor = max_per_actor.max(1);
        self
    }

    pub fn create(
        &mut self,
        req: CreateScheduleRequest,
        now_unix: i64,
    ) -> Result<ScheduledTask, AutomationError> {
        let id = req.id.trim().to_owned();
        let name = req.name.trim().to_owned();
        let created_by = req.created_by.trim().to_owned();
        let command = req.command.trim().to_owned();
        let action_id = req
            .action_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        if id.is_empty() || name.is_empty() || created_by.is_empty() {
            return Err(AutomationError::InvalidSchedule(
                "id, name, and created_by are required".to_owned(),
            ));
        }
        if action_id.is_none() && command.is_empty() {
            return Err(AutomationError::InvalidSchedule(
                "either action_id or command is required".to_owned(),
            ));
        }
        if let Some(policy) = &self.policy
            && !command.is_empty()
        {
            policy.validate_command(&command)?;
        }
        if self.tasks.contains_key(&id) {
            return Err(AutomationError::DuplicateId(id));
        }
        if self.tasks.len() >= self.max_global {
            return Err(AutomationError::CapacityExceeded(format!(
                "global schedule limit ({}) reached",
                self.max_global
            )));
        }
        let owned = self
            .tasks
            .values()
            .filter(|t| t.created_by == created_by)
            .count();
        if owned >= self.max_per_actor {
            return Err(AutomationError::CapacityExceeded(format!(
                "actor {created_by} reached schedule limit ({})",
                self.max_per_actor
            )));
        }

        let computed_next = req.spec.next_run_unix(now_unix)?;
        let next_run_unix = if req.enabled {
            Some(computed_next)
        } else {
            None
        };
        let targets = req
            .targets
            .into_iter()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .collect();
        let task = ScheduledTask {
            id: id.clone(),
            name,
            spec: req.spec,
            action_id,
            command,
            targets,
            group_id: req
                .group_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            enabled: req.enabled,
            created_by,
            created_unix: now_unix,
            updated_unix: now_unix,
            last_run_unix: None,
            next_run_unix,
            last_run_job_id: None,
        };
        self.tasks.insert(id, task.clone());
        Ok(task)
    }

    pub fn get(&self, id: &str) -> Option<&ScheduledTask> {
        self.tasks.get(id.trim())
    }

    pub fn list(&self) -> Vec<&ScheduledTask> {
        self.tasks.values().collect()
    }

    pub fn set_enabled(
        &mut self,
        id: &str,
        enabled: bool,
        now_unix: i64,
    ) -> Result<ScheduledTask, AutomationError> {
        let key = id.trim();
        let task = self
            .tasks
            .get_mut(key)
            .ok_or_else(|| AutomationError::ScheduleNotFound(key.to_owned()))?;
        task.enabled = enabled;
        task.next_run_unix = if enabled {
            Some(task.spec.next_run_unix(now_unix)?)
        } else {
            None
        };
        task.updated_unix = now_unix;
        Ok(task.clone())
    }

    pub fn delete(&mut self, id: &str) -> Result<ScheduledTask, AutomationError> {
        let key = id.trim();
        self.tasks
            .remove(key)
            .ok_or_else(|| AutomationError::ScheduleNotFound(key.to_owned()))
    }

    /// Returns `true` when at least one enabled schedule is due at `now_unix`.
    pub fn has_due(&self, now_unix: i64) -> bool {
        self.tasks
            .values()
            .any(|task| task.enabled && task.next_run_unix.is_some_and(|next| next <= now_unix))
    }

    /// Claims up to `max_claims` enabled schedules whose `next_run_unix <= now_unix`.
    /// Each task advances strictly past `now_unix` to avoid replay storms after downtime.
    pub fn claim_due(
        &mut self,
        now_unix: i64,
        max_claims: usize,
    ) -> Result<Vec<ScheduleClaim>, AutomationError> {
        if max_claims == 0 {
            return Ok(Vec::new());
        }
        let mut due: Vec<(i64, String)> = self
            .tasks
            .values()
            .filter_map(|task| match (task.enabled, task.next_run_unix) {
                (true, Some(next)) if next <= now_unix => Some((next, task.id.clone())),
                _ => None,
            })
            .collect();
        due.sort();
        due.truncate(max_claims);

        let mut claims = Vec::with_capacity(due.len());
        for (due_unix, id) in due {
            let task = self
                .tasks
                .get_mut(&id)
                .ok_or_else(|| AutomationError::ScheduleNotFound(id.clone()))?;
            let next_unix = task.spec.next_run_unix(now_unix)?;
            let job_id = execution_job_id(&task.id, due_unix);
            task.last_run_unix = Some(due_unix);
            task.next_run_unix = Some(next_unix);
            task.last_run_job_id = Some(job_id.clone());
            task.updated_unix = now_unix;
            claims.push(ScheduleClaim {
                job_id,
                schedule_id: task.id.clone(),
                schedule_name: task.name.clone(),
                scheduled_for_unix: due_unix,
                action_id: task.action_id.clone(),
                command: task.command.clone(),
                targets: task.targets.clone(),
                group_id: task.group_id.clone(),
                actor_id: task.created_by.clone(),
            });
        }
        Ok(claims)
    }
}

/// Deterministic identifier for a `(schedule_id, due_unix)` occurrence.
pub fn execution_job_id(schedule_id: &str, due_unix: i64) -> String {
    let mut input = schedule_id.trim().as_bytes().to_vec();
    input.push(0);
    input.extend_from_slice(due_unix.to_string().as_bytes());
    let sum = digest(&SHA256, &input);
    let hex = HEXLOWER.encode(sum.as_ref());
    format!("schedrun_{}", &hex[..40])
}

#[cfg(test)]
mod tests {
    use super::{CreateScheduleRequest, ScheduleManager, ScheduleSpec, execution_job_id};
    use crate::automation::CommandPolicy;
    use labtether_protocol::cron::days_from_civil;

    fn utc(year: i64, month: u32, day: u32, hour: i64, minute: i64, sec: i64) -> i64 {
        days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + sec
    }

    /// Risk: zero-second intervals or unapproved commands could spin the scheduler or bypass policy.
    #[test]
    fn validates_interval_and_command_policy_on_create() {
        let now = utc(2026, 7, 14, 3, 0, 0);
        assert!(ScheduleSpec::IntervalSecs(0).next_run_unix(now).is_err());
        assert_eq!(
            ScheduleSpec::IntervalSecs(90).next_run_unix(now).unwrap(),
            now + 90
        );

        let mut mgr = ScheduleManager::new(CommandPolicy::new().allow_binary("uptime"));
        let denied = mgr.create(
            CreateScheduleRequest {
                id: "bad".to_owned(),
                name: "Denied".to_owned(),
                spec: ScheduleSpec::IntervalSecs(60),
                action_id: None,
                command: "whoami".to_owned(),
                targets: vec!["nas01".to_owned()],
                group_id: None,
                enabled: true,
                created_by: "user-1".to_owned(),
            },
            now,
        );
        assert!(denied.is_err());
    }

    /// Risk: replaying a schedule claim could enqueue duplicate jobs for the same occurrence.
    #[test]
    fn schedule_manager_claims_due_tasks_with_deterministic_job_ids() {
        let policy = CommandPolicy::new().allow_binary("uptime");
        let mut mgr = ScheduleManager::new(policy);
        let created_at = utc(2026, 7, 14, 3, 0, 0);
        mgr.create(
            CreateScheduleRequest {
                id: "sch-1".to_owned(),
                name: "Check uptime".to_owned(),
                spec: ScheduleSpec::IntervalSecs(300),
                action_id: None,
                command: "uptime".to_owned(),
                targets: vec!["nas01".to_owned()],
                group_id: None,
                enabled: true,
                created_by: "user-1".to_owned(),
            },
            created_at,
        )
        .expect("create schedule");

        assert!(mgr.claim_due(created_at + 100, 10).unwrap().is_empty());
        let claims = mgr.claim_due(created_at + 600, 10).unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(
            claims[0].job_id,
            execution_job_id("sch-1", created_at + 300)
        );
        assert_eq!(
            mgr.get("sch-1").unwrap().next_run_unix,
            Some(created_at + 900)
        );
    }
}
