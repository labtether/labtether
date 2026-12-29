//! Registry forms and Compose/.env file pickers for the Containers page.

use gpui::{Context, Window};
use labtether_client_core::docker_registries::DockerRegistryRecord;
use labtether_ui_kit::TextInput;
use labtether_ui_state::ToastLevel;
use labtether_ui_state::docker::{DockerField, DockerForm, RegistryForm, RemoveRegistryForm};

use crate::DesktopShell;
use crate::file_dialogs::choose_text;

/// A larger file is not a Compose or `.env` file.
const MAX_FILE: u64 = 1024 * 1024;

pub(crate) fn new_registry_input(field: DockerField, cx: &mut Context<TextInput>) -> TextInput {
    use DockerField as F;
    match field {
        F::RegistryName => TextInput::new("docker-registry-name", "Name", cx)
            .placeholder("GitHub Container Registry"),
        F::RegistryServer => TextInput::new("docker-registry-server", "Registry server", cx)
            .placeholder("ghcr.io or index.docker.io")
            .mono(),
        F::RegistryUsername => {
            TextInput::new("docker-registry-username", "Username", cx).placeholder("demo-user")
        }
        F::RegistryPassword => TextInput::new("docker-registry-password", "Password or token", cx)
            .placeholder("Access token or password")
            .masked(),
        _ => TextInput::new("docker-field", "Field", cx),
    }
}

impl DesktopShell {
    pub(crate) fn toggle_docker_registries(&mut self, cx: &mut Context<Self>) {
        self.state.infra.show_container_hosts = false;
        let shown = &mut self.state.infra.docker.show_registries;
        *shown = !*shown;
        cx.notify();
    }

    pub(crate) fn add_docker_registry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_docker_form(DockerForm::Registry(RegistryForm::default()), window, cx);
    }

    pub(crate) fn edit_docker_registry(
        &mut self,
        registry: &DockerRegistryRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = RegistryForm {
            editing: Some(registry.id.clone()),
            editing_name: Some(registry.name.clone()),
        };
        self.open_docker_form(DockerForm::Registry(form), window, cx);
        for (field, value) in [
            (DockerField::RegistryName, registry.name.as_str()),
            (DockerField::RegistryServer, registry.server.as_str()),
            (DockerField::RegistryUsername, registry.username.as_str()),
        ] {
            if let Some(input) = self.docker.field(field) {
                input.update(cx, |input, cx| input.set_text(value, cx));
            }
        }
        if let Some(input) = self.docker.field(DockerField::RegistryPassword) {
            input.update(cx, |input, cx| {
                input.rename(
                    "Password or token",
                    "Leave blank to keep saved password",
                    cx,
                );
            });
        }
    }

    pub(crate) fn ask_to_remove_registry(
        &mut self,
        registry: &DockerRegistryRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = RemoveRegistryForm {
            id: registry.id.clone(),
            name: registry.name.clone(),
            server: registry.server.clone(),
        };
        self.open_docker_form(DockerForm::RemoveRegistry(form), window, cx);
    }

    pub(crate) fn fill_stack_env(&mut self, env: Option<String>, cx: &mut Context<Self>) {
        if let Some(input) = self.docker.field(DockerField::StackEnv) {
            input.update(cx, |input, cx| input.set_text(env.unwrap_or_default(), cx));
            self.docker_field_changed(DockerField::StackEnv, cx);
        }
    }

    pub(crate) fn clear_env_file(&mut self, cx: &mut Context<Self>) {
        self.fill_stack_env(None, cx);
    }

    /// Takes the text of a Compose file on this computer.
    pub(crate) fn choose_compose_file(&mut self, cx: &mut Context<Self>) {
        self.pick_stack_file(DockerField::Compose, cx);
    }

    /// Takes the text of a `.env` file on this computer.
    pub(crate) fn choose_env_file(&mut self, cx: &mut Context<Self>) {
        self.pick_stack_file(DockerField::StackEnv, cx);
    }

    fn pick_stack_file(&mut self, field: DockerField, cx: &mut Context<Self>) {
        let Some(id) = self.docker_form().map(|open| open.id) else {
            return;
        };
        let chosen = choose_text(MAX_FILE, cx);
        cx.spawn(async move |shell, cx| {
            let Some(text) = chosen.await else {
                return;
            };
            let _ = shell.update(cx, |shell, cx| {
                if shell.docker_form_with(id).is_none() {
                    return;
                }
                match text {
                    Ok(text) => match field {
                        DockerField::Compose => shell.fill_compose(text, cx),
                        DockerField::StackEnv => shell.fill_stack_env(Some(text), cx),
                        _ => {}
                    },
                    Err(message) => shell.notify_person(ToastLevel::Error, message, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
