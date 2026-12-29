//! The forms of the Containers page.

use gpui::{
    Context, Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    ButtonKind, Icon, TextStyles, button, clickable, dialog, dialog_footer, field_label, icon,
    list_row, quiet_button, secondary_button, segment, segments, small, solid, theme,
};
use labtether_ui_state::Target;
use labtether_ui_state::docker::{
    ContainerForm, DockerField, DockerForm, OpenDockerForm, RegistryForm, RemoveRegistryForm,
    RemoveStackForm, StackForm,
};

use super::container::policy_words;
use super::stacks::output_block;
use crate::DesktopShell;
use crate::docker_form::field_name;
use crate::keybindings::FORM_CONTEXT;
use crate::views::forms::{meaning, problem};
use crate::views::parts::on_click;
use crate::views::{Ui, dialogs};

const WIDE: f32 = 680.0;
/// Most names of networks to choose from. Any other can be typed.
const MAX_NETWORKS: usize = 8;

pub(in crate::views) const fn width(form: &DockerForm) -> f32 {
    match form {
        DockerForm::Container(_) | DockerForm::Stack(_) => WIDE,
        DockerForm::RemoveStack(_) | DockerForm::Registry(_) | DockerForm::RemoveRegistry(_) => {
            dialogs::WIDTH
        }
    }
}

pub(in crate::views) fn render(ui: &Ui, open: &OpenDockerForm, cx: &Context<DesktopShell>) -> Div {
    let content = match &open.form {
        DockerForm::Container(form) => container(ui, open, form, cx),
        DockerForm::Stack(form) => stack(ui, open, form, cx),
        DockerForm::RemoveStack(form) => remove_stack(ui, form, cx),
        DockerForm::Registry(form) => registry(ui, open, form),
        DockerForm::RemoveRegistry(form) => remove_registry(form),
    };
    let whole_form = open.error.as_ref().filter(|error| error.field.is_none());
    let output = open.output.as_ref();
    dialog(open.form.title())
        .debug_selector(|| "docker-dialog".to_owned())
        .key_context(FORM_CONTEXT)
        .w(px(width(&open.form)))
        .child(content)
        .children(whole_form.map(|error| problem(error.message.clone())))
        .children(open.news.map(meaning))
        .children(output.map(|output| output_block("form-output", output, 110.0)))
        .child(footer(ui, open, cx))
}

fn footer(ui: &Ui, open: &OpenDockerForm, cx: &Context<DesktopShell>) -> Div {
    let cancel = quiet_button("dialog-cancel", "Cancel")
        .on_click(on_click(cx, |shell, window, cx| {
            shell.close_dialog(window, cx)
        }));
    let (is_stack, is_loading, is_overtaken) = match &open.form {
        DockerForm::Stack(form) => (true, form.is_loading, form.is_overtaken),
        _ => (false, false, false),
    };
    let is_removal = matches!(
        open.form,
        DockerForm::RemoveStack(_) | DockerForm::RemoveRegistry(_)
    );
    let kind = if is_removal {
        ButtonKind::Danger
    } else {
        ButtonKind::Primary
    };
    let still = open.sending || is_loading;
    // A text that could not be read stays unread: sending an empty one would replace it.
    let word = match (open.sending, open.error.is_none()) {
        (true, _) => "Sending",
        (false, true) if is_loading => "Loading",
        _ => open.form.submit_label(),
    };
    dialog_footer()
        .child(cancel)
        .when(is_overtaken && !still, |footer| {
            let load = secondary_button("form-load", "Load current file");
            footer.child(load.on_click(on_click(cx, |shell, _, cx| shell.load_newer_text(cx))))
        })
        .when(is_stack, |footer| {
            let check = secondary_button("form-check", "Check");
            footer.child(if still {
                check.opacity(0.6)
            } else {
                check.on_click(on_click(cx, |shell, _, cx| shell.check_compose(cx)))
            })
        })
        .child(if still {
            button("form-submit", word, kind).opacity(0.6)
        } else {
            button("form-submit", word, kind)
                .when_some(ui.docker.submit.as_ref(), |button, focus| {
                    button.track_focus(focus)
                })
                .on_click(on_click(cx, |shell, _, cx| shell.submit_docker_form(cx)))
        })
}

fn column() -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(16.0))
}

fn row() -> Div {
    div().flex().flex_row().items_start().gap(px(16.0))
}

fn field(ui: &Ui, open: &OpenDockerForm, field: DockerField) -> Div {
    let input = ui.docker.field(field).cloned();
    let error = open.error.as_ref().filter(|it| it.field == Some(field));
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(6.0))
        .children(input.map(|input| field_label(field_name(field), input)))
        .children(error.map(|error| problem(error.message.clone())))
}

/// Which of several hosts or devices. One needs no choice.
fn places(
    label: &'static str,
    all: &[Target],
    chosen: usize,
    choose: fn(&mut DockerForm, usize),
    cx: &Context<DesktopShell>,
) -> Option<Div> {
    let options = all.iter().enumerate().map(|(index, place)| {
        segment(
            format!("place-{index}"),
            place.name.clone(),
            index == chosen,
        )
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.change_docker_form(|form| choose(form, index), cx)
        }))
    });
    let options = segments()
        .h_auto()
        .flex_wrap()
        .flex_shrink_1()
        .children(options);
    (all.len() > 1).then(|| field_label(label, div().flex().child(options)))
}

fn container(
    ui: &Ui,
    open: &OpenDockerForm,
    form: &ContainerForm,
    cx: &Context<DesktopShell>,
) -> Div {
    let choose: fn(&mut DockerForm, usize) = |form, index| {
        if let DockerForm::Container(form) = form {
            form.host = index;
        }
    };
    let hosts = places("Docker host", &form.hosts, form.host, choose, cx);
    let networks = form.networks.iter().take(MAX_NETWORKS).map(|name| {
        let chosen = name.clone();
        small(quiet_button(format!("network-{name}"), name.clone()))
            .max_w(px(200.0))
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.choose_network(&chosen, cx);
            }))
    });
    let networks = div().flex().flex_row().flex_wrap().children(networks);
    let policies = policy_words()
        .into_iter()
        .enumerate()
        .map(|(index, label)| {
            segment(format!("restart-{index}"), label, index == form.restart).on_click(on_click(
                cx,
                move |shell, _, cx| {
                    let choose = |form: &mut DockerForm| {
                        if let DockerForm::Container(form) = form {
                            form.restart = index;
                        }
                    };
                    shell.change_docker_form(choose, cx);
                },
            ))
        });
    let policies = div().flex().child(segments().children(policies));
    column()
        .children(hosts)
        .child(
            row()
                .child(field(ui, open, DockerField::Image))
                .child(field(ui, open, DockerField::Name)),
        )
        .child(
            row()
                .child(field(ui, open, DockerField::Ports))
                .child(field(ui, open, DockerField::Volumes)),
        )
        .child(
            row()
                .child(field(ui, open, DockerField::Environment))
                .child(
                    column().child(field(ui, open, DockerField::Command)).child(
                        field(ui, open, DockerField::Network)
                            .when(!form.networks.is_empty(), |field| field.child(networks)),
                    ),
                ),
        )
        .child(field_label("Restart policy", policies))
}

fn stack(ui: &Ui, open: &OpenDockerForm, form: &StackForm, cx: &Context<DesktopShell>) -> Div {
    let choose: fn(&mut DockerForm, usize) = |form, index| {
        if let DockerForm::Stack(form) = form {
            form.device = index;
        }
    };
    let devices = places("Device", &form.devices, form.device, choose, cx);
    let name = form
        .saved
        .is_none()
        .then(|| field(ui, open, DockerField::StackName));
    let file = small(quiet_button("compose-file", "Choose file"))
        .on_click(on_click(cx, |shell, _, cx| shell.choose_compose_file(cx)));
    let env_buttons = div()
        .flex()
        .flex_row()
        .gap(px(4.0))
        .child(
            small(quiet_button("stack-env-file", "Choose .env"))
                .on_click(on_click(cx, |shell, _, cx| shell.choose_env_file(cx))),
        )
        .child(
            small(quiet_button("stack-env-clear", "Clear"))
                .on_click(on_click(cx, |shell, _, cx| shell.clear_env_file(cx))),
        );
    let has_first_row = name.is_some() || devices.is_some();
    column()
        .when(has_first_row, |column| {
            column.child(row().children(name).children(devices))
        })
        .child(
            div()
                .relative()
                .flex()
                .child(field(ui, open, DockerField::Compose))
                .child(div().absolute().right(px(0.0)).top(px(-8.0)).child(file)),
        )
        .child(
            div()
                .relative()
                .flex()
                .child(field(ui, open, DockerField::StackEnv))
                .child(
                    div()
                        .absolute()
                        .right(px(0.0))
                        .top(px(-8.0))
                        .child(env_buttons),
                ),
        )
}

fn registry(ui: &Ui, open: &OpenDockerForm, form: &RegistryForm) -> Div {
    let hint = form
        .editing
        .is_some()
        .then(|| meaning("Leave the password blank to keep the saved secret."));
    column()
        .child(field(ui, open, DockerField::RegistryName))
        .child(field(ui, open, DockerField::RegistryServer))
        .child(field(ui, open, DockerField::RegistryUsername))
        .child(field(ui, open, DockerField::RegistryPassword))
        .children(hint)
}

fn remove_registry(form: &RemoveRegistryForm) -> Div {
    column().child(
        div()
            .text_body()
            .text_color(solid(theme().text2))
            .child(format!(
                "Pulls and Compose stacks will no longer sign in to {} with {}.",
                form.server, form.name
            )),
    )
}

fn remove_stack(ui: &Ui, form: &RemoveStackForm, cx: &Context<DesktopShell>) -> Div {
    let words = if form.managed {
        "Its containers and networks go, and its Compose file."
    } else {
        "Its containers and networks go. Its Compose file stays where it is."
    };
    let volumes = form.volumes;
    // The data in them does not come back, so not everybody may do it.
    let choice = ui.state.can("docker-admin:write").then(|| {
        let mark = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(16.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(solid(theme().field_line))
            .when(volumes, |mark| {
                mark.border_color(solid(theme().accent))
                    .bg(solid(theme().accent))
                    .child(icon(Icon::Check, 12.0, solid(theme().on_accent)))
            });
        clickable(list_row("remove-volumes"), false)
            .role(gpui::Role::CheckBox)
            .aria_selected(volumes)
            .child(mark)
            .child(
                div()
                    .text_body()
                    .child("Delete its volumes and the data in them"),
            )
            .on_click(on_click(cx, |shell, _, cx| {
                let toggle = |form: &mut DockerForm| {
                    if let DockerForm::RemoveStack(form) = form {
                        form.volumes = !form.volumes;
                    }
                };
                shell.change_docker_form(toggle, cx);
            }))
    });
    column()
        .child(
            div()
                .text_body()
                .text_color(solid(theme().text2))
                .child(words),
        )
        .children(choice)
}
