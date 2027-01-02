//! What stands before the pages: signing in with a password, a code or single sign-on, and the
//! first account of a new Hub.
//!
//! The Hub answers a sign-in with a cookie that no page can read. The code of two-factor
//! sign-in and the proof of single sign-on go to the Hub once, and nothing of them stays here.

use std::time::Duration;

use gpui::{AppContext, Context, Entity, Task, Window};
use labtether_client_core::hub_calls::FirstAccount;
use labtether_client_core::people::SignIn;
use labtether_client_core::sso::WEB_REDIRECT_PATH;
use labtether_client_core::two_factor::SignInStep;
use labtether_client_core::{BeforeSignIn, CameBack, ClientError, HubClient, NoSignIn};
use labtether_ui_kit::TextInput;
use labtether_ui_state::forms::FormError;
use labtether_ui_state::{ConnectError, ConnectField, ConnectForm, ConnectionState, HubFailure};

use crate::live::REQUEST_TIMEOUT;
use crate::live_incidents::IncidentUpdate;
use crate::tasks::time::{sleep, timeout};
use crate::{DesktopShell, LiveHubConfig, address};

/// How long to wait before asking a Hub again that did not answer, such as one that restarts.
const RETRY_PAUSE: Duration = Duration::from_secs(3);
/// The Hub asks the provider before it answers.
const PROVIDER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the browser may take to show the page of the provider.
const LEAVING: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gate {
    /// Nothing stands before the pages.
    Open,
    /// The Hub has not said yet who is here.
    Asking { no_answer: bool },
    /// `ended` when the session of a person who was signed in is over.
    SignIn { ended: bool },
    /// The password was right, and the account has two-factor sign-in.
    Code,
    /// The Hub has no account yet.
    Setup,
}

const WRONG_PASSWORD: &str = "Wrong name or password.";
const NOT_ACCEPTED: &str = "The Hub did not accept this sign-in.";

/// What a person filled in.
enum Typed {
    SignIn(SignIn),
    Setup {
        token: String,
        account: FirstAccount,
    },
    Code {
        challenge: String,
        code: String,
    },
}

/// How far a sign-in got.
enum Step {
    /// This person is signed in.
    In(String),
    /// The challenge takes a code.
    CodeNeeded(String),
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
        if matches!(gate, Gate::SignIn { .. }) {
            self.web.challenge = None;
            self.ask_for_ways(cx);
        }
        let inputs = &self.inputs;
        // After a session ended, the name is still there.
        let first = if gate == Gate::Setup {
            &inputs.api_token
        } else if gate == Gate::Code {
            &inputs.code
        } else if inputs.username.read(cx).text().is_empty() {
            &inputs.username
        } else {
            &inputs.password
        };
        first.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Asks whether the Hub offers single sign-on. Without an answer there is no button for it.
    fn ask_for_ways(&mut self, cx: &mut Context<Self>) {
        let address = self.state.settings.hub_url.clone();
        self.web.asking_ways = cx.spawn(async move |shell, cx| {
            let ways = async { HubClient::in_browser(&address)?.sign_in_ways().await };
            let Ok(Ok(ways)) = timeout(REQUEST_TIMEOUT, ways).await else {
                return;
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.web.provider = ways.oidc.enabled.then_some(ways.oidc.display_name);
                cx.notify();
            });
        });
    }

    /// Goes to the page of the provider. The person comes back to the page that they asked for.
    pub(crate) fn start_single_sign_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.connect_form.connecting {
            return;
        }
        self.state.connect_form.error = None;
        self.state.connect_form.connecting = true;
        let page = address::path_of(&self.state);
        let hub_url = self.state.settings.hub_url.clone();
        self.web.asking = cx.spawn_in(window, async move |shell, cx| {
            let leave = async { HubClient::in_browser(&hub_url)?.leave_for_sso(&page).await };
            let error = match timeout(PROVIDER_TIMEOUT, leave).await {
                Ok(Ok(())) => {
                    sleep(LEAVING).await;
                    None
                }
                Ok(Err(error)) => {
                    let refused = refused(&error, NOT_ACCEPTED, &hub_url);
                    Some(at(ConnectField::Way, refused))
                }
                Err(_) => Some(at(ConnectField::Way, no_answer(&hub_url))),
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.state.connect_form.connecting = false;
                shell.state.connect_form.error = error;
                cx.notify();
            });
        });
        cx.notify();
    }

    /// The provider sent the person back to `address`, with a code or a refusal.
    pub(super) fn come_back(
        &mut self,
        address: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hub_url = self.state.settings.hub_url.clone();
        // The code works once, and it stays neither in the address nor in the history.
        if let Some(history) = web_sys::window().and_then(|window| window.history().ok()) {
            let nothing = wasm_bindgen::JsValue::NULL;
            let _ = history.replace_state_with_url(&nothing, "", Some(WEB_REDIRECT_PATH));
        }
        self.web.asking = cx.spawn_in(window, async move |shell, cx| {
            let back = async {
                let hub = HubClient::in_browser(&hub_url).ok()?;
                hub.come_back_from_sso(&address).await
            };
            let back = timeout(PROVIDER_TIMEOUT, back).await.ok().flatten();
            let _ = shell.update_in(cx, |shell, window, cx| {
                // The page takes the place of this address in the history.
                shell.web.path = None;
                let (page, why) = match back {
                    Some(CameBack {
                        result: Ok(who),
                        page,
                    }) => {
                        address::open(&mut shell.state, &page);
                        return shell.enter(who.username, window, cx);
                    }
                    Some(CameBack {
                        result: Err(why),
                        page,
                    }) => (page, why_not(&why, &hub_url)),
                    None => ("/".to_owned(), no_answer(&hub_url).message),
                };
                address::open(&mut shell.state, &page);
                shell.show_gate(Gate::SignIn { ended: false }, window, cx);
                let error = ConnectError::new(ConnectField::Way, why);
                shell.state.connect_form.fail(error);
            });
        });
    }

    /// From the code back to the name and password.
    pub(crate) fn back_to_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.web.asking = Task::ready(());
        self.state.connect_form = ConnectForm::default();
        self.show_gate(Gate::SignIn { ended: false }, window, cx);
    }

    fn code_needed_here(&mut self, challenge: String, window: &mut Window, cx: &mut Context<Self>) {
        self.web.challenge = Some(challenge);
        self.state.connect_form = ConnectForm::default();
        for input in [&self.inputs.password, &self.inputs.code] {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
        self.show_gate(Gate::Code, window, cx);
    }

    /// Opens the pages for this person. Somebody else does not see what the last one had open.
    fn enter(&mut self, username: String, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.state.settings.username.as_ref();
        // A page that was just loaded has nothing but its address, which can name a device.
        let is_new_page = last.is_none() && !self.state.has_synced();
        if !is_new_page && last != Some(&username) {
            self.state.clear_hub_data();
            self.state.palette.close();
            self.state.dialog = None;
            self.form_inputs = None;
            self.terminals.close_all();
        }
        self.web.challenge = None;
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
            self.leave_screen(cx);
            self.close_player(window, cx);
            self.next_dialog = None;
            self.stop_waiting(cx);
            if !ended {
                self.state.dialog = None;
                self.form_inputs = None;
            } else if let Some(inputs) = &self.form_inputs {
                // The rest of the form waits for the same person.
                inputs.forget_secrets(cx);
            }
            let gate = Gate::SignIn { ended };
            self.web.gate = gate;
            cx.defer_in(window, move |shell, window, cx| {
                shell.show_gate(gate, window, cx);
            });
        }
        true
    }

    /// What was sent and has no answer yet can be sent again after the sign-in.
    fn stop_waiting(&mut self, cx: &mut Context<Self>) {
        let ended = "Your session ended. Send it again.";
        self.state.pending.clear();
        if let Some(form) = self.state.form_mut().filter(|form| form.sending) {
            form.fail(FormError::of_form(ended));
        }
        if let Some(number) = self.state.incidents.sent.as_ref().map(|sent| sent.0) {
            let ended = Err(HubFailure::Said(ended.to_owned()));
            self.incidents_answered(IncidentUpdate::Sent(number, ended), cx);
        }
        if let Some(form) = self.docker.sent.as_ref().map(|sent| sent.0) {
            self.docker_form_answered(form, Err(HubFailure::Said(ended.to_owned())), cx);
        }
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
                            Ok(Step::In(username)) => shell.enter(username, window, cx),
                            Ok(Step::CodeNeeded(challenge)) => {
                                shell.code_needed_here(challenge, window, cx);
                            }
                            Err(error) => {
                                // The challenge is too old, or took too many wrong codes.
                                let is_over = shell.web.gate == Gate::Code
                                    && error.field != ConnectField::Code;
                                if is_over {
                                    shell.show_gate(Gate::SignIn { ended: false }, window, cx);
                                }
                                shell.state.connect_form.fail(error);
                            }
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
        if self.web.gate == Gate::Code {
            let code = text(&inputs.code).trim().to_owned();
            let code = filled(code, ConnectField::Code, "Enter a code.")?;
            let challenge = self.web.challenge.clone().unwrap_or_default();
            return Ok(Typed::Code { challenge, code });
        }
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

async fn send(address: &str, typed: Typed) -> Result<Step, ConnectError> {
    let hub =
        HubClient::in_browser(address).map_err(|error| refused(&error, WRONG_PASSWORD, address))?;
    let who = match typed {
        Typed::SignIn(who) => who,
        Typed::Code { challenge, code } => {
            return send_code(&hub, address, &challenge, &code).await;
        }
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
    match timeout(REQUEST_TIMEOUT, hub.sign_in(&who)).await {
        Ok(Ok(SignInStep::Done(who))) => Ok(Step::In(who.username)),
        Ok(Ok(SignInStep::CodeNeeded(needed))) => Ok(Step::CodeNeeded(needed.challenge_token)),
        Ok(Err(error)) => Err(refused(&error, WRONG_PASSWORD, address)),
        Err(_) => Err(no_answer(address)),
    }
}

/// An error at the code when another one can be sent, and at the password when not.
async fn send_code(
    hub: &HubClient,
    address: &str,
    challenge: &str,
    code: &str,
) -> Result<Step, ConnectError> {
    let error = match timeout(REQUEST_TIMEOUT, hub.sign_in_with_code(challenge, code)).await {
        Ok(Ok(who)) => return Ok(Step::In(who.username)),
        Ok(Err(error)) if error.hub_code().as_deref() == Some("start_again") => {
            return Err(refused(&error, WRONG_PASSWORD, address));
        }
        Ok(Err(error)) => refused(&error, NOT_ACCEPTED, address),
        Err(_) => no_answer(address),
    };
    Err(at(ConnectField::Code, error))
}

/// The same problem at another field.
fn at(field: ConnectField, error: ConnectError) -> ConnectError {
    ConnectError::new(field, error.message)
}

/// The words of the desktop app.
fn why_not(why: &NoSignIn, address: &str) -> String {
    match why {
        NoSignIn::Provider(why) if why == "access_denied" => {
            "The provider did not let you in.".to_owned()
        }
        NoSignIn::Provider(_) => "The provider ended the sign-in with an error.".to_owned(),
        NoSignIn::Unknown => "This answer belongs to another sign-in. Start again.".to_owned(),
        NoSignIn::Hub(error) => refused(error, NOT_ACCEPTED, address).message,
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
