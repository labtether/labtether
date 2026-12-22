//! Questions to an agent about its Compose stacks.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::time::Duration;

use labtether_protocol::{
    STACKS_CAPABILITY, StackReply, StackRequest, canonical_enrollment_asset_id,
};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout_at};

use super::agents::AgentSessionInfo;
use super::{AgentBroker, BrokerFrame};

/// Why no answer came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoStackAnswer {
    /// Nothing was sent.
    NotConnected,
    /// The agent does not run Compose now. Nothing was sent.
    NotOffered,
    /// The connection was lost before the answer came.
    Lost,
    /// It took too long.
    Late,
}

struct Waiting {
    session_id: u64,
    answer: oneshot::Sender<StackReply>,
}

/// Which sessions offer stacks, and who waits for which answer.
#[derive(Default)]
pub(super) struct StackQuestions {
    offered: HashSet<u64>,
    waiting: HashMap<String, Waiting>,
}

impl StackQuestions {
    /// Everybody who waits for this session learns that it is gone.
    pub(super) fn drop_session(&mut self, session_id: u64) {
        self.offered.remove(&session_id);
        self.waiting
            .retain(|_, waiting| waiting.session_id != session_id);
    }
}

/// Forgets a question when nobody waits for it any more.
struct Asked<'a> {
    broker: &'a AgentBroker,
    request_id: String,
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        let mut inner = self.broker.lock_inner();
        inner.stacks.waiting.remove(&self.request_id);
    }
}

impl AgentBroker {
    /// Notes with each heartbeat whether the agent can run Compose now. An agent that does not
    /// know the question would close the connection.
    pub(crate) fn note_stacks(&self, session: &AgentSessionInfo, capabilities: &[String]) {
        let offers = capabilities.iter().any(|word| word == STACKS_CAPABILITY);
        let mut inner = self.lock_inner();
        let current = inner.sessions.get(&session.asset_id);
        let is_current = current.is_some_and(|it| it.info.session_id == session.session_id);
        if offers && is_current {
            inner.stacks.offered.insert(session.session_id);
        } else {
            inner.stacks.offered.remove(&session.session_id);
        }
    }

    /// IDs of the connected devices that can run Compose now.
    pub fn stack_devices(&self) -> Vec<String> {
        let inner = self.lock_inner();
        let sessions = inner.sessions.values();
        sessions
            .filter(|session| inner.stacks.offered.contains(&session.info.session_id))
            .map(|session| session.info.asset_id.clone())
            .collect()
    }

    /// Asks a device and waits up to `limit` for its answer.
    pub async fn ask_stacks(
        &self,
        asset_id: &str,
        request: StackRequest,
        limit: Duration,
    ) -> Result<StackReply, NoStackAnswer> {
        let deadline = Instant::now() + limit;
        let asset_id = canonical_enrollment_asset_id(asset_id);
        let number = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let request_id = format!("stack-{number}");
        let (answer, received) = oneshot::channel();
        let outbound = {
            let mut inner = self.lock_inner();
            let session = inner.sessions.get(&asset_id);
            let session = session.ok_or(NoStackAnswer::NotConnected)?;
            let (session_id, outbound) = (session.info.session_id, session.outbound.clone());
            if !inner.stacks.offered.contains(&session_id) {
                return Err(NoStackAnswer::NotOffered);
            }
            let waiting = Waiting { session_id, answer };
            inner.stacks.waiting.insert(request_id.clone(), waiting);
            outbound
        };
        let _asked = Asked {
            broker: self,
            request_id: request_id.clone(),
        };
        let frame = BrokerFrame::StackRequest {
            request_id,
            request,
        };
        match timeout_at(deadline, outbound.send(frame)).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(NoStackAnswer::Lost),
            Err(_) => return Err(NoStackAnswer::Late),
        }
        // Holding the sender would keep the writer of a closed session alive.
        drop(outbound);
        match timeout_at(deadline, received).await {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(_)) => Err(NoStackAnswer::Lost),
            Err(_) => Err(NoStackAnswer::Late),
        }
    }

    /// Hands an answer to whoever asked. An answer from another session is dropped.
    pub(crate) fn stack_answer(&self, session_id: u64, request_id: &str, reply: StackReply) {
        let mut inner = self.lock_inner();
        let waiting = inner.stacks.waiting.get(request_id);
        if waiting.is_some_and(|waiting| waiting.session_id == session_id)
            && let Some(waiting) = inner.stacks.waiting.remove(request_id)
        {
            let _ = waiting.answer.send(reply);
        }
    }
}
