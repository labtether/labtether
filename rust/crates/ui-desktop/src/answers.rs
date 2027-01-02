//! What happens when the Hub has answered a button or a form.

use gpui::Context;
use labtether_client_core::docker_hosts::DockerHostTest;
use labtether_client_core::people::SignedIn;
use labtether_ui_state::forms::account::AccountForm;
use labtether_ui_state::forms::{Form, FormAnswer, FormError};
use labtether_ui_state::{Dialog, HubAction, HubFailure, RunStatus, ToastLevel};

use crate::connection_form::test_words;
use crate::live::ActionAnswer;
use crate::session::NextDialog;
use crate::{DesktopShell, hub_map};

impl DesktopShell {
    pub(crate) fn action_done(
        &mut self,
        action: HubAction,
        result: Result<ActionAnswer, HubFailure>,
        now: i64,
        cx: &mut Context<Self>,
    ) {
        self.state.pending.retain(|pending| *pending != action);
        let (level, message) = match result {
            Err(failure) => {
                let reason = self.reason(&failure);
                match (&action, &failure) {
                    // "nas01 could not stop nginx: ..." says it all.
                    (HubAction::Device(_), HubFailure::Said(said))
                        if said.contains(" could not ") =>
                    {
                        (ToastLevel::Error, reason)
                    }
                    _ => failed(&action, &reason),
                }
            }
            Ok(ActionAnswer::Done) => {
                if matches!(action, HubAction::SignOut(_)) {
                    self.signed_out(cx);
                }
                (ToastLevel::Success, action.done_message())
            }
            Ok(ActionAnswer::Told(level, message)) => {
                self.docker_told(&action, level);
                (level, message)
            }
            Ok(ActionAnswer::Delivery { ok: true, .. }) => {
                (ToastLevel::Success, action.done_message())
            }
            Ok(ActionAnswer::Delivery { error, .. }) => {
                failed(&action, error.as_deref().unwrap_or_default())
            }
            Ok(ActionAnswer::HostTest(test)) if test.ok => {
                let target = action.target();
                (ToastLevel::Success, host_test_words(&target.name, &test))
            }
            Ok(ActionAnswer::HostTest(test)) => {
                failed(&action, test.error.as_deref().unwrap_or_default())
            }
            Ok(ActionAnswer::ConnectionTest(test)) if test.ok => (
                ToastLevel::Success,
                test_words(&action.target().name, &test),
            ),
            Ok(ActionAnswer::ConnectionTest(test)) => {
                failed(&action, test.error.as_deref().unwrap_or_default())
            }
            Ok(ActionAnswer::ConsoleTest(test)) if test.ok => {
                let target = action.target();
                let words = match test.found.as_deref() {
                    Some(found) if !found.is_empty() => format!("{target} answered. {found}."),
                    _ => format!("{target} answered."),
                };
                (ToastLevel::Success, words)
            }
            Ok(ActionAnswer::ConsoleTest(test)) => {
                failed(&action, test.error.as_deref().unwrap_or_default())
            }
            Ok(ActionAnswer::StillRunning(words)) => (ToastLevel::Info, words),
            Ok(ActionAnswer::Run { status, steps }) => {
                let target = action.target();
                match hub_map::run_report(&status, steps, &self.state, now) {
                    None => (
                        ToastLevel::Warning,
                        format!("The Hub did not say how {target} went."),
                    ),
                    Some(report) => {
                        let news = match report.status {
                            RunStatus::Succeeded => (ToastLevel::Success, action.done_message()),
                            RunStatus::Failed => {
                                let reason = report.failure().unwrap_or_default();
                                let message = format!("{target} failed. {reason}");
                                (ToastLevel::Error, message)
                            }
                            RunStatus::Queued | RunStatus::Running => {
                                (ToastLevel::Info, format!("{target} is still running."))
                            }
                        };
                        let reports = &mut self.state.automation.reports;
                        if matches!(report.status, RunStatus::Queued | RunStatus::Running) {
                            // The Hub does not send the end of this run later.
                            reports.remove(&target.id);
                        } else {
                            reports.insert(target.id.clone(), report);
                        }
                        news
                    }
                }
            }
        };
        if let HubAction::Device(action) = &action {
            self.reload_device_part(action.device());
        }
        self.notify_person(level, message, cx);
    }

    /// The Hub ended the session. The app forgets it and asks who is there.
    fn signed_out(&mut self, cx: &mut Context<Self>) {
        self.session = None;
        self.leave_screen(cx);
        self.terminals.close_all();
        self.state.clear_hub_data();
        if matches!(self.state.dialog, Some(Dialog::Form(_))) {
            self.state.dialog = None;
        }
        self.form_inputs = None;
        self.state.settings.has_token = false;
        if let Some(mut config) = self.session_config.take() {
            config.api_token = None;
            self.save_hub(&config, cx);
            self.session_config = Some(config);
        }
        self.next_dialog = Some(NextDialog::SignIn);
    }

    pub(crate) fn form_done(
        &mut self,
        id: u64,
        result: Result<FormAnswer, HubFailure>,
        cx: &mut Context<Self>,
    ) {
        let failure = match result {
            Ok(FormAnswer::SignedIn(who)) => return self.owner_created(who, cx),
            Ok(answer) => {
                let shows_more = self
                    .form_with_id(id)
                    .is_some_and(|form| form.take_answer(&answer));
                if shows_more {
                    self.show_next_step(cx);
                } else if !self.tested_without_form(id, &answer, cx) {
                    self.form_is_finished(id, cx);
                }
                return;
            }
            Err(failure) => failure,
        };
        let message = self.reason(&failure);
        if failure == HubFailure::GroupChanged && self.form_with_id(id).is_some() {
            self.catch_up_group(cx);
        }
        if failure == HubFailure::RecordChanged && self.form_with_id(id).is_some() {
            self.catch_up_record(cx);
        }
        if let Some(open) = self.form_with_id(id) {
            let is_empty_again = matches!(open.form, Form::Account(_));
            let place = match (&open.form, &failure) {
                (Form::Record(form), HubFailure::Refused { field, .. }) => form.place_of(field),
                (Form::Account(_), HubFailure::Refused { field, .. }) => {
                    AccountForm::place_of(field)
                }
                _ => None,
            };
            open.fail(place.map_or_else(
                || FormError::of_form(message.clone()),
                |field| FormError::at(field, message.clone()),
            ));
            if is_empty_again {
                self.next_dialog = Some(NextDialog::NextField);
            }
        }
    }

    fn form_is_finished(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.form_with_id(id).is_some() {
            self.state.dialog = None;
            self.form_inputs = None;
        }
        if let Some((_, message)) = self.sent_form.take_if(|(sent, _)| *sent == id) {
            self.notify_person(ToastLevel::Success, message, cx);
        }
    }

    /// The first account exists and is signed in. From now on the app is that person.
    fn owner_created(&mut self, who: SignedIn, cx: &mut Context<Self>) {
        self.state.dialog = None;
        self.form_inputs = None;
        if let Some((_, message)) = self.sent_form.take() {
            self.notify_person(ToastLevel::Success, message, cx);
        }
        let Some(mut config) = self.session_config.clone() else {
            return;
        };
        config.continue_as(who);
        self.terminals.close_all();
        self.state.clear_hub_data();
        self.save_hub(&config, cx);
        self.connect_to(config, cx);
    }
}

fn failed(action: &HubAction, reason: &str) -> (ToastLevel, String) {
    let message = format!("{} {reason}", action.failed_message());
    (ToastLevel::Error, message)
}

/// "docker01 answered. Docker 28.5.1, 12 containers."
pub(crate) fn host_test_words(name: &str, test: &DockerHostTest) -> String {
    let version = test.docker_version.as_deref().map(str::trim);
    let version = version.filter(|version| !version.is_empty());
    let details: Vec<String> = [
        version.map(|version| format!("Docker {version}")),
        test.container_count.map(|count| match count {
            1 => "1 container".to_owned(),
            count => format!("{count} containers"),
        }),
    ]
    .into_iter()
    .flatten()
    .collect();
    if details.is_empty() {
        format!("{name} answered.")
    } else {
        format!("{name} answered. {}.", details.join(", "))
    }
}
