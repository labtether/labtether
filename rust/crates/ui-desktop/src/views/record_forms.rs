//! The forms for saved actions, schedules, webhooks, services, health checks, alert rules,
//! links between devices and connections.

use gpui::{
    Context, Div, InteractiveElement, ParentElement, Stateful, StatefulInteractiveElement, Styled,
    div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, field_label, icon_button, secondary_button, segment, segments, small, solid,
    theme,
};
use labtether_ui_state::forms::records::{
    ActionForm, AlertRuleForm, EVENTS, HealthCheckForm, Job, LinkForm, RecordForm, RecordKind,
    ScheduleForm, Slot, Typed, WEEKDAYS, WebhookForm, When,
};
use labtether_ui_state::forms::{Field, Form, OpenForm};
use labtether_ui_state::{Compare, Measurement, Relation, Severity, duration};

use super::Ui;
use super::form_lists::tick_row;
use super::forms::{column, copy_block, field, fields, meaning, problem};
use super::parts::on_click;
use super::words::{event_words, utc_words};
use crate::DesktopShell;

/// Room for the focus ring, which the scrolling block would cut off.
const RING: f32 = 3.0;
/// With more steps than this, a step with a problem can be out of sight.
const STEPS_IN_SIGHT: usize = 2;

pub(super) fn render(
    ui: &Ui,
    open: &OpenForm,
    form: &RecordForm,
    cx: &Context<DesktopShell>,
) -> Div {
    let view = View { ui, open, form, cx };
    match &form.kind {
        RecordKind::Action(action) => view.action(action),
        RecordKind::Schedule(schedule) => view.schedule(schedule),
        RecordKind::Webhook(webhook) => view.webhook(webhook),
        RecordKind::Service(_) => column()
            .child(view.text(Field::Name))
            .child(view.list(Slot::Device, "Device", "Choose a device"))
            .child(view.text(Field::Address))
            .child(view.text(Field::Category)),
        RecordKind::HealthCheck(check) => view.health_check(check),
        RecordKind::AlertRule(rule) => view.alert_rule(rule),
        RecordKind::Link(link) => view.link(link),
        RecordKind::Connection(connection) => view.connection(connection),
        RecordKind::Console(console) => view.console(console),
    }
}

/// A form that is higher than the window scrolls between its title and its buttons.
pub(super) fn scrolling(content: Div) -> Stateful<Div> {
    div()
        .id("form-scroll")
        .min_h(px(0.0))
        .m(px(-RING))
        .p(px(RING))
        .overflow_y_scroll()
        .child(content)
}

/// "Step 7: Enter a command." below a long form, because the step itself can be out of sight.
pub(super) fn problem_out_of_sight(form: &RecordForm, open: &OpenForm) -> Option<String> {
    let RecordKind::Action(action) = &form.kind else {
        return None;
    };
    let error = open.error.as_ref()?;
    let (Field::StepCommand(key) | Field::Chosen(Slot::Step(key))) = error.field? else {
        return None;
    };
    let place = action.steps.iter().position(|step| step.key == key)?;
    let hidden = action.steps.len() > STEPS_IN_SIGHT;
    hidden.then(|| format!("Step {}: {}", place + 1, error.message))
}

pub(super) struct View<'a, 'b> {
    pub ui: &'a Ui<'a>,
    pub open: &'a OpenForm,
    pub form: &'a RecordForm,
    pub cx: &'a Context<'b, DesktopShell>,
}

impl View<'_, '_> {
    /// One text field of the form, with its problem right below. Nothing when it does not show.
    pub fn text(&self, wanted: Field) -> Div {
        let mut specs = self.open.form.fields().into_iter();
        let spec = specs.find(|spec| spec.field == wanted);
        spec.map_or_else(div, |spec| field(self.ui, self.open, spec))
    }

    /// What stands in the text fields now.
    pub fn typed(&self, field: Field) -> String {
        let inputs = self.ui.form_inputs;
        let input = inputs.and_then(|inputs| inputs.get(field));
        input.map_or_else(String::new, |input| input.read(self.cx).text().to_owned())
    }

    pub fn problem_at(&self, field: Field) -> Option<Div> {
        let error = self.open.error.as_ref();
        let error = error.filter(|error| error.field == Some(field))?;
        Some(problem(error.message.clone()))
    }

    /// A row of choices below its name. `set` puts one into the form.
    pub fn options<T: Copy + PartialEq + 'static>(
        &self,
        label: &'static str,
        id: &'static str,
        all: &[T],
        chosen: T,
        name: impl Fn(T) -> String,
        set: fn(&mut RecordKind, T),
    ) -> Div {
        let options = all.iter().map(|&option| {
            let name = name(option);
            let slug = name.to_lowercase().replace(' ', "-");
            segment(format!("{id}-{slug}"), name, option == chosen)
                .on_click(on_click(self.cx, move |shell, _, cx| {
                    change(shell, move |kind| set(kind, option), cx)
                }))
        });
        field_label(label, div().flex().child(segments().children(options)))
    }

    fn action(&self, form: &ActionForm) -> Div {
        let only_one = form.steps.len() == 1;
        let steps = form.steps.iter().enumerate().map(|(place, step)| {
            let key = step.key;
            let number = place + 1;
            let tool = |id: &str, glyph, label: String, run: fn(&mut ActionForm, u16)| {
                icon_button(format!("{id}-step-{number}"), glyph, label).on_click(on_click(
                    self.cx,
                    move |shell, _, cx| {
                        change(shell, |kind| on_action(kind, |form| run(form, key)), cx);
                    },
                ))
            };
            let head = div()
                .flex()
                .flex_row()
                .items_center()
                .h(px(28.0))
                .child(div().flex_1().text_name().child(format!("Step {number}")))
                .when(place > 0, |head| {
                    let label = format!("Move step {number} up");
                    head.child(tool("raise", Icon::Up, label, ActionForm::move_step_up))
                })
                .when(!only_one, |head| {
                    let label = format!("Remove step {number}");
                    head.child(tool("remove", Icon::Close, label, ActionForm::remove_step))
                });
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .pt(px(8.0))
                .border_t_1()
                .border_color(solid(theme().field_line))
                .child(head)
                .child(
                    column()
                        .child(self.list(
                            Slot::Step(key),
                            "Device or group",
                            "Choose a device or group",
                        ))
                        .child(self.text(Field::StepCommand(key))),
                )
        });
        let add = small(secondary_button("add-step", "Add step"))
            .on_click(on_click(self.cx, |shell, _, cx| {
                change(shell, |kind| on_action(kind, ActionForm::add_step), cx)
            }));
        column()
            .child(self.text(Field::Name))
            .child(self.text(Field::Description))
            .children(steps)
            .children(self.problem_at(Field::Steps))
            .when(form.can_add_step(), |form| {
                form.child(div().flex().child(add))
            })
    }

    fn schedule(&self, form: &ScheduleForm) -> Div {
        let when = self.options(
            "When",
            "when",
            &When::ALL,
            form.when,
            |it| it.label().to_owned(),
            |kind, it| {
                if let RecordKind::Schedule(form) = kind {
                    form.when = it;
                }
            },
        );
        let weekday = WEEKDAYS.into_iter().find(|(day, _)| *day == form.weekday);
        let day = self.options(
            "Day",
            "day",
            &WEEKDAYS,
            weekday.unwrap_or(WEEKDAYS[0]),
            |(_, name)| name.to_owned(),
            |kind, (day, _)| {
                if let RecordKind::Schedule(form) = kind {
                    form.weekday = day;
                }
            },
        );
        let time = match form.when {
            When::Cron => Field::Cron,
            When::EveryHour => Field::Minute,
            _ => Field::Time,
        };
        let job = self.options(
            "Runs",
            "runs",
            &Job::ALL,
            form.job,
            |it| it.label().to_owned(),
            |kind, it| {
                if let RecordKind::Schedule(form) = kind {
                    form.job = it;
                }
            },
        );
        let typed = |field| self.typed(field);
        let next = form.next_run_unix(Typed(&typed), self.ui.clock.now_unix());
        let next = next.ok().map(|unix| {
            let (local, utc) = (self.ui.clock.short(unix), utc_words(unix));
            meaning(format!("Next run {local} on this computer, {utc} UTC"))
                .debug_selector(|| "form-next-run".to_owned())
        });
        let form_so_far = column()
            .child(self.text(Field::Name))
            .child(when)
            .when(form.when == When::EveryWeek, |column| column.child(day))
            .child(self.text(time).children(next))
            .child(job);
        match form.job {
            Job::Action => form_so_far.child(self.list(Slot::Action, "Action", "Choose an action")),
            Job::Command => form_so_far
                .child(self.text(Field::Command))
                .child(self.list(
                    Slot::Targets,
                    "Devices and groups",
                    "Choose devices or groups",
                )),
        }
    }

    fn webhook(&self, form: &WebhookForm) -> Div {
        if let Some(secret) = form.created.as_ref().and_then(|it| it.secret.as_ref()) {
            return column()
                .child(meaning("Copy this secret now. It is not shown again."))
                .child(copy_block(
                    "copy-webhook-secret",
                    secret,
                    "the secret",
                    self.cx,
                ))
                .child(meaning(
                    "The Hub signs every message with it, in the header X-LabTether-Signature.",
                ));
        }
        let events = EVENTS.iter().zip(form.events).enumerate();
        let events = events.map(|(at, (event, chosen))| {
            tick_row(format!("event-{}", event.replace('.', "-")), chosen)
                .child(div().text_body().child(event_words(event)))
                .on_click(on_click(self.cx, move |shell, _, cx| {
                    let toggle = |kind: &mut RecordKind| {
                        if let RecordKind::Webhook(form) = kind {
                            form.toggle(at);
                        }
                    };
                    change(shell, toggle, cx);
                }))
        });
        let secret = (!form.is_new()).then(|| {
            self.options(
                "Secret",
                "secret",
                &[false, true],
                form.new_secret,
                |new| if new { "Make a new one" } else { "Keep" }.to_owned(),
                |kind, new| {
                    if let RecordKind::Webhook(form) = kind {
                        form.new_secret = new;
                    }
                },
            )
        });
        fields(self.ui, self.open)
            .child(
                field_label(
                    "Events",
                    div()
                        .flex()
                        .flex_col()
                        .p(px(4.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(solid(theme().field_line))
                        .children(events),
                )
                .children(self.problem_at(Field::Events)),
            )
            .children(secret)
    }

    fn health_check(&self, form: &HealthCheckForm) -> Div {
        let kind = self.options(
            "Checks",
            "checks",
            &[false, true],
            form.is_tcp,
            |tcp| if tcp { "TCP port" } else { "Web address" }.to_owned(),
            |kind, tcp| {
                if let RecordKind::HealthCheck(form) = kind {
                    form.is_tcp = tcp;
                }
            },
        );
        let interval = self.options(
            "Every",
            "every",
            &form.intervals(),
            form.interval,
            |secs| duration(secs.into()),
            |kind, secs| {
                if let RecordKind::HealthCheck(form) = kind {
                    form.interval = secs;
                }
            },
        );
        let place = if form.is_tcp {
            Field::HostPort
        } else {
            Field::Address
        };
        column()
            .child(self.text(Field::Name))
            .child(kind)
            .child(self.text(place))
            .child(interval)
    }

    fn alert_rule(&self, form: &AlertRuleForm) -> Div {
        let measurement = self.options(
            "Watches",
            "watches",
            &Measurement::ALL,
            form.measurement,
            |it| it.label().to_owned(),
            |kind, it| on_rule(kind, |form| form.measurement = it),
        );
        let compare = self.options(
            "Opens an alert",
            "compare",
            &Compare::CHOICES,
            form.compare,
            |it| format!("{} the limit", it.label()),
            |kind, it| on_rule(kind, |form| form.compare = it),
        );
        let wait = self.options(
            "For at least",
            "wait",
            &form.waits(),
            form.for_secs,
            |secs| match secs {
                0 => "One measurement".to_owned(),
                secs => duration(secs),
            },
            |kind, secs| on_rule(kind, |form| form.for_secs = secs),
        );
        let severity = self.options(
            "Severity",
            "severity",
            &Severity::ALL,
            form.severity,
            |it| it.label().to_owned(),
            |kind, it| on_rule(kind, |form| form.severity = it),
        );
        let state = (!form.is_new()).then(|| {
            self.options(
                "Rule",
                "rule",
                &[true, false],
                form.enabled,
                |on| if on { "On" } else { "Off" }.to_owned(),
                |kind, on| on_rule(kind, |form| form.enabled = on),
            )
        });
        column()
            .child(self.text(Field::Name))
            .child(measurement)
            .child(compare)
            .child(self.text(Field::Limit))
            .child(wait)
            .child(severity)
            .child(self.list(Slot::Device, "Device", "Every device"))
            .children(state)
    }

    fn link(&self, form: &LinkForm) -> Div {
        let relation = self.options(
            "Relation",
            "relation",
            &Relation::CHOICES,
            form.relation,
            |it| it.source_word().to_owned(),
            |kind, it| {
                if let RecordKind::Link(form) = kind {
                    form.relation = it;
                }
            },
        );
        column()
            .child(self.list(Slot::Device, "Device", "Choose a device"))
            .child(relation)
            .child(self.list(Slot::OtherDevice, "Other device", "Choose a device"))
    }
}

fn on_action(kind: &mut RecordKind, run: impl FnOnce(&mut ActionForm)) {
    if let RecordKind::Action(form) = kind {
        run(form);
    }
}

fn on_rule(kind: &mut RecordKind, run: impl FnOnce(&mut AlertRuleForm)) {
    if let RecordKind::AlertRule(form) = kind {
        run(form);
    }
}

fn change(
    shell: &mut DesktopShell,
    run: impl FnOnce(&mut RecordKind),
    cx: &mut Context<DesktopShell>,
) {
    let run = |form: &mut Form| {
        if let Form::Record(form) = form {
            run(&mut form.kind);
        }
    };
    shell.change_form(run, cx);
}
