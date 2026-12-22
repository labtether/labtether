//! A saved action: steps that run one after the other, each on a device or a group.

use labtether_client_core::record_edits::{ActionDraft, RecordDraft, StepRecord};

use super::{Editor, Field, FieldSpec, FormError, Slot, Typed, changed, one_line, spec};
use crate::{ActionItem, DesktopState};

/// The Hub takes no more.
const MOST_STEPS: usize = 50;
const LONGEST_NAME: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepDraft {
    /// Tells the steps apart while they move.
    pub key: u16,
    pub target: Option<String>,
    /// The step as it is saved. Empty for a new one.
    saved: StepRecord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionForm {
    pub(super) saved: Option<Box<ActionItem>>,
    pub steps: Vec<StepDraft>,
    next_key: u16,
}

impl Default for ActionForm {
    fn default() -> Self {
        let mut form = Self {
            saved: None,
            steps: Vec::new(),
            next_key: 0,
        };
        form.add_step();
        form
    }
}

impl From<&ActionItem> for ActionForm {
    fn from(action: &ActionItem) -> Self {
        let mut form = Self {
            saved: Some(Box::new(action.clone())),
            steps: Vec::new(),
            next_key: 0,
        };
        form.take_steps(&action.steps);
        form
    }
}

impl ActionForm {
    pub const fn can_add_step(&self) -> bool {
        self.steps.len() < MOST_STEPS
    }

    /// Adds a step on the same device as the last one.
    pub fn add_step(&mut self) {
        let target = self.steps.last().and_then(|step| step.target.clone());
        self.push(target, StepRecord::default());
    }

    pub fn remove_step(&mut self, key: u16) {
        if self.steps.len() > 1 {
            self.steps.retain(|step| step.key != key);
        }
    }

    pub fn move_step_up(&mut self, key: u16) {
        let place = self.steps.iter().position(|step| step.key == key);
        if let Some(place) = place.filter(|&place| place > 0) {
            self.steps.swap(place, place - 1);
        }
    }

    fn push(&mut self, target: Option<String>, saved: StepRecord) {
        self.steps.push(StepDraft {
            key: self.next_key,
            target,
            saved,
        });
        self.next_key = self.next_key.wrapping_add(1);
    }

    fn take_steps(&mut self, steps: &[StepRecord]) {
        self.steps.clear();
        for step in steps {
            self.push(Some(step.target.clone()), step.clone());
        }
    }

    fn steps(&self, typed: Typed) -> Result<Vec<StepRecord>, FormError> {
        self.steps.iter().map(|step| step.record(typed)).collect()
    }
}

impl StepDraft {
    fn record(&self, typed: Typed) -> Result<StepRecord, FormError> {
        let target = self.target.clone().ok_or_else(|| {
            let field = Field::Chosen(Slot::Step(self.key));
            FormError::at(field, "Choose a device or group.")
        })?;
        let command = typed.filled(Field::StepCommand(self.key), "Enter a command.")?;
        if command == one_line(&self.saved.command) {
            // The field shows several lines as one. They stay as they are until somebody types.
            return Ok(StepRecord {
                target,
                ..self.saved.clone()
            });
        }
        // The Hub calls a step without a name like its command.
        let first_line = self.saved.command.lines().next().unwrap_or_default();
        let from_command: String = first_line.chars().take(LONGEST_NAME).collect();
        let name = Some(&self.saved.name).filter(|name| **name != from_command);
        Ok(StepRecord {
            name: name.cloned().unwrap_or_default(),
            target,
            command,
        })
    }
}

impl Editor for ActionForm {
    fn noun(&self) -> &'static str {
        "action"
    }

    fn saved(&self) -> Option<(&str, &str)> {
        let saved = self.saved.as_ref()?;
        Some((&saved.id, &saved.name))
    }

    fn fields(&self) -> Vec<FieldSpec> {
        let mut fields = vec![
            spec(Field::Name, "Name", "Check disks"),
            spec(Field::Description, "Description", ""),
        ];
        let commands = self.steps.iter().map(|step| Field::StepCommand(step.key));
        fields.extend(commands.map(|field| spec(field, "Command", "zpool status -x")));
        fields
    }

    fn texts(&self) -> Vec<(Field, String)> {
        let Some(saved) = &self.saved else {
            return Vec::new();
        };
        let mut texts = vec![
            (Field::Name, saved.name.clone()),
            (Field::Description, saved.description.clone()),
        ];
        let command = |step: &StepDraft| {
            let field = Field::StepCommand(step.key);
            (field, one_line(&step.saved.command))
        };
        texts.extend(self.steps.iter().map(command));
        texts
    }

    fn draft(&self, typed: Typed) -> Result<RecordDraft, FormError> {
        let saved = self.saved.as_deref();
        let (name, steps) = (typed.name()?, self.steps(typed)?);
        let description = typed.text(Field::Description);
        Ok(RecordDraft::Action(ActionDraft {
            version: saved.map(|it| it.version.clone()),
            name: changed(name, saved.map(|it| &it.name)),
            description: changed(description, saved.map(|it| &it.description)),
            steps: changed(steps, saved.map(|it| &it.steps)),
        }))
    }

    fn catch_up(&mut self, state: &DesktopState, typed: Typed) {
        let Some(before) = &self.saved else {
            return;
        };
        let mut actions = state.automation.actions.iter();
        let Some(now) = actions.find(|action| action.id == before.id) else {
            return;
        };
        let untouched = self.steps(typed).is_ok_and(|steps| steps == before.steps);
        if untouched {
            self.take_steps(&now.steps);
        }
        self.saved = Some(Box::new(now.clone()));
    }

    fn chosen(&self, slot: Slot) -> Vec<&str> {
        let mut steps = self.steps.iter();
        let step = steps.find(|step| slot == Slot::Step(step.key));
        let target = step.and_then(|step| step.target.as_deref());
        target.into_iter().collect()
    }

    fn pick(&mut self, slot: Slot, id: &str) {
        let mut steps = self.steps.iter_mut();
        if let Some(step) = steps.find(|step| slot == Slot::Step(step.key)) {
            step.target = Some(id.to_owned());
        }
    }

    fn place_of(&self, hub_field: &str) -> Option<Field> {
        (hub_field == "steps").then_some(Field::Steps)
    }
}
