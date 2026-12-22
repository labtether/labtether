//! Add device: one command for the new device, and the wait until it is here.

use gpui::{
    Context, Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{TextStyles, Tone, quiet_button, small, solid, status_dot};
use labtether_ui_state::forms::{
    AddDevice, DeviceSystem, Form, IssuedToken, OpenForm, install_command,
};

use super::Ui;
use super::forms::{choices, column, copy_block, fields, meaning};
use super::parts::on_click;
use crate::DesktopShell;

pub(super) fn render(
    ui: &Ui,
    open: &OpenForm,
    form: &AddDevice,
    cx: &Context<DesktopShell>,
) -> Div {
    let options = DeviceSystem::ALL.map(|system| {
        let choose: fn(&mut Form, usize) = |form, index| {
            if let Form::AddDevice(form) = form {
                form.system = DeviceSystem::ALL[index];
            }
        };
        let id = format!("system-{}", system.label().to_lowercase());
        (id, system.label(), form.system == system, choose)
    });
    let content = fields(ui, open).child(choices("System", options, cx));
    match &form.token {
        Some(token) => content.child(install(ui, form, token, cx)),
        None => content,
    }
}

fn install(ui: &Ui, form: &AddDevice, token: &IssuedToken, cx: &Context<DesktopShell>) -> Div {
    let fingerprint = ui.state.admin.ca_fingerprint.as_deref();
    let in_command = (!form.token_apart).then_some(token.secret.as_str());
    let command = install_command(form.system, &form.hub_url, in_command, fingerprint);
    let (words, other) = if form.token_apart {
        (
            "The installer asks for this token. It stays out of the shell history.",
            "Put the token in the command",
        )
    } else {
        (
            "The command holds a token that works for one device.",
            "Show the token separately",
        )
    };
    column()
        .child(meaning(form.system.place()))
        .child(copy_block("copy-command", &command, "the command", cx))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(meaning(words).flex_1().min_w(px(0.0)))
                .child(small(quiet_button("token-apart", other)).on_click(on_click(
                    cx,
                    |shell, _, cx| {
                        let swap = |form: &mut Form| {
                            if let Form::AddDevice(form) = form {
                                form.token_apart = !form.token_apart;
                            }
                        };
                        shell.change_form(swap, cx);
                    },
                ))),
        )
        .children(
            form.token_apart
                .then(|| copy_block("copy-token", &token.secret, "the token", cx)),
        )
        .child(progress(ui, token, cx))
}

/// "Waiting for the device" until the Hub says who used the token.
fn progress(ui: &Ui, token: &IssuedToken, cx: &Context<DesktopShell>) -> Div {
    let tokens = &ui.state.admin.enrollment_tokens;
    let listed = tokens.iter().find(|listed| listed.id == token.id);
    let line = |tone: Tone, words: String| {
        div()
            .debug_selector(|| "add-device-progress".to_owned())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(status_dot(tone))
            .child(
                div()
                    .flex_1()
                    .text_body()
                    .text_color(solid(tone.word()))
                    .child(words),
            )
    };
    if let Some((device, unix)) =
        listed.and_then(|used| Some((used.used_by.clone()?, used.used_unix)))
    {
        let at = unix.map(|unix| format!(" at {}", ui.clock.short(unix)));
        let words = format!("{device} connected{}", at.unwrap_or_default());
        return line(Tone::Ok, words);
    }
    if token.expires_unix <= ui.clock.now_unix() {
        let again = small(quiet_button("new-command", "New command")).on_click(on_click(
            cx,
            |shell, _, cx| {
                let restart = |form: &mut Form| {
                    if let Form::AddDevice(form) = form {
                        form.token = None;
                    }
                };
                shell.change_form(restart, cx);
                shell.submit_form(cx);
            },
        ));
        return line(Tone::Warn, "This command has expired.".to_owned()).child(again);
    }
    let until = ui.clock.short(token.expires_unix);
    line(
        Tone::Neutral,
        format!("Waiting for the device. The command works until {until}."),
    )
}
