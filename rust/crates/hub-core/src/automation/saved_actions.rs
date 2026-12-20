//! Reusable saved actions validated against [`CommandPolicy`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{AutomationError, CommandPolicy, ValidatedCommand};

pub const MAX_ACTIONS_PER_ACTOR: usize = 500;

/// Single command step inside a [`SavedAction`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionStep {
    pub name: String,
    pub command: String,
    pub target: String,
}

/// Stored reusable command sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAction {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<ActionStep>,
    pub created_by: String,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// Request payload for registering a new [`SavedAction`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateActionRequest {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<ActionStep>,
    pub created_by: String,
}

/// Single command step verified for execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatedActionStep {
    pub name: String,
    pub target: String,
    pub command: ValidatedCommand,
}

/// Policy-validated execution request derived from a [`SavedAction`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionExecutionRequest {
    pub action_id: String,
    pub actor_id: String,
    pub dry_run: bool,
    pub steps: Vec<ValidatedActionStep>,
}

/// In-memory CRUD registry for saved actions with command-policy enforcement.
#[derive(Debug, Clone)]
pub struct ActionRegistry {
    actions: BTreeMap<String, SavedAction>,
    policy: CommandPolicy,
    max_per_actor: usize,
}

impl Default for ActionRegistry {
    fn default() -> Self {
        Self::new(CommandPolicy::default())
    }
}

impl ActionRegistry {
    pub fn new(policy: CommandPolicy) -> Self {
        Self {
            actions: BTreeMap::new(),
            policy,
            max_per_actor: MAX_ACTIONS_PER_ACTOR,
        }
    }

    pub fn with_max_per_actor(mut self, max_per_actor: usize) -> Self {
        self.max_per_actor = max_per_actor.max(1);
        self
    }

    pub fn policy(&self) -> &CommandPolicy {
        &self.policy
    }

    pub fn set_policy(&mut self, policy: CommandPolicy) {
        self.policy = policy;
    }

    pub fn create(
        &mut self,
        req: CreateActionRequest,
        now_unix: i64,
    ) -> Result<SavedAction, AutomationError> {
        let id = req.id.trim().to_owned();
        let name = req.name.trim().to_owned();
        let created_by = req.created_by.trim().to_owned();
        if id.is_empty() || name.is_empty() || created_by.is_empty() {
            return Err(AutomationError::InvalidAction(
                "id, name, and created_by are required".to_owned(),
            ));
        }
        if self.actions.contains_key(&id) {
            return Err(AutomationError::DuplicateId(id));
        }
        let owned = self
            .actions
            .values()
            .filter(|a| a.created_by == created_by)
            .count();
        if owned >= self.max_per_actor {
            return Err(AutomationError::CapacityExceeded(format!(
                "actor {created_by} reached saved action limit ({})",
                self.max_per_actor
            )));
        }
        let steps = validate_steps(&req.steps, &self.policy)?;
        let action = SavedAction {
            id: id.clone(),
            name,
            description: req.description.trim().to_owned(),
            steps,
            created_by,
            created_unix: now_unix,
            updated_unix: now_unix,
        };
        self.actions.insert(id, action.clone());
        Ok(action)
    }

    pub fn get(&self, id: &str) -> Option<&SavedAction> {
        self.actions.get(id.trim())
    }

    pub fn list(&self) -> Vec<&SavedAction> {
        self.actions.values().collect()
    }

    pub fn list_by_actor(&self, actor_id: &str) -> Vec<&SavedAction> {
        let actor = actor_id.trim();
        self.actions
            .values()
            .filter(|action| action.created_by == actor)
            .collect()
    }

    pub fn update(
        &mut self,
        id: &str,
        name: Option<String>,
        description: Option<String>,
        steps: Option<Vec<ActionStep>>,
        now_unix: i64,
    ) -> Result<SavedAction, AutomationError> {
        let key = id.trim();
        if !self.actions.contains_key(key) {
            return Err(AutomationError::ActionNotFound(key.to_owned()));
        }
        let validated_steps = match steps {
            Some(ref raw_steps) => Some(validate_steps(raw_steps, &self.policy)?),
            None => None,
        };
        let action = self
            .actions
            .get_mut(key)
            .ok_or_else(|| AutomationError::ActionNotFound(key.to_owned()))?;
        if let Some(next_name) = name {
            let trimmed = next_name.trim().to_owned();
            if trimmed.is_empty() {
                return Err(AutomationError::InvalidAction(
                    "name cannot be empty".to_owned(),
                ));
            }
            action.name = trimmed;
        }
        if let Some(next_desc) = description {
            action.description = next_desc.trim().to_owned();
        }
        if let Some(next_steps) = validated_steps {
            action.steps = next_steps;
        }
        action.updated_unix = now_unix;
        Ok(action.clone())
    }

    pub fn delete(&mut self, id: &str) -> Result<SavedAction, AutomationError> {
        let key = id.trim();
        self.actions
            .remove(key)
            .ok_or_else(|| AutomationError::ActionNotFound(key.to_owned()))
    }

    /// Re-validates every step against the current registry policy and builds an execution request.
    pub fn build_execution_request(
        &self,
        id: &str,
        actor_id: &str,
        dry_run: bool,
    ) -> Result<ActionExecutionRequest, AutomationError> {
        self.build_execution_request_with_policy(id, actor_id, dry_run, &self.policy)
    }

    /// Re-validates every step against an explicit runtime policy before execution.
    pub fn build_execution_request_with_policy(
        &self,
        id: &str,
        actor_id: &str,
        dry_run: bool,
        policy: &CommandPolicy,
    ) -> Result<ActionExecutionRequest, AutomationError> {
        let actor = actor_id.trim();
        if actor.is_empty() {
            return Err(AutomationError::InvalidAction(
                "actor_id is required".to_owned(),
            ));
        }
        let action = self
            .get(id)
            .ok_or_else(|| AutomationError::ActionNotFound(id.trim().to_owned()))?;
        let mut validated = Vec::with_capacity(action.steps.len());
        for step in &action.steps {
            let command = policy.validate_command(&step.command)?;
            validated.push(ValidatedActionStep {
                name: step.name.clone(),
                target: step.target.clone(),
                command,
            });
        }
        Ok(ActionExecutionRequest {
            action_id: action.id.clone(),
            actor_id: actor.to_owned(),
            dry_run,
            steps: validated,
        })
    }
}

fn validate_steps(
    raw_steps: &[ActionStep],
    policy: &CommandPolicy,
) -> Result<Vec<ActionStep>, AutomationError> {
    if raw_steps.is_empty() {
        return Err(AutomationError::InvalidAction(
            "at least one step is required".to_owned(),
        ));
    }
    let mut normalized = Vec::with_capacity(raw_steps.len());
    for step in raw_steps {
        let name = step.name.trim().to_owned();
        let command = step.command.trim().to_owned();
        let target = step.target.trim().to_owned();
        if name.is_empty() || target.is_empty() {
            return Err(AutomationError::InvalidAction(
                "each step requires name and target".to_owned(),
            ));
        }
        policy.validate_command(&command)?;
        normalized.push(ActionStep {
            name,
            command,
            target,
        });
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::{ActionRegistry, ActionStep, CreateActionRequest};
    use crate::automation::{AutomationError, CommandPolicy};

    /// Risk: a saved action could bypass policy tightening between creation and execution.
    #[test]
    fn saved_action_crud_and_policy_revalidation_on_execute() {
        let policy = CommandPolicy::new()
            .allow_binary("systemctl")
            .allow_binary("uptime");
        let mut registry = ActionRegistry::new(policy).with_max_per_actor(2);

        let created = registry
            .create(
                CreateActionRequest {
                    id: "act-1".to_owned(),
                    name: "Check nginx".to_owned(),
                    description: "Verify service health".to_owned(),
                    steps: vec![ActionStep {
                        name: "status".to_owned(),
                        command: "systemctl status nginx".to_owned(),
                        target: "nas01".to_owned(),
                    }],
                    created_by: "user-1".to_owned(),
                },
                1_700_000_000,
            )
            .expect("create action");
        assert_eq!(created.id, "act-1");
        assert_eq!(registry.list().len(), 1);

        let exec = registry
            .build_execution_request("act-1", "user-1", true)
            .expect("build request");
        assert!(exec.dry_run);
        assert_eq!(exec.steps[0].command.program, "systemctl");

        let bad_update = registry.update(
            "act-1",
            None,
            None,
            Some(vec![ActionStep {
                name: "bad".to_owned(),
                command: "uptime; id".to_owned(),
                target: "nas01".to_owned(),
            }]),
            1_700_000_010,
        );
        assert!(matches!(
            bad_update,
            Err(AutomationError::InvalidCommand(_))
        ));

        registry.set_policy(CommandPolicy::new().allow_binary("uptime"));
        assert!(matches!(
            registry.build_execution_request("act-1", "user-1", false),
            Err(AutomationError::CommandDenied(_))
        ));

        let removed = registry.delete("act-1").expect("delete action");
        assert_eq!(removed.id, "act-1");
        assert!(registry.get("act-1").is_none());
    }
}
