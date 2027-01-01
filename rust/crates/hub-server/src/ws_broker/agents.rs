//! Thread-safe live agent session registry and correlated command dispatcher.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use labtether_protocol::{CommandRequestData, CommandResultData, canonical_enrollment_asset_id};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::files::FileQuestions;
use super::stacks::StackQuestions;
use super::{BrokerError, BrokerFrame, HubEvent, RealtimeEventBus};

/// Snapshot of a connected agent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionInfo {
    pub asset_id: String,
    pub session_id: u64,
    pub platform: String,
    pub capabilities: Vec<String>,
}

/// Reply returned by an agent for a dispatched command.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReply {
    pub status: String,
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

/// How a command ended. Its output goes only to the caller that sent it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

impl From<CommandResultData> for CommandReply {
    fn from(value: CommandResultData) -> Self {
        Self {
            status: value.status,
            output: value.output,
            exit_code: value.exit_code,
        }
    }
}

pub(super) struct RegisteredSession {
    pub(super) info: AgentSessionInfo,
    pub(super) outbound: mpsc::Sender<BrokerFrame>,
}

struct PendingCommand {
    asset_id: String,
    session_id: u64,
    sender: oneshot::Sender<CommandReply>,
}

#[derive(Default)]
pub(super) struct BrokerInner {
    pub(super) sessions: BTreeMap<String, RegisteredSession>,
    pending: HashMap<String, PendingCommand>,
    pub(super) files: FileQuestions,
    pub(super) stacks: StackQuestions,
}

/// Registry of active agent WebSocket sessions with request/reply correlation.
pub struct AgentBroker {
    inner: Mutex<BrokerInner>,
    next_session_id: AtomicU64,
    pub(super) next_request_id: AtomicU64,
    events: Arc<RealtimeEventBus>,
}

impl Default for AgentBroker {
    fn default() -> Self {
        Self::new(Arc::new(RealtimeEventBus::default()))
    }
}

impl AgentBroker {
    /// Creates an empty broker that publishes session and command events to `events`.
    pub fn new(events: Arc<RealtimeEventBus>) -> Self {
        Self {
            inner: Mutex::new(BrokerInner::default()),
            next_session_id: AtomicU64::new(1),
            next_request_id: AtomicU64::new(1),
            events,
        }
    }

    /// Returns the shared real-time event bus attached to this broker.
    pub fn events(&self) -> &Arc<RealtimeEventBus> {
        &self.events
    }

    /// Registers an agent session, replacing any previous socket for the same canonical asset ID.
    ///
    /// Any pending commands bound to a replaced session are dropped so callers fail promptly
    /// with [`BrokerError::AgentDisconnected`] instead of waiting until timeout.
    pub fn register_session(
        &self,
        asset_id: impl Into<String>,
        platform: impl Into<String>,
        capabilities: Vec<String>,
        outbound: mpsc::Sender<BrokerFrame>,
    ) -> Result<AgentSessionInfo, BrokerError> {
        let canonical = canonical_enrollment_asset_id(&asset_id.into());
        if canonical.is_empty() {
            return Err(BrokerError::InvalidAsset);
        }
        let session_id = self.next_session_id.fetch_add(1, Ordering::Relaxed);
        let info = AgentSessionInfo {
            asset_id: canonical.clone(),
            session_id,
            platform: platform.into().trim().to_owned(),
            capabilities,
        };

        let replaced_id = {
            let mut guard = self.lock_inner();
            let replaced = guard.sessions.insert(
                canonical.clone(),
                RegisteredSession {
                    info: info.clone(),
                    outbound,
                },
            );
            if let Some(old) = replaced {
                drain_pending_for_session(&mut guard.pending, old.info.session_id);
                guard.files.drop_session(old.info.session_id);
                guard.stacks.drop_session(old.info.session_id);
                Some(old.info.asset_id)
            } else {
                None
            }
        };

        if let Some(old_asset_id) = replaced_id {
            self.events.publish(HubEvent::AgentDisconnected {
                asset_id: old_asset_id,
            });
        }
        self.events.publish(HubEvent::AgentConnected {
            asset_id: info.asset_id.clone(),
            platform: info.platform.clone(),
            capabilities: info.capabilities.clone(),
        });
        Ok(info)
    }

    /// Removes the active session for `asset_id` and fails any pending commands bound to it.
    pub fn unregister_session(&self, asset_id: &str) -> bool {
        self.unregister_inner(asset_id, None)
    }

    /// Removes `asset_id` only when its active session matches `session_id`.
    ///
    /// This prevents a slow disconnect from an earlier socket from removing a newer reconnection.
    pub fn unregister_session_if_match(&self, asset_id: &str, session_id: u64) -> bool {
        self.unregister_inner(asset_id, Some(session_id))
    }

    fn unregister_inner(&self, asset_id: &str, expected_session_id: Option<u64>) -> bool {
        let canonical = canonical_enrollment_asset_id(asset_id);
        if canonical.is_empty() {
            return false;
        }
        let removed = {
            let mut guard = self.lock_inner();
            let should_remove = guard.sessions.get(&canonical).is_some_and(|session| {
                expected_session_id.is_none_or(|id| session.info.session_id == id)
            });
            if !should_remove {
                return false;
            }
            let session = guard.sessions.remove(&canonical);
            if let Some(removed) = session {
                drain_pending_for_session(&mut guard.pending, removed.info.session_id);
                guard.files.drop_session(removed.info.session_id);
                guard.stacks.drop_session(removed.info.session_id);
                Some(removed.info.asset_id)
            } else {
                None
            }
        };
        if let Some(removed_asset_id) = removed {
            self.events.publish(HubEvent::AgentDisconnected {
                asset_id: removed_asset_id,
            });
            true
        } else {
            false
        }
    }

    /// Stops waiting for every command that has no answer yet. For a Hub that stops: a device
    /// ends its commands when the connection closes.
    pub fn give_up_commands(&self) {
        self.lock_inner().pending.clear();
    }

    /// Returns metadata for all currently connected agents, ordered by canonical asset ID.
    pub fn list_connected_agents(&self) -> Vec<AgentSessionInfo> {
        let guard = self.lock_inner();
        guard
            .sessions
            .values()
            .map(|session| session.info.clone())
            .collect()
    }

    /// Whether this is still the connection of its device.
    pub(crate) fn is_current(&self, session: &AgentSessionInfo) -> bool {
        let guard = self.lock_inner();
        let current = guard.sessions.get(&session.asset_id);
        current.is_some_and(|known| known.info.session_id == session.session_id)
    }

    /// The live connection of `asset_id` and its outbound queue. The queue is weak, so
    /// whoever keeps it never holds a connection that was replaced.
    pub fn connection(
        &self,
        asset_id: &str,
    ) -> Option<(AgentSessionInfo, mpsc::WeakSender<BrokerFrame>)> {
        let canonical = canonical_enrollment_asset_id(asset_id);
        let guard = self.lock_inner();
        let session = guard.sessions.get(&canonical)?;
        Some((session.info.clone(), session.outbound.downgrade()))
    }

    /// Queues a frame on an agent's bounded outbound channel without blocking.
    pub fn try_send_frame(&self, asset_id: &str, frame: BrokerFrame) -> Result<(), BrokerError> {
        let canonical = canonical_enrollment_asset_id(asset_id);
        if canonical.is_empty() {
            return Err(BrokerError::InvalidAsset);
        }
        let outbound = {
            let guard = self.lock_inner();
            guard
                .sessions
                .get(&canonical)
                .map(|session| session.outbound.clone())
                .ok_or_else(|| BrokerError::AgentNotConnected(canonical.clone()))?
        };
        outbound.try_send(frame).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => BrokerError::QueueFull,
            mpsc::error::TrySendError::Closed(_) => BrokerError::AgentDisconnected(canonical),
        })
    }

    /// Dispatches a command to `asset_id` and waits up to `timeout` for a correlated reply.
    ///
    /// Uses `command.command_id` as the correlation `request_id` when non-empty; otherwise
    /// generates a unique identifier and populates `command.command_id`.
    pub async fn dispatch_command(
        &self,
        asset_id: &str,
        mut command: CommandRequestData,
        timeout: Duration,
    ) -> Result<CommandReply, BrokerError> {
        if timeout.is_zero() {
            return Err(BrokerError::InvalidTimeout);
        }
        let canonical = canonical_enrollment_asset_id(asset_id);
        if canonical.is_empty() {
            return Err(BrokerError::InvalidAsset);
        }

        let request_id = if command.command_id.trim().is_empty() {
            let id = format!(
                "req-{}",
                self.next_request_id.fetch_add(1, Ordering::Relaxed)
            );
            command.command_id = id.clone();
            id
        } else {
            command.command_id.trim().to_owned()
        };

        let (tx, rx) = oneshot::channel();
        let (session_id, outbound) = {
            let mut guard = self.lock_inner();
            let session = guard
                .sessions
                .get(&canonical)
                .ok_or_else(|| BrokerError::AgentNotConnected(canonical.clone()))?;
            if guard.pending.contains_key(&request_id) {
                return Err(BrokerError::DuplicateRequest(request_id));
            }
            let session_id = session.info.session_id;
            let outbound = session.outbound.clone();
            guard.pending.insert(
                request_id.clone(),
                PendingCommand {
                    asset_id: canonical.clone(),
                    session_id,
                    sender: tx,
                },
            );
            (session_id, outbound)
        };

        let _guard = PendingGuard {
            broker: self,
            request_id: request_id.clone(),
            session_id,
        };

        let deadline = Instant::now() + timeout;
        let frame = BrokerFrame::Command {
            request_id: request_id.clone(),
            command,
        };

        match tokio::time::timeout_at(deadline, outbound.send(frame)).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(BrokerError::AgentDisconnected(canonical)),
            Err(_) => {
                return Err(BrokerError::CommandTimeout {
                    asset_id: canonical,
                    request_id,
                });
            }
        }

        match tokio::time::timeout_at(deadline, rx).await {
            Ok(Ok(reply)) => {
                self.events.publish(HubEvent::CommandCompleted {
                    asset_id: canonical,
                    request_id,
                    reply: CommandOutcome {
                        status: reply.status.clone(),
                        exit_code: reply.exit_code,
                    },
                });
                Ok(reply)
            }
            Ok(Err(_)) => Err(BrokerError::AgentDisconnected(canonical)),
            Err(_) => Err(BrokerError::CommandTimeout {
                asset_id: canonical,
                request_id,
            }),
        }
    }

    /// Delivers `reply` to the waiting caller for `request_id`.
    ///
    /// Returns `false` when no active waiter matches `request_id`.
    pub fn resolve_reply(&self, request_id: &str, reply: CommandReply) -> bool {
        self.resolve_reply_inner(request_id, None, reply)
    }

    /// Delivers `reply` only when `request_id` is bound to both `asset_id` and `session_id`.
    pub(crate) fn resolve_reply_for_session(
        &self,
        asset_id: &str,
        session_id: u64,
        request_id: &str,
        reply: CommandReply,
    ) -> bool {
        let canonical = canonical_enrollment_asset_id(asset_id);
        if canonical.is_empty() {
            return false;
        }
        self.resolve_reply_inner(request_id, Some((&canonical, session_id)), reply)
    }

    fn resolve_reply_inner(
        &self,
        request_id: &str,
        owner: Option<(&str, u64)>,
        reply: CommandReply,
    ) -> bool {
        let pending = {
            let mut guard = self.lock_inner();
            let matches = guard
                .pending
                .get(request_id)
                .is_some_and(|entry| match owner {
                    None => true,
                    Some((asset_id, session_id)) => {
                        entry.asset_id == asset_id && entry.session_id == session_id
                    }
                });
            if !matches {
                return false;
            }
            guard.pending.remove(request_id)
        };
        match pending {
            Some(entry) => entry.sender.send(reply).is_ok(),
            None => false,
        }
    }

    pub(super) fn lock_inner(&self) -> std::sync::MutexGuard<'_, BrokerInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn drain_pending_for_session(pending: &mut HashMap<String, PendingCommand>, session_id: u64) {
    pending.retain(|_, entry| entry.session_id != session_id);
}

struct PendingGuard<'a> {
    broker: &'a AgentBroker,
    request_id: String,
    session_id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.broker.lock_inner();
        let matches = guard
            .pending
            .get(&self.request_id)
            .is_some_and(|entry| entry.session_id == self.session_id);
        if matches {
            guard.pending.remove(&self.request_id);
        }
    }
}
