//! Signs a person in before the app uses the Hub: with a password and maybe a code, or in the
//! browser.

use labtether_client_core::people::{SignIn, SignedIn};
use labtether_client_core::two_factor::SignInStep;
use labtether_client_core::{ClientError, HubClient};
use labtether_ui_state::HubFailure;
use tokio::sync::mpsc;

#[cfg(not(target_family = "wasm"))]
use crate::browser_sign_in;
use crate::live::{Hub, HubCommand, HubUpdate, REQUEST_TIMEOUT};
use crate::services::Watch;
use crate::tasks::time::timeout;

/// What proves who the person is.
#[derive(Clone, PartialEq, Eq)]
pub enum SignInWith {
    Password(SignIn),
    /// Single sign-on, on a page of the provider.
    Browser,
}

/// The way to the person while the Hub wants to know more.
pub(crate) struct Talk<'a> {
    pub commands: &'a mut mpsc::UnboundedReceiver<HubCommand>,
    pub updates: &'a mpsc::UnboundedSender<HubUpdate>,
    pub watch: &'a mut Option<Watch>,
}

impl Talk<'_> {
    pub(crate) fn say(&self, update: HubUpdate) {
        // Without a listener the next `code` ends the sign-in.
        let _ = self.updates.send(update);
    }

    /// The code that the person typed. `None` when the app has no use for the Hub any more.
    async fn code(&mut self) -> Option<String> {
        loop {
            match self.commands.recv().await? {
                HubCommand::Code(code) => return Some(code),
                HubCommand::Watch(watch) => *self.watch = Some(watch),
                // No page has a button for a Hub without a sign-in.
                HubCommand::Refresh
                | HubCommand::Run(_)
                | HubCommand::Submit(..)
                | HubCommand::Incidents(_)
                | HubCommand::OpenTerminal(_)
                | HubCommand::Files(_)
                | HubCommand::Docker(_) => {}
            }
        }
    }
}

pub(crate) async fn sign_in(
    hub: &Hub,
    with: &SignInWith,
    talk: &mut Talk<'_>,
) -> Result<SignedIn, HubFailure> {
    match with {
        SignInWith::Password(who) => with_password(hub, who, talk).await,
        #[cfg(not(target_family = "wasm"))]
        SignInWith::Browser => browser_sign_in::sign_in(hub, talk).await,
        // There the page itself goes to the provider, see `web::sign_in`.
        #[cfg(target_family = "wasm")]
        SignInWith::Browser => Err(HubFailure::UnknownAnswer),
    }
}

async fn with_password(
    hub: &Hub,
    who: &SignIn,
    talk: &mut Talk<'_>,
) -> Result<SignedIn, HubFailure> {
    let step = match timeout(REQUEST_TIMEOUT, hub.client.sign_in(who)).await {
        Ok(Ok(step)) => step,
        Ok(Err(ClientError::Unauthorized)) => return Err(HubFailure::WrongPassword),
        Ok(Err(error)) => return Err(hub.explain(&error).await),
        Err(_) => return Err(HubFailure::NoAnswer),
    };
    let challenge = match step {
        SignInStep::Done(signed_in) => return Ok(signed_in),
        SignInStep::CodeNeeded(needed) => needed.challenge_token,
    };
    talk.say(HubUpdate::CodeNeeded);
    loop {
        let code = talk.code().await.ok_or(HubFailure::NoAnswer)?;
        let sent = hub.client.sign_in_with_code(&challenge, &code);
        let failure = match timeout(REQUEST_TIMEOUT, sent).await {
            Ok(Ok(signed_in)) => return Ok(signed_in),
            Ok(Err(error)) if error.hub_code().as_deref() == Some("start_again") => {
                return Err(hub.explain(&error).await);
            }
            Ok(Err(error)) => hub.explain(&error).await,
            Err(_) => HubFailure::NoAnswer,
        };
        talk.say(HubUpdate::CodeRefused(failure));
    }
}

/// Signs in the owner who was created a moment ago, so no code is needed.
pub(crate) async fn first_sign_in(
    client: &HubClient,
    who: &SignIn,
) -> Result<SignedIn, ClientError> {
    match client.sign_in(who).await? {
        SignInStep::Done(signed_in) => Ok(signed_in),
        SignInStep::CodeNeeded(_) => Err(ClientError::Unauthorized),
    }
}
