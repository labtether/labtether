//! The connection form: checks what was typed, tries the Hub, and saves it once it answers.

use gpui::{Context, Entity, PathPromptOptions, Window};
use labtether_client_core::people::SignIn;
use labtether_ui_kit::TextInput;
use labtether_ui_state::{
    ConnectError, ConnectField, ConnectForm, ConnectStep, Dialog, HubFailure, SignInWay,
    ToastLevel, complete_hub_address,
};

use crate::form_dialog::read_pem;
use crate::session::Candidate;
use crate::{DesktopShell, LiveHubConfig, SavedHub, SignInWith};

impl DesktopShell {
    /// Opens the form with the current Hub filled in.
    pub(crate) fn edit_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.state.settings.hub_url.clone();
        let username = self.state.settings.username.clone();
        let require_pq = self
            .session_config
            .as_ref()
            .is_none_or(|config| config.strict_pq);
        self.state.connect_form = ConnectForm {
            way: match (&username, self.state.settings.single_sign_on) {
                (Some(_), true) => SignInWay::SingleSignOn,
                (Some(_), false) => SignInWay::Password,
                (None, _) => SignInWay::ApiToken,
            },
            require_pq,
            show_certificate: !require_pq,
            ..Default::default()
        };
        self.clear_connect_fields(cx);
        self.inputs.username.update(cx, |input, cx| {
            input.set_text(username.unwrap_or_default(), cx);
        });
        self.open_dialog(Dialog::Connection, window, cx);
        self.inputs.hub_address.update(cx, |input, cx| {
            input.set_text(address, cx);
            input.focus(window, cx);
        });
    }

    /// The same form, ready for the password or the token of the Hub that is filled in.
    pub(crate) fn sign_in_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_connection(window, cx);
        let inputs = &self.inputs;
        let next = match self.state.connect_form.way {
            SignInWay::Password => &inputs.password,
            SignInWay::ApiToken => &inputs.api_token,
            // Nothing to type. Enter in the address sends the form.
            SignInWay::SingleSignOn => return,
        };
        next.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Nothing secret stays in a field that nobody sees.
    fn clear_connect_fields(&self, cx: &mut Context<Self>) {
        let inputs = &self.inputs;
        for input in [
            &inputs.api_token,
            &inputs.password,
            &inputs.code,
            &inputs.certificate,
        ] {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
    }

    pub(crate) fn set_sign_in_way(&mut self, way: SignInWay, cx: &mut Context<Self>) {
        self.state.connect_form.way = way;
        self.state.connect_form.error = None;
        cx.notify();
    }

    pub(crate) fn clear_connect_error(&mut self, field: ConnectField) {
        let form = &mut self.state.connect_form;
        if form.error.as_ref().is_some_and(|err| err.field == field) {
            form.error = None;
        }
    }

    pub(crate) fn toggle_certificate_step(&mut self, cx: &mut Context<Self>) {
        let form = &mut self.state.connect_form;
        form.show_certificate = !form.show_certificate;
        cx.notify();
    }

    pub(crate) fn set_require_pq(&mut self, require_pq: bool, cx: &mut Context<Self>) {
        self.state.connect_form.require_pq = require_pq;
        self.clear_connect_error(ConnectField::Certificate);
        cx.notify();
    }

    pub(crate) fn choose_certificate(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let _ = shell.update(cx, |shell, cx| {
                if let Some(path) = paths.first() {
                    let path = path.to_string_lossy().into_owned();
                    shell.inputs.certificate.update(cx, |input, cx| {
                        input.set_text(path, cx);
                    });
                    shell.clear_connect_error(ConnectField::Certificate);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The Connect button. The form stays open until the Hub has answered.
    pub(crate) fn submit_connection(&mut self, cx: &mut Context<Self>) {
        if self.state.connect_form.connecting {
            return;
        }
        if self.state.connect_form.step == ConnectStep::Code {
            return self.send_code(cx);
        }
        self.state.connect_form.error = None;
        if let Err(error) = self.try_connection(cx) {
            self.state.connect_form.fail(error);
        }
        cx.notify();
    }

    fn try_connection(&mut self, cx: &mut Context<Self>) -> Result<(), ConnectError> {
        let config = self.typed_config(cx)?;
        let session = self.start_session(config.clone(), cx);
        self.candidate = Some(Candidate { config, session });
        self.state.connect_form.connecting = true;
        Ok(())
    }

    fn typed_config(&self, cx: &Context<Self>) -> Result<LiveHubConfig, ConnectError> {
        let typed = |input: &Entity<TextInput>| input.read(cx).text().trim().to_owned();
        let strict_pq = self.state.connect_form.require_pq;
        let hub_url = complete_hub_address(&typed(&self.inputs.hub_address), strict_pq)
            .map_err(|reason| ConnectError::new(ConnectField::Address, reason))?;
        let current = self
            .session_config
            .as_ref()
            .filter(|config| config.hub_url == hub_url);
        let mut config = LiveHubConfig {
            hub_url,
            strict_pq,
            ..LiveHubConfig::default()
        };
        let way = self.state.connect_form.way;
        if way == SignInWay::SingleSignOn {
            config.single_sign_on = true;
            config.sign_in = Some(SignInWith::Browser);
        } else if way == SignInWay::Password {
            let username = typed(&self.inputs.username);
            if username.is_empty() {
                let message = "Enter your name.";
                return Err(ConnectError::new(ConnectField::Username, message));
            }
            let password = self.inputs.password.read(cx).text().to_owned();
            // Without a password the session goes on, so that the rest can be changed.
            let same = current.filter(|config| {
                config.username.as_ref() == Some(&username) && !config.single_sign_on
            });
            let session = same.and_then(|config| config.api_token.clone());
            match (password.is_empty(), session) {
                (true, Some(token)) => {
                    config.api_token = Some(token);
                    config.username = Some(username);
                }
                (true, None) => {
                    let message = "Enter your password.";
                    return Err(ConnectError::new(ConnectField::Password, message));
                }
                (false, _) => {
                    config.sign_in = Some(SignInWith::Password(SignIn { username, password }));
                }
            }
        } else {
            let saved = current.filter(|config| config.username.is_none());
            config.api_token = Some(typed(&self.inputs.api_token))
                .filter(|token| !token.is_empty())
                .or_else(|| saved?.api_token.clone());
            let problem = match &config.api_token {
                None => Some("Enter the API token."),
                Some(token) if token.contains(|c: char| c.is_whitespace() || c.is_control()) => {
                    Some("An API token has no spaces.")
                }
                Some(_) => None,
            };
            if let Some(message) = problem {
                return Err(ConnectError::new(ConnectField::Token, message));
            }
        }
        config.ca_pem = match typed(&self.inputs.certificate).as_str() {
            "" => current.and_then(|config| config.ca_pem.clone()),
            certificate => Some(read_certificate(certificate)?),
        };
        Ok(config)
    }

    pub(crate) fn cancel_connect(&mut self, cx: &mut Context<Self>) {
        self.candidate = None;
        self.state.connect_form = ConnectForm::default();
        self.clear_connect_fields(cx);
    }

    pub(crate) fn candidate_refused(&mut self, failure: HubFailure) {
        if let Some(candidate) = self.candidate.take() {
            let mut error = ConnectError::from_failure(&failure, &candidate.config.hub_url);
            if matches!(failure, HubFailure::Said(_)) {
                error.field = match self.state.connect_form.way {
                    // Such as "Too many attempts. Try again in 5 minutes."
                    SignInWay::Password => ConnectField::Password,
                    SignInWay::SingleSignOn => ConnectField::Way,
                    SignInWay::ApiToken => error.field,
                };
            }
            self.state.connect_form.fail(error);
        }
    }

    /// The new Hub answered: it replaces the current one, and is saved.
    pub(crate) fn candidate_accepted(&mut self, cx: &mut Context<Self>) {
        let Some(Candidate { config, session }) = self.candidate.take() else {
            return;
        };
        self.terminals.close_all();
        self.state.clear_hub_data();
        self.leave_screen(cx);
        self.save_hub(&config, cx);
        self.state.settings.from_environment &= self.state.settings.hub_url == config.hub_url;
        self.show_config(&config);
        self.session = Some(session);
        self.session_config = Some(config);
        self.cancel_connect(cx);
        if self.state.dialog == Some(Dialog::Connection) {
            self.state.dialog = None;
        }
    }

    /// Remembers the Hub for the next start, unless it comes from the environment then, too.
    pub(crate) fn save_hub(&self, config: &LiveHubConfig, cx: &mut Context<Self>) {
        let settings = &self.state.settings;
        if settings.from_environment && settings.hub_url == config.hub_url {
            return;
        }
        let Some(store) = self.store.clone() else {
            return;
        };
        let hub = SavedHub {
            hub_url: config.hub_url.clone(),
            username: config.username.clone(),
            single_sign_on: config.single_sign_on,
            require_pq: config.strict_pq,
            ca_pem: config
                .ca_pem
                .as_ref()
                .map(|pem| String::from_utf8_lossy(pem).into_owned()),
        };
        let token = config.api_token.clone();
        cx.spawn(async move |shell, cx| {
            let message = match store.save(&hub, token.as_deref(), cx).await {
                Ok(true) => return,
                Ok(false) => "Could not save the sign-in. Sign in again at the next start.",
                Err(_) => "Could not save the Hub. Set it up again at the next start.",
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.notify_person(ToastLevel::Warning, message, cx);
            });
        })
        .detach();
    }

    /// Starts with the Hub from last time, once its token is out of the keychain.
    pub(crate) fn connect_to_saved_hub(
        &mut self,
        hub: SavedHub,
        api_token: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.store.clone() else {
            return;
        };
        cx.spawn(async move |shell, cx| {
            let mut username = hub.username;
            let api_token = match api_token {
                Some(token) => {
                    username = None;
                    Some(token)
                }
                None => store.load_token(&hub.hub_url, cx).await,
            };
            let config = LiveHubConfig {
                hub_url: hub.hub_url,
                api_token,
                single_sign_on: hub.single_sign_on && username.is_some(),
                username,
                ca_pem: hub.ca_pem.map(String::into_bytes),
                strict_pq: hub.require_pq,
                ..LiveHubConfig::default()
            };
            let _ = shell.update(cx, |shell, cx| shell.connect_to(config, cx));
        })
        .detach();
    }
}

/// Takes the certificate itself or the path of a file that holds it.
fn read_certificate(typed: &str) -> Result<Vec<u8>, ConnectError> {
    let unreadable = || {
        let message = "There is no readable certificate at this path.";
        ConnectError::new(ConnectField::Certificate, message)
    };
    read_pem(typed)
        .map(String::into_bytes)
        .ok_or_else(unreadable)
}
