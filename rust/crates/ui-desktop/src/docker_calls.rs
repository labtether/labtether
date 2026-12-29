//! The changes of the Containers page: what is sent, and what the answer means.

use labtether_client_core::containers::ContainerChange;
use labtether_client_core::stacks::StackAnswer;
use labtether_client_core::{ClientError, HubClient};
use labtether_ui_state::ToastLevel;
use labtether_ui_state::docker::{DockerAction, DockerRequest, DockerVerb, reason_in};

use crate::live::ActionAnswer;

/// What came back for a form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DockerAnswer {
    Done,
    Container(ContainerChange),
    Stack(StackAnswer),
}

pub(crate) async fn send(
    client: &HubClient,
    action: &DockerAction,
) -> Result<ActionAnswer, ClientError> {
    let (place, id) = (action.place.id.as_str(), action.target.id.as_str());
    let stack = match action.verb {
        DockerVerb::RemoveContainer => {
            client.remove_container(place, id).await?;
            return Ok(ActionAnswer::Done);
        }
        DockerVerb::RemoveImage => {
            client.remove_image(place, id).await?;
            return Ok(ActionAnswer::Done);
        }
        DockerVerb::UpdateContainer => {
            let change = client.update_container(place, id).await?;
            let level = match change.ok {
                None => ToastLevel::Info,
                Some(true) => ToastLevel::Success,
                Some(false) => ToastLevel::Error,
            };
            let message = match change.ok {
                None => format!("{} is being updated.", action.target),
                Some(_) => change.message,
            };
            return Ok(ActionAnswer::Told(level, message));
        }
        DockerVerb::StartStack => "start",
        DockerVerb::StopStack => "stop",
        DockerVerb::UpdateStack => "update",
    };
    let answer = client.stack_action(place, id, stack).await?;
    Ok(match answer.ok {
        Some(true) => ActionAnswer::Done,
        Some(false) => {
            let what = action.label().to_lowercase();
            let reason = reason_in(&answer.output);
            let message = format!("Could not {what} {}. {reason}", action.target);
            ActionAnswer::Told(ToastLevel::Error, message)
        }
        None => {
            let doing = match action.verb {
                DockerVerb::StartStack => "started",
                DockerVerb::StopStack => "stopped",
                _ => "updated",
            };
            let message = format!("{} is being {doing}.", action.target);
            ActionAnswer::Told(ToastLevel::Info, message)
        }
    })
}

pub(crate) async fn submit(
    client: &HubClient,
    request: DockerRequest,
) -> Result<DockerAnswer, ClientError> {
    let answer = match request {
        DockerRequest::CreateContainer { host, new } => {
            let change = client.create_container(&host.id, &new).await?;
            return Ok(DockerAnswer::Container(change));
        }
        DockerRequest::CheckStack { device, name, text } => {
            client.check_stack(&device.id, &name, &text).await?
        }
        DockerRequest::DeployStack { device, name, text } => {
            client.deploy_stack(&device.id, &name, &text).await?
        }
        DockerRequest::RemoveStack {
            device,
            name,
            volumes,
        } => client.remove_stack(&device.id, &name, volumes).await?,
        DockerRequest::SaveRegistry {
            id: None, registry, ..
        } => {
            client.add_docker_registry(&registry).await?;
            return Ok(DockerAnswer::Done);
        }
        DockerRequest::SaveRegistry {
            id: Some(id),
            registry,
        } => {
            client.update_docker_registry(&id, &registry).await?;
            return Ok(DockerAnswer::Done);
        }
        DockerRequest::RemoveRegistry { id, .. } => {
            client.remove_docker_registry(&id).await?;
            return Ok(DockerAnswer::Done);
        }
    };
    Ok(DockerAnswer::Stack(answer))
}
