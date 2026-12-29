//! The forms of the Containers page: a new container, a Compose file, and removing a stack.

use gpui::{AppContext, Context, Window};
use labtether_client_core::containers::ContainerChange;
use labtether_client_core::stacks::{StackAnswer, StackRecord, StackText};
use labtether_ui_kit::{TextInput, TextInputEvent};
use labtether_ui_state::docker::{
    ContainerForm, ContainerKey, DockerField, DockerForm, DockerFormError, DockerRequest,
    OpenDockerForm, RemoveStackForm, StackForm, StackKey, StackWords,
};
use labtether_ui_state::{Dialog, HubFailure, Target, ToastLevel};

use crate::DesktopShell;
use crate::docker_calls::DockerAnswer;
use crate::docker_registry_form::new_registry_input;
use crate::live_docker::DockerCommand;

const CHECKED: &str = "Compose accepts this file.";
/// A small image that answers with its own name.
const SAMPLE: &str =
    "services:\n  web:\n    image: traefik/whoami:v1.11.0\n    ports:\n      - \"8080:80\"";

fn new_input(field: DockerField, cx: &mut Context<TextInput>) -> TextInput {
    use DockerField as F;
    if matches!(
        field,
        F::RegistryName | F::RegistryServer | F::RegistryUsername | F::RegistryPassword
    ) {
        return new_registry_input(field, cx);
    }
    let (id, label, placeholder) = match field {
        F::Image => ("docker-image", "Image", "nginx:1.29"),
        F::Name => ("docker-name", "Name", "web"),
        F::Ports => ("docker-ports", "Ports, host first", "8080:80"),
        F::Volumes => (
            "docker-volumes",
            "Volumes",
            "web-data:/data\n/srv/web:/web:ro",
        ),
        F::Environment => ("docker-environment", "Environment", "TZ=Europe/Berlin"),
        F::Command => ("docker-command", "Command", "From the image"),
        F::Network => ("docker-network", "Network", "bridge"),
        F::StackName => ("docker-stack-name", "Name", "web"),
        F::Compose => ("docker-compose", "Compose file", SAMPLE),
        F::StackEnv => ("docker-stack-env", ".env file", "DB_PASSWORD=change-me"),
        F::RegistryName | F::RegistryServer | F::RegistryUsername | F::RegistryPassword => {
            unreachable!()
        }
    };
    let input = TextInput::new(id, label, cx).placeholder(placeholder);
    match field {
        F::Ports | F::Volumes | F::Environment => input.lines(3),
        F::Compose => input.lines(11).numbered(),
        F::StackEnv => input.lines(4).mono(),
        _ => input,
    }
}

/// The label above a field, the same as the one for screen readers.
pub(crate) const fn field_name(field: DockerField) -> &'static str {
    match field {
        DockerField::Image => "Image",
        DockerField::Name | DockerField::StackName | DockerField::RegistryName => "Name",
        DockerField::Ports => "Ports",
        DockerField::Volumes => "Volumes",
        DockerField::Environment => "Environment",
        DockerField::Command => "Command",
        DockerField::Network => "Network",
        DockerField::Compose => "Compose file",
        DockerField::StackEnv => ".env file (optional)",
        DockerField::RegistryServer => "Registry server",
        DockerField::RegistryUsername => "Username",
        DockerField::RegistryPassword => "Password or token",
    }
}

impl DesktopShell {
    pub(crate) fn open_docker_form(
        &mut self,
        form: DockerForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.docker.next_number();
        let fields = form.fields();
        let open = OpenDockerForm {
            id,
            form,
            sending: false,
            error: None,
            news: None,
            output: None,
        };
        self.open_dialog(Dialog::Docker(Box::new(open)), window, cx);
        self.docker.close_form();
        for &field in fields {
            let input = cx.new(|cx| new_input(field, cx));
            let changed = cx.subscribe(&input, move |shell, _, event, cx| {
                let TextInputEvent::Changed = event;
                shell.docker_field_changed(field, cx);
            });
            self.docker.form_subscriptions.push(changed);
            self.docker.fields.push((field, input));
        }
        if let Some((_, first)) = self.docker.fields.first().cloned() {
            first.update(cx, |input, cx| input.focus(window, cx));
        } else {
            let submit = cx.focus_handle();
            window.focus(&submit, cx);
            self.docker.submit = Some(submit);
        }
    }

    pub(crate) fn docker_field_changed(&mut self, field: DockerField, cx: &mut Context<Self>) {
        if let Some(open) = self.docker_form() {
            open.news = None;
            if open
                .error
                .as_ref()
                .is_some_and(|it| it.field == Some(field))
            {
                open.error = None;
            }
        }
        cx.notify();
    }

    pub(crate) fn docker_form(&mut self) -> Option<&mut OpenDockerForm> {
        match &mut self.state.dialog {
            Some(Dialog::Docker(open)) => Some(open),
            _ => None,
        }
    }

    pub(crate) fn docker_form_with(&mut self, id: u64) -> Option<&mut OpenDockerForm> {
        self.docker_form().filter(|open| open.id == id)
    }

    pub(crate) fn run_container(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = ContainerForm::new(self.docker_places());
        if form.hosts.is_empty() {
            return;
        }
        self.open_docker_form(DockerForm::Container(form), window, cx);
        self.ask_for_networks();
    }

    fn ask_for_networks(&mut self) {
        let Some(open) = self.docker_form() else {
            return;
        };
        if let DockerForm::Container(form) = &mut open.form {
            form.networks.clear();
            let host = form.chosen_host().map(|host| host.id.clone());
            let form = open.id;
            if let Some(host) = host {
                self.send_docker(DockerCommand::Networks { form, host });
            }
        }
    }

    pub(crate) fn networks_answered(&mut self, id: u64, host: &str, names: Vec<String>) -> bool {
        let Some(open) = self.docker_form_with(id) else {
            return false;
        };
        let DockerForm::Container(form) = &mut open.form else {
            return false;
        };
        if form.chosen_host().is_none_or(|chosen| chosen.id != host) {
            return false;
        }
        form.networks = names;
        true
    }

    /// A choice in the open form.
    pub(crate) fn change_docker_form(
        &mut self,
        change: impl FnOnce(&mut DockerForm),
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.docker_form().filter(|open| !open.sending) else {
            return;
        };
        let host = |form: &DockerForm| match form {
            DockerForm::Container(form) => Some(form.host),
            _ => None,
        };
        let before = host(&open.form);
        change(&mut open.form);
        open.news = None;
        if host(&open.form) != before {
            self.ask_for_networks();
        }
        cx.notify();
    }

    pub(crate) fn choose_network(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(input) = self.docker.field(DockerField::Network) {
            input.update(cx, |input, cx| input.set_text(name, cx));
            self.docker_field_changed(DockerField::Network, cx);
        }
    }

    pub(crate) fn new_stack(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stacks = self.state.infra.docker.stacks.as_ref();
        let devices = stacks.and_then(|stacks| stacks.as_ref().ok());
        let devices: Vec<Target> = devices
            .iter()
            .flat_map(|list| &list.devices)
            .map(|device| Target::new(&*device.id, &*device.name))
            .collect();
        if devices.is_empty() {
            return;
        }
        let form = StackForm {
            devices,
            device: 0,
            saved: None,
            is_loading: false,
            version: None,
            is_overtaken: false,
        };
        self.open_docker_form(DockerForm::Stack(form), window, cx);
    }

    /// Opens the Compose file of a stack that was made with LabTether.
    pub(crate) fn edit_stack(
        &mut self,
        stack: &StackRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(device) = stack.device_id.as_deref() else {
            return;
        };
        let form = StackForm {
            devices: vec![Target::new(device, &*stack.host_name)],
            device: 0,
            saved: Some(stack.name.clone()),
            is_loading: true,
            version: None,
            is_overtaken: false,
        };
        self.open_docker_form(DockerForm::Stack(form), window, cx);
        self.ask_for_stack_text();
    }

    fn ask_for_stack_text(&mut self) {
        let Some(open) = self.docker_form() else {
            return;
        };
        let DockerForm::Stack(StackForm {
            devices,
            saved: Some(name),
            ..
        }) = &open.form
        else {
            return;
        };
        let Some(device) = devices.first() else {
            return;
        };
        let stack = StackKey {
            place: device.id.clone(),
            name: name.clone(),
        };
        let form = open.id;
        self.send_docker(DockerCommand::StackText { form, stack });
    }

    /// Puts the text that the stack has now in the place of what was typed.
    pub(crate) fn load_newer_text(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.docker_form().filter(|open| !open.sending) else {
            return;
        };
        if let DockerForm::Stack(form) = &mut open.form {
            form.is_loading = true;
            open.error = None;
            open.output = None;
            self.ask_for_stack_text();
            cx.notify();
        }
    }

    pub(crate) fn stack_text_answered(
        &mut self,
        id: u64,
        answer: Result<StackText, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(open) = self.docker_form_with(id) else {
            return false;
        };
        match answer {
            Ok(text) => {
                if let DockerForm::Stack(form) = &mut open.form {
                    form.is_loading = false;
                    form.is_overtaken = false;
                    form.version = text.version;
                }
                self.fill_compose(text.text, cx);
                self.fill_stack_env(text.env, cx);
            }
            // The form stays closed for changes: an empty text would replace the real one.
            Err(message) => {
                open.error = Some(DockerFormError {
                    field: None,
                    message,
                });
            }
        }
        true
    }

    pub(crate) fn fill_compose(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(input) = self.docker.field(DockerField::Compose) {
            input.update(cx, |input, cx| input.set_text(text, cx));
            self.docker_field_changed(DockerField::Compose, cx);
        }
    }

    pub(crate) fn ask_to_remove_stack(
        &mut self,
        stack: &StackRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(device) = stack.device_id.as_deref() else {
            return;
        };
        let form = RemoveStackForm {
            device: Target::new(device, &*stack.host_name),
            name: stack.name.clone(),
            managed: stack.managed,
            volumes: false,
        };
        self.open_docker_form(DockerForm::RemoveStack(form), window, cx);
    }

    /// The main button of the form, or Enter in one of its fields with one line.
    pub(crate) fn submit_docker_form(&mut self, cx: &mut Context<Self>) {
        self.send_docker_form(|request| request, cx);
    }

    /// Asks Compose whether it accepts the text, without changing anything.
    pub(crate) fn check_compose(&mut self, cx: &mut Context<Self>) {
        let check = |request| match request {
            DockerRequest::DeployStack { device, name, text } => {
                DockerRequest::CheckStack { device, name, text }
            }
            other => other,
        };
        self.send_docker_form(check, cx);
    }

    fn send_docker_form(
        &mut self,
        make: impl FnOnce(DockerRequest) -> DockerRequest,
        cx: &mut Context<Self>,
    ) {
        let typed = |field| {
            let input = self.docker.field(field);
            input.map_or_else(String::new, |input| input.read(cx).text().to_owned())
        };
        let Some(Dialog::Docker(open)) = &self.state.dialog else {
            return;
        };
        let loading = matches!(&open.form, DockerForm::Stack(form) if form.is_loading);
        if open.sending || loading {
            return;
        }
        let (id, request) = (open.id, open.form.request(typed).map(make));
        let error = match request {
            Ok(request) => {
                self.docker.sent = Some((id, request.clone()));
                let sent = self.send_docker(DockerCommand::Submit(id, request));
                (!sent).then(|| DockerFormError {
                    field: None,
                    message: "Not connected to a Hub.".to_owned(),
                })
            }
            Err(error) => Some(error),
        };
        if let Some(open) = self.docker_form() {
            open.sending = error.is_none();
            open.error = error;
            open.news = None;
            open.output = None;
        }
        cx.notify();
    }

    pub(crate) fn docker_form_answered(
        &mut self,
        id: u64,
        answer: Result<DockerAnswer, HubFailure>,
        cx: &mut Context<Self>,
    ) {
        let Some((_, request)) = self.docker.sent.take_if(|(sent, _)| *sent == id) else {
            return;
        };
        if let Err(HubFailure::RecordChanged) = answer
            && let Some(open) = self.docker_form_with(id)
            && let DockerForm::Stack(form) = &mut open.form
        {
            form.is_overtaken = true;
        }
        let answer = answer.map_err(|failure| match &failure {
            HubFailure::RecordChanged => "The Compose file has changed since you opened it.".into(),
            _ => self.reason(&failure),
        });
        let is_check = matches!(request, DockerRequest::CheckStack { .. });
        let (ok, message, output) = match answer {
            Err(reason) => (Some(false), reason, None),
            Ok(DockerAnswer::Done) => (Some(true), String::new(), None),
            Ok(DockerAnswer::Container(ContainerChange { ok, message, .. })) => (ok, message, None),
            Ok(DockerAnswer::Stack(StackAnswer { ok, output })) => {
                let what = if is_check { "accept" } else { "deploy" };
                let what = match request {
                    DockerRequest::RemoveStack { .. } => "remove",
                    _ => what,
                };
                (ok, format!("Compose did not {what} it."), Some(output))
            }
        };
        if ok == Some(false) || is_check {
            if let Some(open) = self.docker_form_with(id) {
                open.sending = false;
                if ok == Some(false) {
                    open.output = output.filter(|output| !output.trim().is_empty());
                    open.error = Some(DockerFormError {
                        field: None,
                        message,
                    });
                } else {
                    open.news = Some(CHECKED);
                }
            } else {
                self.notify_person(ToastLevel::Error, message, cx);
            }
            return;
        }
        if self.docker_form_with(id).is_some() {
            self.state.dialog = None;
            self.docker.close_form();
        }
        if ok.is_none() {
            self.follow_request(&request);
            self.notify_person(ToastLevel::Info, request.busy_message(), cx);
        } else {
            self.notify_person(ToastLevel::Success, request.done_message(), cx);
        }
        self.show_result_of(&request);
        self.refresh(cx);
    }

    fn follow_request(&mut self, request: &DockerRequest) {
        let docker = &mut self.state.infra.docker;
        let (device, name, verb) = match request {
            DockerRequest::CreateContainer { host, new } => {
                docker.followed.push(ContainerKey {
                    host: host.id.clone(),
                    name: new.name.clone(),
                });
                return;
            }
            DockerRequest::RemoveStack { device, name, .. } => (device, name, "remove"),
            DockerRequest::DeployStack { device, name, .. }
            | DockerRequest::CheckStack { device, name, .. } => (device, name, "deploy"),
            DockerRequest::SaveRegistry { .. } | DockerRequest::RemoveRegistry { .. } => return,
        };
        let key = StackKey {
            place: device.id.clone(),
            name: name.clone(),
        };
        let words = StackWords {
            done: request.done_message(),
            failed: format!("Could not {verb} {name}."),
        };
        docker.followed_stacks.insert(key, words);
    }

    /// Chooses the new container or stack, so its panel shows how it does.
    fn show_result_of(&mut self, request: &DockerRequest) {
        let docker = &mut self.state.infra.docker;
        match request {
            DockerRequest::CreateContainer { host, new } => docker.select(Some(ContainerKey {
                host: host.id.clone(),
                name: new.name.clone(),
            })),
            DockerRequest::DeployStack { device, name, .. } => {
                docker.select_stack(Some(StackKey {
                    place: device.id.clone(),
                    name: name.clone(),
                }));
            }
            DockerRequest::RemoveStack { .. } => docker.select_stack(None),
            DockerRequest::CheckStack { .. }
            | DockerRequest::SaveRegistry { .. }
            | DockerRequest::RemoveRegistry { .. } => {}
        }
    }
}
