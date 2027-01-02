//! The forms that add something: a device, a user, an API key, a Docker host, a group, or a
//! time without alerts.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
    uniform_list,
};
use labtether_ui_kit::{
    TextStyles, dialog, dialog_footer, field_label, note, primary_button, quiet_button,
    secondary_button, segment, segments, solid, theme,
};
use labtether_ui_state::forms::account::AccountForm;
use labtether_ui_state::forms::sign_in::SignInForm;
use labtether_ui_state::forms::{
    Field, FieldSpec, Form, GroupForm, KeyAccess, KeyForm, KeyLife, OpenForm, Role, SILENCE_HOURS,
};

use super::incident_words::device_names;
use super::parts::on_click;
use super::{
    Ui, add_device, channel_form, connections, consoles, dialogs, form_lists, record_forms,
    recordings, sign_in_forms, tailscale,
};
use crate::DesktopShell;
use crate::answers::host_test_words;
use crate::keybindings::FORM_CONTEXT;

pub(super) const WIDE: f32 = 580.0;
/// Half a row shows that there are more.
const MEMBERS_HEIGHT: f32 = 234.0;

/// Commands and keys are long.
pub(super) const fn width(form: &Form) -> f32 {
    match form {
        Form::AddDevice(_) | Form::ApiKey(_) | Form::Record(_) | Form::Channel(_) => WIDE,
        Form::SignIn(form) => sign_in_forms::width(form),
        _ => dialogs::WIDTH,
    }
}

pub(super) fn render(ui: &Ui, open: &OpenForm, cx: &Context<DesktopShell>) -> Div {
    let form = &open.form;
    let content = match form {
        Form::Owner => {
            let why = "The Hub has no account yet. This person can manage everything.";
            fields(ui, open).child(meaning(why))
        }
        Form::User(role) => fields(ui, open).child(roles(*role, cx)),
        Form::AddDevice(form) => add_device::render(ui, open, form, cx),
        Form::ApiKey(form) => api_key(ui, open, form, cx),
        Form::DockerHost(form) => {
            let words = form.test.as_ref().map(|test| {
                if test.ok {
                    meaning(host_test_words("The host", test))
                } else {
                    let reason = test.error.clone();
                    problem(reason.unwrap_or_else(|| "The host did not answer.".to_owned()))
                }
            });
            fields_before(ui, open, Field::CaCertificate)
                .child(docker_security(form.certificates, cx))
                .children(fields_from(ui, open, Field::CaCertificate))
                .children(words)
        }
        Form::Group(form) => fields(ui, open).child(members(ui, form, cx)),
        Form::Record(form) => record_forms::render(ui, open, form, cx),
        Form::SignIn(form) => sign_in_forms::render(ui, open, form, cx),
        Form::Account(form) => account(ui, open, form, cx),
        Form::Channel(form) => channel_form::render(ui, open, form, cx),
        Form::Silence { hours, .. } => column().child(durations(*hours, cx)),
        Form::Recording(form) => recordings::settings(form, cx),
        Form::Tailscale(form) => tailscale::dialog_body(form, cx),
    };
    let whole_form = open.error.as_ref().filter(|error| {
        let shown = |spec: FieldSpec| error.field == Some(spec.field);
        match (form, error.field) {
            (Form::Record(form), Some(field)) => !form.shows(field),
            _ => !form.fields().into_iter().any(shown),
        }
    });
    let panel = dialog(form.title())
        .debug_selector(|| "form-dialog".to_owned())
        .key_context(FORM_CONTEXT)
        .w(px(width(form)));
    let panel = match form {
        Form::Record(form) => panel
            .min_h(px(0.0))
            .child(record_forms::scrolling(content))
            .children(record_forms::problem_out_of_sight(form, open).map(problem)),
        Form::SignIn(form) => panel
            .min_h(px(0.0))
            .child(record_forms::scrolling(content))
            .children(sign_in_forms::test_result(form)),
        Form::Channel(form) => panel
            .min_h(px(0.0))
            .child(record_forms::scrolling(content))
            .children(channel_form::test_result(form)),
        _ => panel.child(content),
    };
    panel
        .children(whole_form.map(|error| problem(error.message.clone())))
        .children(connections::test_result(form, cx))
        .children(consoles::test_result(form))
        .child(footer(ui, open, cx))
}

fn footer(ui: &Ui, open: &OpenForm, cx: &Context<DesktopShell>) -> Div {
    let label = open.form.submit_label();
    let close = match label {
        Some(_) => quiet_button("dialog-cancel", "Cancel"),
        // The only button, with nothing left to send.
        None => secondary_button("dialog-cancel", "Done"),
    }
    .on_click(on_click(cx, |shell, window, cx| {
        shell.close_dialog(window, cx);
    }));
    let test: Option<fn(&mut DesktopShell, &mut Context<DesktopShell>)> = match &open.form {
        Form::DockerHost(_) | Form::Channel(_) | Form::SignIn(SignInForm::SingleSignOn(_)) => {
            Some(DesktopShell::test_form)
        }
        Form::Record(form) if form.can_test() => Some(DesktopShell::test_connection),
        _ => None,
    };
    dialog_footer()
        .child(close)
        .children(test.map(|run| {
            let button = secondary_button("form-test", "Test");
            if open.sending {
                button.opacity(0.6)
            } else {
                button.on_click(on_click(cx, move |shell, _, cx| run(shell, cx)))
            }
        }))
        .children(label.map(|label| {
            if open.sending {
                return primary_button("form-submit", "Sending").opacity(0.6);
            }
            let focus = ui.form_inputs.and_then(|inputs| inputs.submit.as_ref());
            primary_button("form-submit", label)
                .when_some(focus, |button, focus| button.track_focus(focus))
                .on_click(on_click(cx, |shell, _, cx| shell.submit_form(cx)))
        }))
}

pub(super) fn column() -> Div {
    div().flex().flex_col().gap(px(16.0))
}

/// All text fields of the form, each with its problem right below.
pub(super) fn fields(ui: &Ui, open: &OpenForm) -> Div {
    let specs = open.form.fields();
    column().children(specs.into_iter().map(|spec| field(ui, open, spec)))
}

fn fields_before(ui: &Ui, open: &OpenForm, first_left_out: Field) -> Div {
    let specs = open.form.fields().into_iter();
    let shown = specs.take_while(|spec| spec.field != first_left_out);
    column().children(shown.map(|spec| field(ui, open, spec)))
}

fn fields_from(ui: &Ui, open: &OpenForm, first: Field) -> Vec<Div> {
    let specs = open.form.fields().into_iter();
    specs
        .skip_while(|spec| spec.field != first)
        .map(|spec| field(ui, open, spec))
        .collect()
}

pub(super) fn field(ui: &Ui, open: &OpenForm, spec: FieldSpec) -> Div {
    let input = ui.form_inputs.and_then(|inputs| inputs.get(spec.field));
    let error = open
        .error
        .as_ref()
        .filter(|error| error.field == Some(spec.field));
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .children(input.map(|input| field_label(spec.label, input.clone())))
        .children(error.map(|error| problem(error.message.clone())))
}

pub(super) fn problem(text: impl Into<SharedString>) -> Div {
    div()
        .debug_selector(|| "form-error".to_owned())
        .text_meta()
        .text_color(solid(theme().bad_text))
        .child(text.into())
}

pub(super) fn meaning(text: impl Into<SharedString>) -> Div {
    div().text_meta().child(text.into())
}

/// A row of choices below its name.
pub(super) fn choices(
    name: &'static str,
    options: impl IntoIterator<Item = (String, &'static str, bool, fn(&mut Form, usize))>,
    cx: &Context<DesktopShell>,
) -> Div {
    let options = options
        .into_iter()
        .enumerate()
        .map(|(index, (id, label, chosen, choose))| {
            segment(id, label, chosen).on_click(on_click(cx, move |shell, _, cx| {
                shell.change_form(|form| choose(form, index), cx);
            }))
        });
    field_label(name, div().flex().child(segments().children(options)))
}

fn account(ui: &Ui, open: &OpenForm, form: &AccountForm, cx: &Context<DesktopShell>) -> Div {
    match form {
        AccountForm::RoleOf { role, .. } => column().child(roles(*role, cx)),
        _ => fields(ui, open).child(meaning(form.effect())),
    }
}

fn roles(chosen: Role, cx: &Context<DesktopShell>) -> Div {
    let options = Role::ALL.map(|role| {
        let id = format!("role-{}", role.slug());
        let choose: fn(&mut Form, usize) = |form, index| {
            if let Form::User(role) | Form::Account(AccountForm::RoleOf { role, .. }) = form {
                *role = Role::ALL[index];
            }
        };
        (id, role.label(), role == chosen, choose)
    });
    choices("Role", options, cx).child(meaning(chosen.meaning()))
}

fn durations(chosen: i64, cx: &Context<DesktopShell>) -> Div {
    let options = SILENCE_HOURS.map(|hours| {
        let label = match hours {
            1 => "1 hour",
            4 => "4 hours",
            8 => "8 hours",
            _ => "24 hours",
        };
        let choose: fn(&mut Form, usize) = |form, index| {
            if let Form::Silence { hours, .. } = form {
                *hours = SILENCE_HOURS[index];
            }
        };
        (format!("hours-{hours}"), label, hours == chosen, choose)
    });
    choices("For how long", options, cx)
}

fn docker_security(certificates: bool, cx: &Context<DesktopShell>) -> Div {
    let option = |id: &str, label, on: bool| {
        let choose: fn(&mut Form, usize) = |form, index| {
            if let Form::DockerHost(form) = form {
                form.certificates = index == 1;
            }
        };
        (id.to_owned(), label, certificates == on, choose)
    };
    let options = [
        option("host-no-certificates", "No certificates", false),
        option("host-certificates", "Certificates", true),
    ];
    let warning = "An open port 2375 gives full control of the machine to everybody who \
                   can reach it. Use certificates outside a trusted network.";
    choices("Protection", options, cx).when(!certificates, |block| block.child(meaning(warning)))
}

fn api_key(ui: &Ui, open: &OpenForm, form: &KeyForm, cx: &Context<DesktopShell>) -> Div {
    if let Some(key) = &form.created {
        return column()
            .child(meaning("Copy this key now. It is not shown again."))
            .child(copy_block("copy-api-key", &key.secret, "the key", cx));
    }
    let access = KeyAccess::ALL.map(|access| {
        let id = format!("key-{}", access.label().to_lowercase().replace(' ', "-"));
        let choose: fn(&mut Form, usize) = |form, index| {
            if let Form::ApiKey(form) = form {
                form.access = KeyAccess::ALL[index];
            }
        };
        (id, access.label(), form.access == access, choose)
    });
    let life = KeyLife::ALL.map(|life| {
        let id = format!("key-{}", life.label().to_lowercase().replace(' ', "-"));
        let choose: fn(&mut Form, usize) = |form, index| {
            if let Form::ApiKey(form) = form {
                form.life = KeyLife::ALL[index];
            }
        };
        (id, life.label(), form.life == life, choose)
    });
    fields(ui, open)
        .child(choices("What it may do", access, cx).child(meaning(form.access.meaning())))
        .child(choices("Expires", life, cx))
}

/// Text to copy, such as a command or a key.
pub(super) fn copy_block(
    id: &'static str,
    text: &str,
    what: &'static str,
    cx: &Context<DesktopShell>,
) -> Div {
    let copied = text.to_owned();
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(solid(theme().field_line))
        .bg(solid(theme().sunk))
        .child(
            div()
                .debug_selector(move || format!("{id}-text"))
                .flex_1()
                .min_w(px(0.0))
                .py(px(5.0))
                .text_mono()
                .child(text.to_owned()),
        )
        .child(
            labtether_ui_kit::small(secondary_button(id, "Copy"))
                .on_click(on_click(cx, move |shell, _, cx| {
                    shell.copy(copied.clone(), what, cx)
                })),
        )
}

/// Every device with a tick for the ones in the group. Only the rows in view are built.
fn members(ui: &Ui, form: &GroupForm, cx: &Context<DesktopShell>) -> Div {
    let count = ui.state.nodes.len();
    let label = match device_names(ui.state, &form.members) {
        _ if form.members.is_empty() => "Devices".to_owned(),
        Some(names) => format!("Devices: {names}"),
        None => format!("Devices: {} chosen", form.members.len()),
    };
    if count == 0 {
        return field_label(label, note("No devices yet").px(px(0.0)));
    }
    // The Devices page puts problems first. Here a person looks for a name.
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by_key(|&index| ui.state.device_name(&ui.state.nodes[index].asset_id));
    let build = move |shell: &mut DesktopShell,
                      range: Range<usize>,
                      _: &mut Window,
                      cx: &mut Context<DesktopShell>| {
        range
            .filter_map(|place| member(shell, *order.get(place)?, cx))
            .collect::<Vec<_>>()
    };
    let rows = uniform_list("group-members", count, cx.processor(build))
        .h(px(MEMBERS_HEIGHT.min(36.0 * count as f32)))
        .w_full();
    field_label(
        label,
        div()
            .p(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(solid(theme().field_line))
            .child(rows),
    )
}

fn member(shell: &DesktopShell, index: usize, cx: &Context<DesktopShell>) -> Option<AnyElement> {
    let state = shell.state();
    let node = state.nodes.get(index)?;
    let id = node.asset_id.clone();
    let name = state.device_name(&node.asset_id).to_owned();
    let Some(labtether_ui_state::Dialog::Form(open)) = &state.dialog else {
        return None;
    };
    let Form::Group(form) = &open.form else {
        return None;
    };
    let chosen = form.members.contains(&id);
    Some(
        tick_row(format!("member-{id}"), name, chosen)
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.change_form(
                    |form| {
                        if let Form::Group(form) = form {
                            form.toggle(&id);
                        }
                    },
                    cx,
                );
            }))
            .into_any_element(),
    )
}

/// A name with a tick when it is chosen.
pub(super) fn tick_row(id: String, name: String, chosen: bool) -> Stateful<Div> {
    form_lists::tick_row(id, chosen)
        .aria_label(name.clone())
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_body()
                .truncate()
                .child(name),
        )
}
