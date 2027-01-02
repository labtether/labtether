//! The requests behind the buttons and forms about sign-ins.

use labtether_client_core::{ClientError, HubClient};
use labtether_ui_state::SignInAction;
use labtether_ui_state::forms::FormAnswer;
use labtether_ui_state::forms::account::AccountRequest;
use labtether_ui_state::forms::sign_in::{SignInAnswer, SignInRequest};

pub(crate) async fn send(client: &HubClient, action: &SignInAction) -> Result<(), ClientError> {
    match action {
        SignInAction::End(session) => client.end_session(&session.id).await,
        SignInAction::EndOthers(_) => client.end_other_sessions().await,
        SignInAction::EndAllOf(user) => client.end_user_sessions(&user.id).await,
        SignInAction::ResetTwoFactor(user) => client.reset_two_factor(&user.id).await,
    }
}

pub(crate) async fn submit(
    client: &HubClient,
    request: SignInRequest,
) -> Result<FormAnswer, ClientError> {
    let answer = match request {
        SignInRequest::SetUp(password) => {
            SignInAnswer::Setup(client.set_up_two_factor(&password).await?)
        }
        SignInRequest::TurnOn(code) => {
            SignInAnswer::RecoveryCodes(client.turn_on_two_factor(&code).await?)
        }
        SignInRequest::NewRecoveryCodes(code) => {
            SignInAnswer::RecoveryCodes(client.new_recovery_codes(&code).await?)
        }
        SignInRequest::TestSso(settings) => {
            SignInAnswer::SsoTest(client.test_sso_settings(&settings).await?)
        }
        SignInRequest::TurnOff { password, code } => {
            client.turn_off_two_factor(&password, &code).await?;
            return Ok(FormAnswer::Done);
        }
        SignInRequest::SaveSso(settings) => {
            client.save_sso_settings(&settings).await?;
            return Ok(FormAnswer::Done);
        }
    };
    Ok(FormAnswer::SignIn(answer))
}

pub(crate) async fn change_account(
    client: &HubClient,
    request: AccountRequest,
) -> Result<(), ClientError> {
    match request {
        AccountRequest::ChangePassword { current, new } => {
            client.change_password(&current, &new).await
        }
        AccountRequest::SetPassword { user, new } => client.set_user_password(&user.id, &new).await,
        AccountRequest::SetRole { user, role } => {
            client.set_user_role(&user.id, role.slug()).await.map(drop)
        }
    }
}
