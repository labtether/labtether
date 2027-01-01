//! The fields that set up a Hub. Used in the dialog and on the Dashboard of a new install.

use gpui::{
    Context, Div, InteractiveElement, ParentElement, Stateful, StatefulInteractiveElement, Styled,
    div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, dialog_footer, field_label, icon, primary_button, quiet_button,
    secondary_button, segment, segments, small, solid, theme,
};
use labtether_ui_state::{ConnectField, ConnectStep, SignInWay};

use super::Ui;
use super::parts::on_click;
use crate::DesktopShell;
use crate::keybindings::CONNECT_CONTEXT;

pub(super) fn render(ui: &Ui, in_dialog: bool, cx: &Context<DesktopShell>) -> Div {
    let form = &ui.state.connect_form;
    match &form.step {
        ConnectStep::Details => {}
        ConnectStep::Code => return code_step(ui, cx),
        ConnectStep::Browser { page } => return browser_step(page, cx),
    }
    let settings = &ui.state.settings;
    let now = match (&settings.username, settings.single_sign_on) {
        (Some(_), true) => SignInWay::SingleSignOn,
        (Some(_), false) => SignInWay::Password,
        (None, _) => SignInWay::ApiToken,
    };
    let keeps = in_dialog && settings.has_token && now == form.way;
    let choice = |id: &'static str, label: &'static str, way: SignInWay| {
        segment(id, label, form.way == way).on_click(on_click(cx, move |shell, _, cx| {
            shell.set_sign_in_way(way, cx)
        }))
    };
    div()
        .key_context(CONNECT_CONTEXT)
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(field(
            ui,
            ConnectField::Address,
            field_label("Hub address", ui.inputs.hub_address.clone()),
        ))
        .child(field(
            ui,
            ConnectField::Way,
            field_label(
                "Sign in with",
                div().flex().child(
                    segments()
                        .child(choice(
                            "sign-in-password",
                            "Name and password",
                            SignInWay::Password,
                        ))
                        .child(choice(
                            "sign-in-sso",
                            "Single sign-on",
                            SignInWay::SingleSignOn,
                        ))
                        .child(choice("sign-in-token", "API token", SignInWay::ApiToken)),
                ),
            ),
        ))
        .map(|fields| match form.way {
            SignInWay::SingleSignOn => fields,
            SignInWay::Password => fields
                .child(field(
                    ui,
                    ConnectField::Username,
                    field_label("Name", ui.inputs.username.clone()),
                ))
                .child(
                    field(
                        ui,
                        ConnectField::Password,
                        field_label("Password", ui.inputs.password.clone()),
                    )
                    .when(keeps, |field| {
                        field.child(hint("Leave empty to stay signed in."))
                    }),
                ),
            SignInWay::ApiToken => fields.child(
                field(
                    ui,
                    ConnectField::Token,
                    field_label("API token", ui.inputs.api_token.clone()),
                )
                .child(hint(if keeps {
                    "Leave empty to keep the saved token."
                } else {
                    "An API key, or LABTETHER_API_TOKEN from the .env file of the Hub."
                })),
            ),
        })
        .child(certificate_toggle(form.show_certificate, cx))
        .children(form.show_certificate.then(|| certificate_step(ui, cx)))
        .child(
            dialog_footer()
                .when(in_dialog, |footer| {
                    footer.child(
                        quiet_button("dialog-cancel", "Cancel")
                            .on_click(on_click(cx, |shell, window, cx| {
                                shell.close_dialog(window, cx)
                            })),
                    )
                })
                .child(if form.connecting {
                    primary_button("connect-submit", "Connecting").opacity(0.6)
                } else {
                    primary_button("connect-submit", "Connect").on_click(on_click(
                        cx,
                        |shell, _, cx| {
                            shell.submit_connection(cx);
                        },
                    ))
                }),
        )
}

/// The password was right. The account wants a code, too.
fn code_step(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let form = &ui.state.connect_form;
    let label = AUTH_CODE;
    div()
        .key_context(CONNECT_CONTEXT)
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(field(
            ui,
            ConnectField::Code,
            field_label(label, ui.inputs.code.clone()),
        ))
        .child(dialog_footer().child(back(cx)).child(if form.connecting {
            primary_button("connect-submit", "Signing in").opacity(0.6)
        } else {
            primary_button("connect-submit", "Sign in")
                .on_click(on_click(cx, |shell, _, cx| shell.submit_connection(cx)))
        }))
}

fn browser_step(page: &str, cx: &Context<DesktopShell>) -> Div {
    let page = page.to_owned();
    let again = secondary_button("open-browser", "Open the page again")
        .on_click(on_click(cx, move |_, _, cx| cx.open_url(&page)));
    div()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(
            div()
                .text_body()
                .child("Sign in on the page that opened in your browser."),
        )
        .child(dialog_footer().child(back(cx)).child(again))
}

fn back(cx: &Context<DesktopShell>) -> Stateful<Div> {
    quiet_button("connect-back", "Back")
        .on_click(on_click(cx, |shell, _, cx| shell.back_to_details(cx)))
}

pub(super) const AUTH_CODE: &str = "Authenticator code or recovery code";

/// Few people need this part, so it is closed until somebody asks for it or it has a problem.
fn certificate_toggle(is_open: bool, cx: &Context<DesktopShell>) -> Div {
    let arrow = if is_open { Icon::Down } else { Icon::Right };
    let label = "Certificate and encryption";
    let toggle = small(quiet_button("show-certificate", label))
        .aria_expanded(is_open)
        .ml(px(-11.0))
        .gap(px(4.0))
        .child(icon(arrow, 14.0, solid(theme().text3)))
        .on_click(on_click(cx, |shell, _, cx| {
            shell.toggle_certificate_step(cx);
        }));
    div().flex().child(toggle)
}

fn certificate_step(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let require_pq = ui.state.connect_form.require_pq;
    let certificate = div()
        .flex()
        .flex_row()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(ui.inputs.certificate.clone()),
        )
        .child(
            secondary_button("choose-certificate", "Choose file")
                .on_click(on_click(cx, |shell, _, cx| shell.choose_certificate(cx))),
        );
    let choice = |id: &'static str, label: &'static str, value: bool| {
        segment(id, label, require_pq == value).on_click(on_click(cx, move |shell, _, cx| {
            shell.set_require_pq(value, cx);
        }))
    };
    field(
        ui,
        ConnectField::Certificate,
        field_label("CA certificate, if the Hub made its own", certificate),
    )
    .child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .pt(px(10.0))
            .child(div().flex_1().text_body().child("Post-quantum TLS"))
            .child(
                segments()
                    .child(choice("pq-required", "Required", true))
                    .child(choice("pq-optional", "Optional", false)),
            ),
    )
}

/// A field with the problem that belongs to it right below.
pub(super) fn field(ui: &Ui, field: ConnectField, content: Div) -> Div {
    let error = ui
        .state
        .connect_form
        .error
        .as_ref()
        .filter(|error| error.field == field);
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(content)
        .children(error.map(|error| {
            div()
                .debug_selector(|| "connect-error".to_owned())
                .text_meta()
                .text_color(solid(theme().bad_text))
                .child(error.message.clone())
        }))
}

pub(super) fn hint(text: &'static str) -> Div {
    div().text_meta().child(text)
}
