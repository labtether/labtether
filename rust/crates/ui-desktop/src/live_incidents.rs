//! Incidents, on the thread that talks to the Hub. They are only asked for while the Alerts
//! page shows them.

use std::time::Duration;

use labtether_client_core::ClientError;
use labtether_client_core::incidents::{
    INCIDENTS_PATH, IncidentDetails, IncidentList, IncidentRecord, incident_path,
};
use labtether_ui_state::HubFailure;
use labtether_ui_state::incidents::IncidentRequest;
use serde::de::DeserializeOwned;
use tokio::sync::mpsc;

use crate::live::{Hub, HubUpdate, REQUEST_TIMEOUT};
use crate::tasks::{
    AbortHandle, spawn,
    time::{self, timeout},
};

/// Which incidents are on screen: the list, and all about the chosen one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncidentLook {
    pub selected: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncidentCommand {
    /// Follows what is on screen, or stops with `None`.
    Look(Option<IncidentLook>),
    /// Asks for a change. The number comes back with the answer.
    Send(u64, Box<IncidentRequest>),
}

/// What the Hub answered to an [`IncidentCommand`]. The list and the details come only when
/// something in them changed.
#[derive(Debug)]
pub enum IncidentUpdate {
    List(Vec<IncidentRecord>),
    Details(Box<IncidentDetails>),
    /// The incident with this ID does not exist any more.
    Gone(String),
    NotAllowed,
    /// The Hub is there, but did not send the list.
    NotListed,
    Sent(u64, Result<Box<IncidentDetails>, HubFailure>),
}

impl IncidentCommand {
    /// The answer while the Hub cannot be asked.
    pub(crate) fn refused(self, failure: HubFailure) -> Option<IncidentUpdate> {
        match self {
            Self::Look(_) => None,
            Self::Send(number, _) => Some(IncidentUpdate::Sent(number, Err(failure))),
        }
    }
}

pub(crate) struct LiveIncidents {
    pause: Duration,
    looking: Option<AbortHandle>,
}

impl Drop for LiveIncidents {
    fn drop(&mut self) {
        self.stop();
    }
}

impl LiveIncidents {
    pub(crate) const fn new(pause: Duration) -> Self {
        Self {
            pause,
            looking: None,
        }
    }

    fn stop(&mut self) {
        if let Some(looking) = self.looking.take() {
            looking.abort();
        }
    }

    pub(crate) fn take(
        &mut self,
        command: IncidentCommand,
        hub: &Hub,
        updates: &mpsc::UnboundedSender<HubUpdate>,
    ) {
        let (hub, updates) = (hub.clone(), updates.clone());
        match command {
            IncidentCommand::Look(look) => {
                self.stop();
                self.looking = look.map(|look| {
                    let follow = follow(look, self.pause, hub, updates);
                    spawn(follow).abort_handle()
                });
            }
            IncidentCommand::Send(number, request) => {
                spawn(async move {
                    let answer = ask(&hub, *request, &updates).await;
                    let update = IncidentUpdate::Sent(number, answer.map(Box::new));
                    let _ = updates.send(HubUpdate::Incidents(update));
                });
            }
        }
    }
}

/// Asks again and again until the task is stopped or the answer cannot change.
async fn follow(
    look: IncidentLook,
    pause: Duration,
    hub: Hub,
    updates: mpsc::UnboundedSender<HubUpdate>,
) {
    let mut list_tag = None;
    let mut selected = look.selected.and_then(|id| {
        let path = incident_path(&id).ok()?;
        Some((id, path, None))
    });
    loop {
        let update = match changed::<IncidentList>(&hub, INCIDENTS_PATH, &mut list_tag).await {
            Ok(list) => list.map(|list| IncidentUpdate::List(list.incidents)),
            Err(ClientError::HttpStatus { status: 403, .. }) => Some(IncidentUpdate::NotAllowed),
            // The pages say already that the Hub is gone, or that the sign-in has ended.
            Err(ClientError::Transport(_) | ClientError::Unauthorized) => None,
            Err(_) => Some(IncidentUpdate::NotListed),
        };
        let is_closed = matches!(update, Some(IncidentUpdate::NotAllowed));
        if let Some(update) = update
            && updates.send(HubUpdate::Incidents(update)).is_err()
        {
            return;
        }
        if is_closed {
            return;
        }
        if let Some((id, path, tag)) = &mut selected {
            let update = match changed::<IncidentDetails>(&hub, path, tag).await {
                Ok(details) => details.map(|new| IncidentUpdate::Details(Box::new(new))),
                Err(ClientError::HttpStatus { status: 404, .. }) => {
                    Some(IncidentUpdate::Gone(id.clone()))
                }
                Err(_) => None,
            };
            let is_gone = matches!(update, Some(IncidentUpdate::Gone(_)));
            if let Some(update) = update {
                let _ = updates.send(HubUpdate::Incidents(update));
            }
            if is_gone {
                selected = None;
            }
        }
        time::pause(pause).await;
    }
}

async fn changed<T: DeserializeOwned>(
    hub: &Hub,
    path: &str,
    tag: &mut Option<String>,
) -> Result<Option<T>, ClientError> {
    let answer = hub.client.read_if_changed(path, tag.as_deref());
    let answer = timeout(REQUEST_TIMEOUT, answer).await;
    let answer = answer.map_err(|_| ClientError::Transport("no answer in time".to_owned()))?;
    let Some((value, new_tag)) = answer? else {
        return Ok(None);
    };
    *tag = new_tag;
    Ok(Some(value))
}

async fn ask(
    hub: &Hub,
    request: IncidentRequest,
    updates: &mpsc::UnboundedSender<HubUpdate>,
) -> Result<IncidentDetails, HubFailure> {
    let client = &hub.client;
    let call = async {
        match &request {
            IncidentRequest::Open(new) => client.add_incident(new).await,
            IncidentRequest::Change { id, edit } => client.change_incident(id, edit).await,
            IncidentRequest::Note { id, text } => client.add_incident_note(id, text).await,
        }
    };
    let error = match timeout(REQUEST_TIMEOUT, call).await {
        Ok(Ok(details)) => return Ok(details),
        Ok(Err(error)) => error,
        Err(_) => return Err(HubFailure::NoAnswer),
    };
    let failure = hub.explain(&error).await;
    if failure == HubFailure::IncidentChanged
        && let IncidentRequest::Change { id, .. } = &request
        && let Ok(path) = incident_path(id)
        && let Ok(Some(newest)) = changed::<IncidentDetails>(hub, &path, &mut None).await
    {
        // The person sees what the other one saved before they try again.
        let newest = IncidentUpdate::Details(Box::new(newest));
        let _ = updates.send(HubUpdate::Incidents(newest));
    }
    Err(failure)
}
