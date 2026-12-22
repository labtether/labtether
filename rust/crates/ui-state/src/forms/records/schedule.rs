//! A schedule: when it runs, in UTC, and what it runs where.

use labtether_client_core::cron::CronExpr;
use labtether_client_core::record_edits::{RecordDraft, ScheduleDraft};

use super::{Editor, Field, FieldSpec, FormError, Slot, Typed, changed, merge, one_line, spec};
use crate::{DesktopState, ScheduleItem};

/// Sunday is 0 in cron, and last in a week that starts on Monday.
pub const WEEKDAYS: [(u8, &str); 7] = [
    (1, "Mon"),
    (2, "Tue"),
    (3, "Wed"),
    (4, "Thu"),
    (5, "Fri"),
    (6, "Sat"),
    (0, "Sun"),
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum When {
    EveryHour,
    #[default]
    EveryDay,
    Weekdays,
    EveryWeek,
    Cron,
}

impl When {
    pub const ALL: [Self; 5] = [
        Self::EveryHour,
        Self::EveryDay,
        Self::Weekdays,
        Self::EveryWeek,
        Self::Cron,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::EveryHour => "Every hour",
            Self::EveryDay => "Every day",
            Self::Weekdays => "Weekdays",
            Self::EveryWeek => "Every week",
            Self::Cron => "Cron",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Job {
    #[default]
    Command,
    Action,
}

impl Job {
    pub const ALL: [Self; 2] = [Self::Command, Self::Action];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Action => "Saved action",
            Self::Command => "Command",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleForm {
    pub(super) saved: Option<Box<ScheduleItem>>,
    pub when: When,
    /// The day of [`When::EveryWeek`], as cron counts.
    pub weekday: u8,
    pub job: Job,
    pub action_id: Option<String>,
    pub targets: Vec<String>,
}

impl Default for ScheduleForm {
    fn default() -> Self {
        Self {
            saved: None,
            when: When::default(),
            weekday: 1,
            job: Job::default(),
            action_id: None,
            targets: Vec::new(),
        }
    }
}

impl From<&ScheduleItem> for ScheduleForm {
    fn from(schedule: &ScheduleItem) -> Self {
        let plan = Plan::read(&schedule.cron);
        Self {
            when: plan.when,
            weekday: plan.weekday,
            job: match schedule.action_id {
                Some(_) => Job::Action,
                None => Job::Command,
            },
            action_id: schedule.action_id.clone(),
            targets: schedule.target_ids.clone(),
            saved: Some(Box::new(schedule.clone())),
        }
    }
}

/// A cron expression as one of the simple choices.
struct Plan {
    when: When,
    weekday: u8,
    minute: u8,
    hour: u8,
}

impl Plan {
    fn read(cron: &str) -> Self {
        let plan = |when, weekday, minute, hour| Self {
            when,
            weekday,
            minute,
            hour,
        };
        // "03" or 7 for Sunday would come back in another way, so they stay cron.
        let number = |field: &str, below: u8| {
            let number: u8 = field.parse().ok()?;
            (number < below && number.to_string() == field).then_some(number)
        };
        let fields: Vec<&str> = cron.split_whitespace().collect();
        let &[minute, hour, "*", "*", weekday] = fields.as_slice() else {
            return plan(When::Cron, 1, 0, 0);
        };
        let day = number(weekday, 7);
        match (number(minute, 60), number(hour, 24), weekday, day) {
            (Some(minute), None, "*", _) if hour == "*" => plan(When::EveryHour, 1, minute, 0),
            (Some(minute), Some(hour), "*", _) => plan(When::EveryDay, 1, minute, hour),
            (Some(minute), Some(hour), "1-5", _) => plan(When::Weekdays, 1, minute, hour),
            (Some(minute), Some(hour), _, Some(day)) => plan(When::EveryWeek, day, minute, hour),
            _ => plan(When::Cron, 1, 0, 0),
        }
    }
}

impl ScheduleForm {
    /// The five cron fields for what is chosen and typed.
    pub fn cron(&self, typed: Typed) -> Result<String, FormError> {
        let weekday = match self.when {
            When::Cron => {
                let cron = typed.filled(Field::Cron, "Enter a time.")?;
                return Ok(cron.split_whitespace().collect::<Vec<_>>().join(" "));
            }
            When::EveryHour => {
                let wrong = || FormError::at(Field::Minute, "Enter a minute from 0 to 59.");
                let minute: u8 = typed.text(Field::Minute).parse().map_err(|_| wrong())?;
                return (minute < 60)
                    .then(|| format!("{minute} * * * *"))
                    .ok_or_else(wrong);
            }
            When::EveryDay => "*".to_owned(),
            When::Weekdays => "1-5".to_owned(),
            When::EveryWeek => self.weekday.to_string(),
        };
        let time = typed.text(Field::Time);
        let parts = time.split_once(':');
        let read = |text: &str, below: u8| text.parse().ok().filter(|&it: &u8| it < below);
        let time = parts.and_then(|(hour, minute)| {
            let minute = Some(minute).filter(|minute| minute.len() == 2)?;
            Some((read(hour, 24)?, read(minute, 60)?))
        });
        let (hour, minute) = time.ok_or_else(|| {
            FormError::at(
                Field::Time,
                "Enter a time from 00:00 to 23:59, such as 03:00.",
            )
        })?;
        Ok(format!("{minute} {hour} * * {weekday}"))
    }

    /// When it runs next after `now`. It is the same calculation as on the Hub.
    pub fn next_run_unix(&self, typed: Typed, now: i64) -> Result<i64, FormError> {
        let cron = self.cron(typed)?;
        let next = CronExpr::parse(&cron).and_then(|cron| cron.next_run_unix(now));
        next.map_err(|why| FormError::at(self.time_field(), why.to_string()))
    }

    const fn time_field(&self) -> Field {
        match self.when {
            When::Cron => Field::Cron,
            When::EveryHour => Field::Minute,
            _ => Field::Time,
        }
    }
}

impl Editor for ScheduleForm {
    fn noun(&self) -> &'static str {
        "schedule"
    }

    fn saved(&self) -> Option<(&str, &str)> {
        let saved = self.saved.as_ref()?;
        Some((&saved.id, &saved.name))
    }

    fn fields(&self) -> Vec<FieldSpec> {
        let mut fields = vec![
            spec(Field::Name, "Name", "Nightly backup"),
            match self.when {
                When::Cron => spec(
                    Field::Cron,
                    "Minute, hour, day, month and weekday, in UTC",
                    "0 3 * * *",
                ),
                When::EveryHour => spec(Field::Minute, "Minutes after the hour", "0"),
                _ => spec(Field::Time, "Time, in UTC", "03:00"),
            },
        ];
        if self.job == Job::Command {
            fields.push(spec(Field::Command, "Command", "zpool scrub tank"));
        }
        fields
    }

    fn texts(&self) -> Vec<(Field, String)> {
        let Some(saved) = &self.saved else {
            return Vec::new();
        };
        let plan = Plan::read(&saved.cron);
        let (minute, hour) = (plan.minute, plan.hour);
        vec![
            (Field::Name, saved.name.clone()),
            (Field::Cron, saved.cron.clone()),
            (Field::Minute, minute.to_string()),
            (Field::Time, format!("{hour:02}:{minute:02}")),
            (Field::Command, one_line(&saved.command)),
        ]
    }

    fn draft(&self, typed: Typed) -> Result<RecordDraft, FormError> {
        let saved = self.saved.as_deref();
        let name = typed.name()?;
        let cron = self.cron(typed)?;
        CronExpr::parse(&cron).map_err(|why| FormError::at(self.time_field(), why.to_string()))?;
        let missing = |slot, why: &str| FormError::at(Field::Chosen(slot), why);
        let (action_id, command, targets) = match self.job {
            Job::Action => {
                let action = self.action_id.clone();
                let action = action.ok_or_else(|| missing(Slot::Action, "Choose an action."))?;
                // Its steps say where it runs.
                (action, String::new(), Vec::new())
            }
            Job::Command => {
                let command = typed.filled(Field::Command, "Enter a command.")?;
                if self.targets.is_empty() {
                    return Err(missing(Slot::Targets, "Choose a device or group."));
                }
                let known = saved.map(|it| &it.command);
                let same = known.filter(|known| one_line(known) == command);
                let command = same.cloned().unwrap_or(command);
                (String::new(), command, self.targets.clone())
            }
        };
        let saved_action = saved.map(|it| it.action_id.clone().unwrap_or_default());
        let ran_an_action = saved.is_some_and(|it| it.action_id.is_some());
        // Another client can save a command or devices along with an action. They stay.
        let still_an_action = ran_an_action && self.job == Job::Action;
        Ok(RecordDraft::Schedule(ScheduleDraft {
            version: saved.map(|it| it.version.clone()),
            name: changed(name, saved.map(|it| &it.name)),
            cron_expr: changed(cron, saved.map(|it| &it.cron)),
            command: changed(command, saved.map(|it| &it.command)).filter(|_| !still_an_action),
            action_id: changed(action_id, saved_action.as_ref()),
            targets: changed(targets, saved.map(|it| &it.target_ids)).filter(|_| !still_an_action),
        }))
    }

    fn catch_up(&mut self, state: &DesktopState, _typed: Typed) {
        let Some(saved) = &self.saved else {
            return;
        };
        let mut schedules = state.automation.schedules.iter();
        let Some(now) = schedules.find(|schedule| schedule.id == saved.id) else {
            return;
        };
        let (before, now) = (Self::from(&**saved), Self::from(now));
        // The kind of time and its day belong together.
        if (self.when, self.weekday) == (before.when, before.weekday) {
            (self.when, self.weekday) = (now.when, now.weekday);
        }
        let work = |form: &Self| (form.job, form.action_id.clone());
        if work(self) == work(&before) {
            (self.job, self.action_id) = work(&now);
        }
        merge(&mut self.targets, before.targets, now.targets);
        self.saved = now.saved;
    }

    fn chosen(&self, slot: Slot) -> Vec<&str> {
        match slot {
            Slot::Action => self.action_id.as_deref().into_iter().collect(),
            Slot::Targets => self.targets.iter().map(String::as_str).collect(),
            _ => Vec::new(),
        }
    }

    fn pick(&mut self, slot: Slot, id: &str) {
        match slot {
            Slot::Action => self.action_id = Some(id.to_owned()),
            Slot::Targets => {
                let before = self.targets.len();
                self.targets.retain(|target| target != id);
                if self.targets.len() == before {
                    self.targets.push(id.to_owned());
                }
            }
            _ => {}
        }
    }

    fn place_of(&self, hub_field: &str) -> Option<Field> {
        Some(match hub_field {
            "cron_expr" => self.time_field(),
            "command" => Field::Command,
            "action_id" => Field::Chosen(Slot::Action),
            "targets" => Field::Chosen(Slot::Targets),
            _ => return None,
        })
    }
}
