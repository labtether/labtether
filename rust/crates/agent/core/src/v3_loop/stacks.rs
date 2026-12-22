//! Hands the Hub's requests about Compose stacks to the part of the agent that runs Compose.
//! A pull can take minutes, so each request has a thread of its own and the connection goes on.

use std::sync::Arc;
use std::time::Duration;

use labtether_protocol::{StackRefusal, StackReply, StackRequest};
use tokio::sync::mpsc;

use crate::ws_transport::AgentWsFrame;

/// How often the agent looks whether it can still run Compose.
const LOOK_EVERY: Duration = Duration::from_secs(60);
const WAITING_ANSWERS: usize = 16;

/// Runs Compose on this device. Every call may wait, so none is made from the connection.
pub trait V3StackService: Send + Sync + 'static {
    /// Looks whether Docker answers and Compose is installed.
    fn look(&self);

    /// What the last look found.
    fn is_available(&self) -> bool;

    /// Carries out one request to its end, even when the connection is lost meanwhile.
    fn answer(&self, request: StackRequest) -> StackReply;
}

/// Keeps [`V3StackService::is_available`] true to the device until the task is stopped.
pub async fn watch_stacks(service: Arc<dyn V3StackService>) {
    let mut turn = tokio::time::interval(LOOK_EVERY);
    turn.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        turn.tick().await;
        let service = Arc::clone(&service);
        if tokio::task::spawn_blocking(move || service.look())
            .await
            .is_err()
        {
            log::warn!("the agent could not look for Docker Compose");
        }
    }
}

/// The stacks of one connection.
pub(super) struct StackSession {
    service: Option<Arc<dyn V3StackService>>,
    answers: mpsc::Sender<AgentWsFrame>,
}

impl StackSession {
    pub(super) fn new(
        service: Option<Arc<dyn V3StackService>>,
    ) -> (Self, mpsc::Receiver<AgentWsFrame>) {
        let (answers, receiver) = mpsc::channel(WAITING_ANSWERS);
        (Self { service, answers }, receiver)
    }

    pub(super) fn handle(&self, request_id: String, request: StackRequest) {
        let answers = self.answers.clone();
        let service = self.service.clone();
        let work = move || {
            let reply = match service {
                Some(service) => service.answer(request),
                None => StackReply::Refused {
                    code: StackRefusal::Failed,
                    message: "This device does not offer stacks.".to_owned(),
                },
            };
            // Without a connection nobody waits; the next list shows how it ended.
            let _ = answers.blocking_send(AgentWsFrame::StackReply { request_id, reply });
        };
        let started = std::thread::Builder::new()
            .name("stack".to_owned())
            .spawn(work);
        if let Err(err) = started {
            log::error!("a stack request could not start: {err}");
        }
    }
}
