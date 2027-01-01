//! The forms of the Containers page: a new container, the Compose file of a stack, and removing
//! a stack.

use labtether_client_core::container_spec::{
    RESTART_POLICIES, container_name, lines, port, stack_name, variable, volume, words,
};
use labtether_client_core::containers::NewContainer;
use labtether_client_core::docker_registries::NewDockerRegistry;
use labtether_client_core::stacks::StackText;

use super::registry::{RegistryForm, RemoveRegistryForm, build_registry_request};
use crate::hub_action::Target;

/// The Hub and the agent refuse more.
const MAX_STACK_TEXT: usize = 100 * 1024;
const MAX_STACK_ENV: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DockerField {
    Image,
    Name,
    Ports,
    Volumes,
    Environment,
    Command,
    Network,
    StackName,
    Compose,
    StackEnv,
    RegistryName,
    RegistryServer,
    RegistryUsername,
    RegistryPassword,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerFormError {
    pub field: Option<DockerField>,
    pub message: String,
}

impl DockerFormError {
    pub(super) fn at(field: DockerField, message: impl Into<String>) -> Self {
        Self {
            field: Some(field),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerForm {
    /// Hosts that can run it, with the chosen one.
    pub hosts: Vec<Target>,
    pub host: usize,
    /// Which one of [`RESTART_POLICIES`].
    pub restart: usize,
    /// Networks of the chosen host.
    pub networks: Vec<String>,
}

impl ContainerForm {
    pub fn new(hosts: Vec<Target>) -> Self {
        Self {
            hosts,
            host: 0,
            restart: 2,
            networks: Vec::new(),
        }
    }

    pub fn chosen_host(&self) -> Option<&Target> {
        self.hosts.get(self.host)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackForm {
    pub devices: Vec<Target>,
    pub device: usize,
    /// Name of the stack that is edited. `None` for a new one.
    pub saved: Option<String>,
    /// The text of a saved stack has not come yet.
    pub is_loading: bool,
    /// Which text of the saved stack is being changed.
    pub version: Option<String>,
    /// The stack got another text meanwhile, and the person knows it.
    pub is_overtaken: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveStackForm {
    pub device: Target,
    pub name: String,
    /// LabTether holds its Compose file, which goes, too.
    pub managed: bool,
    pub volumes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DockerForm {
    Container(ContainerForm),
    Stack(StackForm),
    RemoveStack(RemoveStackForm),
    Registry(RegistryForm),
    RemoveRegistry(RemoveRegistryForm),
}

/// What goes to the Hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DockerRequest {
    CreateContainer {
        host: Target,
        new: NewContainer,
    },
    CheckStack {
        device: Target,
        name: String,
        text: StackText,
    },
    DeployStack {
        device: Target,
        name: String,
        text: StackText,
    },
    RemoveStack {
        device: Target,
        name: String,
        volumes: bool,
    },
    SaveRegistry {
        id: Option<String>,
        registry: NewDockerRegistry,
    },
    RemoveRegistry {
        id: String,
        name: String,
    },
}

/// A form on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenDockerForm {
    pub id: u64,
    pub form: DockerForm,
    /// Sent, and not answered yet.
    pub sending: bool,
    pub error: Option<DockerFormError>,
    /// Good news that does not close the form.
    pub news: Option<&'static str>,
    /// What Compose wrote when it refused.
    pub output: Option<String>,
}

impl DockerForm {
    pub fn title(&self) -> String {
        match self {
            Self::Container(_) => "Run container".to_owned(),
            Self::Stack(StackForm { saved: None, .. }) => "Deploy stack".to_owned(),
            Self::Stack(StackForm {
                saved: Some(name), ..
            }) => format!("Edit {name}"),
            Self::RemoveStack(form) => format!("Remove {}?", form.name),
            Self::Registry(RegistryForm {
                editing_name: Some(name),
                ..
            }) => format!("Edit {name}"),
            Self::Registry(_) => "Add registry".to_owned(),
            Self::RemoveRegistry(form) => format!("Remove {}?", form.name),
        }
    }

    pub const fn submit_label(&self) -> &'static str {
        match self {
            Self::Container(_) => "Run",
            Self::Stack(StackForm {
                is_overtaken: true, ..
            }) => "Deploy anyway",
            Self::Stack(_) => "Deploy",
            Self::RemoveStack(_) | Self::RemoveRegistry(_) => "Remove",
            Self::Registry(RegistryForm {
                editing: Some(_), ..
            }) => "Save",
            Self::Registry(_) => "Add",
        }
    }

    pub fn fields(&self) -> &'static [DockerField] {
        use DockerField as F;
        match self {
            Self::Container(_) => &[
                F::Image,
                F::Name,
                F::Ports,
                F::Volumes,
                F::Environment,
                F::Command,
                F::Network,
            ],
            Self::Stack(StackForm { saved: None, .. }) => &[F::StackName, F::Compose, F::StackEnv],
            Self::Stack(_) => &[F::Compose, F::StackEnv],
            Self::Registry(_) => &[
                F::RegistryName,
                F::RegistryServer,
                F::RegistryUsername,
                F::RegistryPassword,
            ],
            Self::RemoveStack(_) | Self::RemoveRegistry(_) => &[],
        }
    }

    /// Checks what was typed, in the words of the field that is wrong.
    pub fn request(
        &self,
        text: impl Fn(DockerField) -> String,
    ) -> Result<DockerRequest, DockerFormError> {
        match self {
            Self::Container(form) => new_container(form, text),
            Self::Stack(form) => {
                let field = DockerField::StackName;
                let name = match &form.saved {
                    Some(name) => name.clone(),
                    None => text(field).trim().to_owned(),
                };
                stack_name(&name).map_err(|why| DockerFormError::at(field, why))?;
                let field = DockerField::Compose;
                let compose = text(field);
                if compose.trim().is_empty() {
                    return Err(DockerFormError::at(field, "The Compose file is empty."));
                }
                if compose.len() > MAX_STACK_TEXT {
                    let why = "The Compose file can have at most 100 KB.";
                    return Err(DockerFormError::at(field, why));
                }
                let env_text = text(DockerField::StackEnv);
                if env_text.len() > MAX_STACK_ENV {
                    let why = "The .env file can have at most 64 KB.";
                    return Err(DockerFormError::at(DockerField::StackEnv, why));
                }
                // Without the field, a stack keeps the `.env` that was cleared here.
                let has_env = form.saved.is_some() || !env_text.trim().is_empty();
                let device = form.devices.get(form.device).cloned();
                Ok(DockerRequest::DeployStack {
                    device: device.ok_or_else(|| nowhere(field))?,
                    name,
                    text: StackText {
                        text: compose,
                        env: has_env.then_some(env_text),
                        replace: form.saved.is_some(),
                        version: form.version.clone().filter(|_| !form.is_overtaken),
                    },
                })
            }
            Self::RemoveStack(form) => Ok(DockerRequest::RemoveStack {
                device: form.device.clone(),
                name: form.name.clone(),
                volumes: form.volumes,
            }),
            Self::Registry(form) => build_registry_request(form, text),
            Self::RemoveRegistry(form) => Ok(DockerRequest::RemoveRegistry {
                id: form.id.clone(),
                name: form.name.clone(),
            }),
        }
    }
}

fn nowhere(field: DockerField) -> DockerFormError {
    DockerFormError::at(field, "No host can run it.")
}

fn new_container(
    form: &ContainerForm,
    text: impl Fn(DockerField) -> String,
) -> Result<DockerRequest, DockerFormError> {
    use DockerField as F;
    let image = text(F::Image).trim().to_owned();
    if image.is_empty() || image.contains(char::is_whitespace) {
        let why = "Enter an image like nginx:1.29.";
        return Err(DockerFormError::at(F::Image, why));
    }
    let name = text(F::Name).trim().to_owned();
    container_name(&name).map_err(|why| DockerFormError::at(F::Name, why))?;
    let list = |field: F,
                check: fn(&str) -> Result<(), &'static str>|
     -> Result<Vec<String>, DockerFormError> {
        let lines = lines(&text(field));
        for line in &lines {
            let shown = line.split_once('=').map_or(line.as_str(), |(name, _)| name);
            check(line).map_err(|why| DockerFormError::at(field, format!("{shown}: {why}")))?;
        }
        Ok(lines)
    };
    let command = text(F::Command).trim().to_owned();
    words(&command).map_err(|why| DockerFormError::at(F::Command, why))?;
    let network = text(F::Network).trim().to_owned();
    if !network.is_empty() {
        container_name(&network).map_err(|why| DockerFormError::at(F::Network, why))?;
    }
    let new = NewContainer {
        ports: list(F::Ports, |line| port(line).map(drop))?,
        volumes: list(F::Volumes, |line| volume(line).map(drop))?,
        environment: list(F::Environment, |line| variable(line).map(drop))?,
        restart_policy: RESTART_POLICIES[form.restart].to_owned(),
        name,
        image,
        network,
        command,
    };
    let host = form.chosen_host().cloned();
    Ok(DockerRequest::CreateContainer {
        host: host.ok_or_else(|| nowhere(F::Image))?,
        new,
    })
}

impl DockerRequest {
    /// Said when the Hub did it.
    pub fn done_message(&self) -> String {
        match self {
            Self::CreateContainer { new, .. } => format!("Started {}.", new.name),
            Self::CheckStack { .. } => String::new(),
            Self::DeployStack { name, .. } => format!("Deployed {name}."),
            Self::RemoveStack { name, .. } => format!("Removed {name}."),
            Self::SaveRegistry {
                id: None, registry, ..
            } => format!("Added {}.", registry.name),
            Self::SaveRegistry {
                id: Some(_),
                registry,
                ..
            } => format!("Saved {}.", registry.name),
            Self::RemoveRegistry { name, .. } => format!("Removed {name}."),
        }
    }

    /// Said when the Hub did not wait for the end.
    pub fn busy_message(&self) -> String {
        match self {
            Self::CreateContainer { new, .. } => format!("{} is being created.", new.name),
            Self::CheckStack { .. } => String::new(),
            Self::DeployStack { name, .. } => format!("{name} is being deployed."),
            Self::RemoveStack { name, .. } => format!("{name} is being removed."),
            Self::SaveRegistry { registry, .. } => format!("Saving {}.", registry.name),
            Self::RemoveRegistry { name, .. } => format!("Removing {name}."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: an error in the form shows the value of a password, or a wrong line is sent.
    #[test]
    fn a_wrong_line_is_named_without_its_value() {
        let form = DockerForm::Container(ContainerForm::new(vec![Target::new("d1", "docker01")]));
        let with = |environment: &'static str, ports: &'static str| {
            form.request(|field| {
                let text = match field {
                    DockerField::Image => "nginx:1.29",
                    DockerField::Name => "web",
                    DockerField::Environment => environment,
                    DockerField::Ports => ports,
                    _ => "",
                };
                text.to_owned()
            })
        };
        let error = with("DB PASS=hunter2", "").expect_err("a space in the name");
        assert_eq!(error.field, Some(DockerField::Environment));
        assert!(error.message.starts_with("DB PASS: ") && !error.message.contains("hunter2"));
        let error = with("", "8080:80\n80").expect_err("no host port");
        assert!(error.message.starts_with("80: "), "{}", error.message);
        let Ok(DockerRequest::CreateContainer { new, .. }) = with("DB_PASS=a b", " 8080:80 \n")
        else {
            panic!("a good form is sent");
        };
        assert_eq!(new.restart_policy, "unless-stopped");
        assert_eq!((new.ports.len(), new.environment.len()), (1, 1));
    }
}
