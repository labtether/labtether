//! What stands before the pages: signing in, and the first account of a new Hub.

use std::time::Duration;

use gpui::{AppContext, Context, Entity, Window};
use labtether_client_core::hub_calls::FirstAccount;
use labtether_client_core::people::SignIn;
use labtether_client_core::{BeforeSignIn, ClientError, HubClient};
use labtether_ui_kit::TextInput;
use labtether_ui_state::forms::FormError;
use labtether_ui_state::{ConnectError, ConnectField, ConnectionState, HubFailure};

use crate::live::REQUEST_TIMEOUT;
use crate::tasks::time::{sleep, timeout};
use crate::{DesktopShell, LiveHubConfig};

/// How long to wait before asking a Hub again that did not answer, such as one that restarts.
const RETRY_PAUSE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gate {
    /// Nothing stands before the pages.
    Open,
    /// The Hub has not said yet who is here.
    Asking { no_answer: bool },
    /// `ended` when the session of a person who was signed in is over.
    SignIn { ended: bool },
    /// The Hub has no account yet.
    Setup,
}

/// What a person filled in.
enum Typed {
    SignIn(SignIn),
    Setup {
        token: String,
        account: FirstAccount,
    },
}

pub(super) fn password_again(cx: &mut Context<DesktopShell>) -> Entity<TextInput> {
    cx.new(|cx| TextInput::new("password-again", "Password again", cx).masked())
}

impl DesktopShell {
    /// Asks the Hub whether the browser holds a session, until it answers.
    pub(super) fn ask_who_is_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.web.gate = Gate::Asking { no_answer: false };
        let address = self.state.settings.hub_url.clone();
        self.web.asking = cx.spawn_in(window, async move |shell, cx| {
            loop {
                let answer = async { HubClient::in_browser(&address)?.before_sign_in().await };
                let answer = timeout(REQUEST_TIMEOUT, answer).await;
                // Such as a Hub without HTTPS. Asking again gives the same answer.
                let refusal = match &answer {
                    Ok(Err(
                        error @ ClientError::HttpStatus {
                            status: 400 | 403, ..
                        },
                    )) => error.hub_sentence(),
                    _ => None,
                };
                let done = matches!(answer, Ok(Ok(_))) || refusal.is_some();
                let told = shell.update_in(cx, |shell, window, cx| {
                    match (answer, refusal) {
                        (Ok(Ok(here)), _) => shell.somebody_is_here(here, window, cx),
                        (_, Some(refusal)) => {
                            let error = ConnectError::new(ConnectField::Password, refusal);
                            shell.show_gate(Gate::SignIn { ended: false }, window, cx);
                            shell.state.connect_form.fail(error);
                        }
                        _ => shell.web.gate = Gate::Asking { no_answer: true },
                    }
                    cx.notify();
                });
                if done || told.is_err() {
                    return;
                }
                sleep(RETRY_PAUSE).await;
            }
        });
    }

    fn somebody_is_here(
        &mut self,
        here: BeforeSignIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match here.username {
            Some(username) => self.enter(username, window, cx),
            None if here.account_exists => {
                self.show_gate(Gate::SignIn { ended: false }, window, cx);
            }
            None => self.show_gate(Gate::Setup, window, cx),
        }
    }

    fn show_gate(&mut self, gate: Gate, window: &mut Window, cx: &mut Context<Self>) {
        self.web.gate = gate;
        let inputs = &self.inputs;
        // After a session ended, the name is still there.
        let first = if gate == Gate::Setup {
            &inputs.api_token
        } else if inputs.username.read(cx).text().is_empty() {
            &inputs.username
        } else {
            &inputs.password
        };
        first.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Opens the pages for this person. Somebody else does not see what the last one had open.
    fn enter(&mut self, username: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.settings.username.as_ref() != Some(&username) {
            self.state.clear_hub_data();
            self.state.palette.close();
            self.state.dialog = None;
            self.form_inputs = None;
        }
        self.cancel_connect(cx);
        self.web
            .password_again
            .update(cx, |input, cx| input.set_text("", cx));
        self.inputs
            .username
            .update(cx, |input, cx| input.set_text(username.clone(), cx));
        self.web.gate = Gate::Open;
        self.state.starting = false;
        let config = LiveHubConfig {
            hub_url: self.state.settings.hub_url.clone(),
            username: Some(username),
            ..LiveHubConfig::default()
        };
        self.connect_to(config, cx);
        window.focus(&self.focus, cx);
    }

    /// Whether the sign-in stands before the pages. Called with every frame, and shows it when
    /// the session ended or the person signed out.
    pub(crate) fn is_locked(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.web.gate == Gate::Open {
            let refused = ConnectionState::Offline(HubFailure::TokenRefused);
            let ended = self.state.connection == refused;
            if !ended && self.session.is_some() {
                return false;
            }
            // Nobody answers these any more.
            self.session = None;
            self.next_dialog = None;
            self.state.pending.clear();
            if let Some(form) = self.state.form_mut().filter(|form| form.sending) {
                form.fail(FormError::of_form("Your session ended. Send it again."));
            }
            if !ended {
                self.state.dialog = None;
                self.form_inputs = None;
            }
            let gate = Gate::SignIn { ended };
            self.web.gate = gate;
            cx.defer_in(window, move |shell, window, cx| {
                shell.show_gate(gate, window, cx);
            });
        }
        true
    }

    /// The button of the form, or Enter in one of its fields.
    pub(crate) fn submit_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.connect_form.connecting {
            return;
        }
        self.state.connect_form.error = None;
        match self.typed_sign_in(cx) {
            Err(error) => self.state.connect_form.fail(error),
            Ok(typed) => {
                self.state.connect_form.connecting = true;
                let address = self.state.settings.hub_url.clone();
                self.web.asking = cx.spawn_in(window, async move |shell, cx| {
                    let answer = send(&address, typed).await;
                    let _ = shell.update_in(cx, |shell, window, cx| {
                        match answer {
                            Ok(username) => shell.enter(username, window, cx),
                            Err(error) => shell.state.connect_form.fail(error),
                        }
                        cx.notify();
                    });
                });
            }
        }
        cx.notify();
    }

    fn typed_sign_in(&self, cx: &Context<Self>) -> Result<Typed, ConnectError> {
        let text = |input: &Entity<TextInput>| input.read(cx).text().to_owned();
        let filled = |text: String, field, missing: &str| match text.is_empty() {
            true => Err(ConnectError::new(field, missing)),
            false => Ok(text),
        };
        let inputs = &self.inputs;
        let is_setup = self.web.gate == Gate::Setup;
        let token = text(&inputs.api_token).trim().to_owned();
        if is_setup && token.is_empty() {
            let missing = "Enter the Hub API token.";
            return Err(ConnectError::new(ConnectField::Token, missing));
        }
        let username = text(&inputs.username).trim().to_owned();
        let username = filled(username, ConnectField::Username, "Enter your name.")?;
        let password = text(&inputs.password);
        let password = filled(password, ConnectField::Password, "Enter your password.")?;
        if !is_setup {
            return Ok(Typed::SignIn(SignIn { username, password }));
        }
        if password != text(&self.web.password_again) {
            let differ = "The passwords are not the same.";
            return Err(ConnectError::new(ConnectField::Password, differ));
        }
        let account = FirstAccount {
            display_name: username.clone(),
            username,
            password,
        };
        Ok(Typed::Setup { token, account })
    }
}

/// Returns the name of the person who is signed in now.
async fn send(address: &str, typed: Typed) -> Result<String, ConnectError> {
    let hub = HubClient::in_browser(address)
        .map_err(|error| refused(&error, "Wrong name or password.", address))?;
    let who = match typed {
        Typed::SignIn(who) => who,
        Typed::Setup { token, account } => {
            let hub = hub.with_token(token);
            let made = hub.create_first_account(&account);
            let not_accepted = "The Hub does not accept this API token.";
            match timeout(REQUEST_TIMEOUT, made).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    let mut error = refused(&error, not_accepted, address);
                    if error.message == not_accepted {
                        error.field = ConnectField::Token;
                    }
                    return Err(error);
                }
                Err(_) => return Err(no_answer(address)),
            }
            SignIn {
                username: account.username,
                password: account.password,
            }
        }
    };
    match timeout(REQUEST_TIMEOUT, hub.sign_in_here(&who)).await {
        Ok(Ok(username)) => Ok(username),
        Ok(Err(error)) => Err(refused(&error, "Wrong name or password.", address)),
        Err(_) => Err(no_answer(address)),
    }
}

fn no_answer(address: &str) -> ConnectError {
    ConnectError::new(
        ConnectField::Password,
        HubFailure::NoAnswer.message(address),
    )
}

fn refused(error: &ClientError, unauthorized: &str, address: &str) -> ConnectError {
    let message = match error {
        ClientError::Unauthorized => unauthorized.to_owned(),
        ClientError::Transport(_) => return no_answer(address),
        _ => error
            .hub_sentence()
            .unwrap_or_else(|| HubFailure::UnknownAnswer.message(address)),
    };
    ConnectError::new(ConnectField::Password, message)
}
