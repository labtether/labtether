//! The connection form: checks what was typed, tries the Hub, and saves it once it answers.

use gpui::{Context, Entity, PathPromptOptions, Window};
use labtether_ui_kit::TextInput;
use labtether_ui_state::{
    ConnectError, ConnectField, ConnectForm, Dialog, HubFailure, ToastLevel,
    certificates_from_text, complete_hub_address,
};

use crate::live::DEFAULT_POLL_INTERVAL;
use crate::session::Candidate;
use crate::{DesktopShell, LiveHubConfig, SavedHub};

impl DesktopShell {
    /// Opens the form with the current Hub filled in.
    pub(crate) fn edit_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.state.settings.hub_url.clone();
        let require_pq = self
            .session_config
            .as_ref()
            .is_none_or(|config| config.strict_pq);
        self.state.connect_form = ConnectForm {
            require_pq,
            show_certificate: !require_pq,
            ..Default::default()
        };
        let clear = [&self.inputs.api_token, &self.inputs.certificate];
        for input in clear {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
        self.open_dialog(Dialog::Connection, window, cx);
        self.inputs.hub_address.update(cx, |input, cx| {
            input.set_text(address, cx);
            input.focus(window, cx);
        });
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
        let api_token = Some(typed(&self.inputs.api_token))
            .filter(|token| !token.is_empty())
            .or_else(|| current?.api_token.clone())
            .ok_or_else(|| ConnectError::new(ConnectField::Token, "Enter the API token."))?;
        if api_token
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(ConnectError::new(
                ConnectField::Token,
                "An API token has no spaces.",
            ));
        }
        let ca_pem = match typed(&self.inputs.certificate).as_str() {
            "" => current.and_then(|config| config.ca_pem.clone()),
            certificate => Some(read_certificate(certificate)?),
        };
        Ok(LiveHubConfig {
            hub_url,
            api_token: Some(api_token),
            ca_pem,
            strict_pq,
            poll_interval: DEFAULT_POLL_INTERVAL,
        })
    }

    pub(crate) fn cancel_connect(&mut self, cx: &mut Context<Self>) {
        self.candidate = None;
        self.state.connect_form = ConnectForm::default();
        for input in [&self.inputs.api_token, &self.inputs.certificate] {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
    }

    pub(crate) fn candidate_refused(&mut self, failure: HubFailure) {
        if let Some(candidate) = self.candidate.take() {
            let error = ConnectError::from_failure(failure, &candidate.config.hub_url);
            self.state.connect_form.fail(error);
        }
    }

    /// The new Hub answered: it replaces the current one, and is saved.
    pub(crate) fn candidate_accepted(&mut self, cx: &mut Context<Self>) {
        let Some(Candidate { config, session }) = self.candidate.take() else {
            return;
        };
        self.state.clear_hub_data();
        self.state
            .configure_settings(config.hub_url.clone(), config.api_token.is_some());
        self.session = Some(session);
        self.save_hub(&config, cx);
        self.session_config = Some(config);
        self.cancel_connect(cx);
        if self.state.dialog == Some(Dialog::Connection) {
            self.state.dialog = None;
        }
    }

    fn save_hub(&self, config: &LiveHubConfig, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let hub = SavedHub {
            hub_url: config.hub_url.clone(),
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
                Ok(false) => "Could not save the API token. Enter it again at the next start.",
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
            let api_token = match api_token {
                Some(token) => Some(token),
                None => store.load_token(&hub.hub_url, cx).await,
            };
            let config = LiveHubConfig {
                hub_url: hub.hub_url,
                api_token,
                ca_pem: hub.ca_pem.map(String::into_bytes),
                strict_pq: hub.require_pq,
                poll_interval: DEFAULT_POLL_INTERVAL,
            };
            let _ = shell.update(cx, |shell, cx| shell.connect_to(config, cx));
        })
        .detach();
    }
}

/// Takes the certificate itself or the path of a file that holds it.
fn read_certificate(typed: &str) -> Result<Vec<u8>, ConnectError> {
    if let Some(pem) = certificates_from_text(typed) {
        return Ok(pem.into_bytes());
    }
    let unreadable =
        || ConnectError::new(ConnectField::Certificate, format!("Cannot read {typed}."));
    let content = std::fs::read_to_string(typed).map_err(|_| unreadable())?;
    Ok(content.into_bytes())
}
