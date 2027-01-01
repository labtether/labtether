//! The page in a browser before a person has signed in.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, Role, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    TextStyles, field_label, primary_button, quiet_button, secondary_button, service_logo, sheet,
    solid, theme,
};
use labtether_ui_state::{ConnectField, hub_name};

use super::Ui;
use super::connect_form::{AUTH_CODE, field, hint};
use super::frame::scroll_area;
use super::parts::on_click;
use crate::DesktopShell;
use crate::clock::Clock;
use crate::keybindings::{
    CONNECT_CONTEXT, FocusNext, FocusPrevious, KEY_CONTEXT, SubmitConnection,
};
use crate::web::Gate;

impl DesktopShell {
    /// The page instead of everything else, while nobody is signed in.
    pub(super) fn sign_in_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.is_locked(window, cx) {
            return None;
        }
        let clock = Clock::system();
        let ui = self.ui(&clock);
        let hub = hub_name(&self.state.settings.hub_url).to_owned();
        let panel = match self.web.gate {
            Gate::Open => return None,
            Gate::Asking { .. } => None,
            Gate::SignIn { ended } => {
                let lead = if ended { "Your session ended." } else { "" };
                let other = self.single_sign_on_button(&ui, cx);
                Some(form(
                    &ui,
                    ("Sign in", lead),
                    fields(&ui),
                    SIGN_IN,
                    other,
                    cx,
                ))
            }
            Gate::Code => {
                let code = field_label(AUTH_CODE, ui.inputs.code.clone());
                let code = vec![field(&ui, ConnectField::Code, code)];
                let back = quiet_button("sign-in-back", "Back")
                    .on_click(on_click(cx, |shell, window, cx| {
                        shell.back_to_password(window, cx)
                    }));
                let back = div().flex().flex_col().child(back);
                Some(form(&ui, ("Sign in", ""), code, SIGN_IN, Some(back), cx))
            }
            Gate::Setup => Some(form(
                &ui,
                ("Create the first account", "This Hub has no account yet."),
                self.setup_fields(&ui),
                ("Create account", "Creating account"),
                None,
                cx,
            )),
        };
        // The page that loads this one has the same mark and line, so nothing jumps.
        let line = match self.web.gate {
            Gate::Asking { no_answer: false } => format!("Connecting to {hub}"),
            Gate::Asking { no_answer: true } => format!("No answer from {hub}. Trying again."),
            _ => hub,
        };
        let brand = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .text_title()
            .children(service_logo("LabTether", 28.0))
            .child("LabTether");
        let content = div()
            .min_h_full()
            .flex()
            .flex_none()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(20.0))
            .p(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(brand)
                    .child(div().text_meta().text_center().child(line)),
            )
            .children(panel);
        let page = div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(solid(theme().canvas))
            .font_family(self.font.clone())
            .text_body()
            // A phone on its side is lower than the form.
            .child(
                scroll_area("sign-in-page".to_owned())
                    .pb(px(0.0))
                    .child(content),
            )
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|shell, _: &SubmitConnection, window, cx| {
                shell.submit_sign_in(window, cx);
            }));
        Some(page.into_any_element())
    }

    /// The other way to sign in, when the Hub offers it, and why it did not work.
    fn single_sign_on_button(&self, ui: &Ui, cx: &Context<Self>) -> Option<Div> {
        let form = &ui.state.connect_form;
        let button = self.web.provider.as_deref().map(|name| {
            let label = match name {
                // The name that a provider has until somebody gives it another one.
                "" | "Single sign-on" => "Use single sign-on".to_owned(),
                name => format!("Sign in with {name}"),
            };
            let button = secondary_button("sign-in-sso", label);
            if form.connecting {
                button.opacity(0.6)
            } else {
                button.on_click(on_click(cx, |shell, window, cx| {
                    shell.start_single_sign_on(window, cx);
                }))
            }
        });
        let error = form.error.as_ref();
        let has_error = error.is_some_and(|error| error.field == ConnectField::Way);
        let content =
            (button.is_some() || has_error).then(|| div().flex().flex_col().children(button))?;
        Some(field(ui, ConnectField::Way, content))
    }

    fn setup_fields(&self, ui: &Ui) -> Vec<Div> {
        let token = field(
            ui,
            ConnectField::Token,
            field_label("Hub API token", ui.inputs.api_token.clone()),
        )
        .child(hint("LABTETHER_API_TOKEN in the .env file of the Hub."));
        let again = field_label("Password again", self.web.password_again.clone());
        let mut all = vec![token];
        all.extend(fields(ui));
        all.push(again);
        all
    }
}

fn fields(ui: &Ui) -> Vec<Div> {
    let name = field_label("Name", ui.inputs.username.clone());
    let password = field_label("Password", ui.inputs.password.clone());
    vec![
        field(ui, ConnectField::Username, name),
        field(ui, ConnectField::Password, password),
    ]
}

/// The words of the button, and the words while it works.
const SIGN_IN: (&str, &str) = ("Sign in", "Signing in");

/// `other` is a second way to go on, under the button.
fn form(
    ui: &Ui,
    (title, lead): (&'static str, &'static str),
    fields: Vec<Div>,
    (send, sending): (&'static str, &'static str),
    other: Option<Div>,
    cx: &Context<DesktopShell>,
) -> Stateful<Div> {
    let button = if ui.state.connect_form.connecting {
        primary_button("sign-in", sending).opacity(0.6)
    } else {
        primary_button("sign-in", send).on_click(on_click(cx, |shell, window, cx| {
            shell.submit_sign_in(window, cx);
        }))
    };
    let buttons = div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .pt(px(4.0))
        .child(button)
        .children(other);
    sheet()
        .key_context(CONNECT_CONTEXT)
        .id("sign-in-form")
        .role(Role::Form)
        .aria_label(title)
        .w_full()
        .max_w(px(380.0))
        .p(px(24.0))
        .gap(px(16.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(div().text_head().child(title))
                .when(!lead.is_empty(), |head| {
                    head.child(div().text_meta().child(lead))
                }),
        )
        .children(fields)
        .child(buttons)
}
