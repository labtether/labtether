//! Broadcast bus for real-time desktop and mobile Hub subscribers.

use labtether_protocol::HeartbeatData;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::CommandOutcome;

/// Default bounded ring capacity for [`RealtimeEventBus`].
pub const DEFAULT_EVENT_BUS_CAPACITY: usize = 256;

/// Live state transition published to connected desktop and mobile subscribers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum HubEvent {
    AgentConnected {
        asset_id: String,
        platform: String,
        capabilities: Vec<String>,
    },
    AgentDisconnected {
        asset_id: String,
    },
    /// An admin removed the device from the Hub.
    DeviceRemoved {
        asset_id: String,
    },
    HeartbeatReceived {
        asset_id: String,
        heartbeat: HeartbeatData,
    },
    AlertChanged {
        asset_id: String,
        active: bool,
        acknowledged: bool,
        summary: String,
    },
    CommandCompleted {
        asset_id: String,
        request_id: String,
        reply: CommandOutcome,
    },
}

/// Thread-safe fan-out channel carrying [`HubEvent`] notifications.
#[derive(Debug, Clone)]
pub struct RealtimeEventBus {
    sender: broadcast::Sender<HubEvent>,
}

impl Default for RealtimeEventBus {
    fn default() -> Self {
        Self::new(DEFAULT_EVENT_BUS_CAPACITY)
    }
}

impl RealtimeEventBus {
    /// Creates a new event bus with at least one buffered slot.
    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity.max(1));
        Self { sender }
    }

    /// Returns a reference to the underlying broadcast sender.
    pub fn sender(&self) -> &broadcast::Sender<HubEvent> {
        &self.sender
    }

    /// Subscribes a new desktop or mobile receiver.
    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.sender.subscribe()
    }

    /// Broadcasts `event` to active subscribers and returns how many received it.
    pub fn publish(&self, event: HubEvent) -> usize {
        self.sender.send(event).unwrap_or(0)
    }
}
