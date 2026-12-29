//! Form state and validation for saving or removing a private Docker registry.

use labtether_client_core::container_spec::registry_server;
use labtether_client_core::docker_registries::NewDockerRegistry;

use super::form::{DockerField, DockerFormError, DockerRequest};

const MAX_NAME_CHARS: usize = 64;
const MAX_USERNAME_CHARS: usize = 128;
const MAX_PASSWORD_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryForm {
    /// ID of the registry being edited, or `None` when adding a new one.
    pub editing: Option<String>,
    /// Current name for the dialog title when editing.
    pub editing_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveRegistryForm {
    pub id: String,
    pub name: String,
    pub server: String,
}

pub(super) fn build_registry_request(
    form: &RegistryForm,
    text: impl Fn(DockerField) -> String,
) -> Result<DockerRequest, DockerFormError> {
    use DockerField as F;
    let name = text(F::RegistryName).trim().to_owned();
    if name.is_empty() {
        return Err(DockerFormError::at(
            F::RegistryName,
            "Give the Docker registry a name.",
        ));
    }
    if name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(DockerFormError::at(
            F::RegistryName,
            format!("The name can have at most {MAX_NAME_CHARS} characters, on one line."),
        ));
    }
    let server = registry_server(&text(F::RegistryServer))
        .map_err(|why| DockerFormError::at(F::RegistryServer, why))?;
    let username = text(F::RegistryUsername).trim().to_owned();
    if username.is_empty() {
        return Err(DockerFormError::at(
            F::RegistryUsername,
            "Enter a username for this registry.",
        ));
    }
    if username.chars().count() > MAX_USERNAME_CHARS || username.chars().any(char::is_control) {
        return Err(DockerFormError::at(
            F::RegistryUsername,
            format!("The username can have at most {MAX_USERNAME_CHARS} characters, on one line."),
        ));
    }
    let raw_password = text(F::RegistryPassword);
    let password = if raw_password.is_empty() {
        if form.editing.is_none() {
            return Err(DockerFormError::at(
                F::RegistryPassword,
                "Enter a password or access token.",
            ));
        }
        None
    } else if raw_password.trim().is_empty() {
        return Err(DockerFormError::at(
            F::RegistryPassword,
            "Enter a password or access token.",
        ));
    } else if raw_password.len() > MAX_PASSWORD_BYTES || raw_password.contains('\0') {
        return Err(DockerFormError::at(
            F::RegistryPassword,
            "The password or access token is too long or invalid.",
        ));
    } else {
        Some(raw_password)
    };
    Ok(DockerRequest::SaveRegistry {
        id: form.editing.clone(),
        registry: NewDockerRegistry {
            name,
            server,
            username,
            password,
        },
    })
}
