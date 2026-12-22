//! The requests behind the buttons and the forms.
//!
//! `Rights` in `ui-state` decides which controls a page shows. A result comes from here, and
//! only when the Hub has answered.

use labtether_client_core::hub_calls::Switchable;
use labtether_client_core::notifications::ChannelTest;
use labtether_client_core::people::SignIn;
use labtether_client_core::v3_mutations::PowerActionRequestDto;
use labtether_client_core::{ClientError, HubClient};
use labtether_ui_state::forms::{FormAnswer, FormRequest};
use labtether_ui_state::{ContainerAction, HubAction, PowerAction};

use crate::live::ActionAnswer;

/// Sends `action` and returns once the Hub has done it.
pub(crate) async fn send(
    client: &HubClient,
    action: &HubAction,
) -> Result<ActionAnswer, ClientError> {
    let id = action.target().id.as_str();
    match action {
        HubAction::AcknowledgeAlert(_) => client.ack_alert(id).await.map(drop)?,
        HubAction::Power(_, power) => {
            let request = PowerActionRequestDto {
                action: power_word(*power).to_owned(),
                reason: String::new(),
                mac_address: None,
                force: false,
            };
            client.trigger_power_action(id, &request).await.map(drop)?;
        }
        HubAction::Container {
            connector_id,
            action,
            ..
        } => client
            .docker_container_action(connector_id, id, container_word(*action))
            .await
            .map(drop)?,
        HubAction::RunAction(_) => {
            let run = client.run_saved_action(id).await?;
            return Ok(ActionAnswer::Run {
                status: run.status,
                steps: run.steps,
            });
        }
        HubAction::RunSchedule(_) => {
            let run = client.run_schedule(id).await?;
            return Ok(ActionAnswer::Run {
                status: run.status,
                steps: run.steps,
            });
        }
        HubAction::DeleteAction(_) => client.delete_action(id).await?,
        HubAction::DeleteLink(_) => client.delete_edge(id).await?,
        HubAction::DeleteGroup(_) => client.delete_group(id).await?,
        HubAction::EndGroupWindow { window_id, .. } => {
            client.end_group_maintenance(id, window_id).await?;
        }
        HubAction::EndSilence { silence_id, .. } => client.end_alert_silence(silence_id).await?,
        HubAction::SetWebhookEnabled(_, on) => {
            client.set_enabled(Switchable::Webhook, id, *on).await?;
        }
        HubAction::TestWebhook(_) => {
            let delivery = client.test_webhook(id).await?;
            return Ok(ActionAnswer::Delivery {
                ok: delivery.ok,
                error: delivery.error,
            });
        }
        HubAction::DeleteWebhook(_) => client.delete_webhook(id).await?,
        HubAction::SetChannelEnabled(_, on) => {
            client
                .set_enabled(Switchable::NotificationChannel, id, *on)
                .await?;
        }
        HubAction::TestChannel(_) => {
            let ChannelTest { ok, error } = client.test_channel(id).await?;
            return Ok(ActionAnswer::Delivery { ok, error });
        }
        HubAction::DeleteChannel(_) => client.delete_channel(id).await?,
        HubAction::SetScheduleEnabled(_, on) => {
            client.set_enabled(Switchable::Schedule, id, *on).await?;
        }
        HubAction::DeleteSchedule(_) => client.delete_schedule(id).await?,
        HubAction::SetUserEnabled(_, on) => client.set_enabled(Switchable::User, id, *on).await?,
        HubAction::RevokeApiKey(_) => client.delete_api_key(id).await?,
        HubAction::RevokeEnrollmentToken(_) => {
            client.revoke_enrollment_token(id).await.map(drop)?;
        }
        HubAction::RevokeDeviceAccess(_) => client.revoke_device_credential(id).await.map(drop)?,
        HubAction::TestDockerHost(_) => {
            return client
                .test_saved_docker_host(id)
                .await
                .map(ActionAnswer::HostTest);
        }
        HubAction::RemoveDockerHost(_) => client.remove_docker_host(id).await?,
        HubAction::SignOut(_) => client.sign_out().await?,
    }
    Ok(ActionAnswer::Done)
}

/// Sends a form and returns once the Hub has answered.
pub(crate) async fn submit(
    client: &HubClient,
    request: FormRequest,
) -> Result<FormAnswer, ClientError> {
    match request {
        FormRequest::CreateOwner(owner) => {
            client.create_first_account(&owner).await?;
            let who = SignIn {
                username: owner.username,
                password: owner.password,
            };
            return client.sign_in(&who).await.map(FormAnswer::SignedIn);
        }
        FormRequest::CreateEnrollmentToken(token) => {
            return client
                .create_enrollment_token(&token)
                .await
                .map(FormAnswer::EnrollmentToken);
        }
        FormRequest::CreateApiKey(key) => {
            return client.create_api_key(&key).await.map(FormAnswer::ApiKey);
        }
        FormRequest::TestDockerHost(host) => {
            return client
                .test_docker_host(&host)
                .await
                .map(FormAnswer::HostTest);
        }
        FormRequest::TestChannel { id, draft } => {
            let test = client.test_channel_draft(id.as_deref(), &draft).await;
            return test.map(FormAnswer::ChannelTest);
        }
        FormRequest::SaveChannel {
            id: Some(id),
            draft,
        } => {
            client.change_channel(&id, &draft).await.map(drop)?;
        }
        FormRequest::SaveChannel { id: None, draft } => {
            client.add_channel(&draft).await.map(drop)?;
        }
        FormRequest::AddUser(user) => client.create_user(&user).await.map(drop)?,
        FormRequest::AddDockerHost(host) => client.add_docker_host(&host).await.map(drop)?,
        FormRequest::AddGroup(group) => client.add_group(&group).await.map(drop)?,
        FormRequest::ChangeGroup { id, edit, .. } => {
            client.update_group(&id, &edit).await.map(drop)?;
        }
        FormRequest::SilenceDevice { silence, .. } => {
            client.create_alert_silence(&silence).await.map(drop)?;
        }
        FormRequest::OpenGroupWindow { group, window } => {
            client.open_group_window(&group.id, &window).await?;
        }
    }
    Ok(FormAnswer::Done)
}

const fn power_word(power: PowerAction) -> &'static str {
    match power {
        PowerAction::Restart => "reboot",
        PowerAction::ShutDown => "shutdown",
        PowerAction::Wake => "wake_on_lan",
    }
}

const fn container_word(action: ContainerAction) -> &'static str {
    match action {
        ContainerAction::Start => "start",
        ContainerAction::Stop => "stop",
        ContainerAction::Restart => "restart",
    }
}
