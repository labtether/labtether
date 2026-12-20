//! What the features crate hands the connection: the request handlers to
//! run off the read loop, the producers that send on their own (see
//! [`crate::producers`]), and what the heartbeat tells the Hub about them.
//! `core` knows no feature; the binary builds a [`Features`] and passes it
//! to [`crate::Agent::start_with`].
//!
//! A handler is written against typed payloads with
//! [`Features::on_request`]: the request is decoded, the handler returns the
//! reply payload, and the reply goes out with the request's ID. No handler
//! builds a message by hand. As in Go, a request that does not decode is
//! logged and gets no reply.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use labtether_agent_config::Secret;
use labtether_protocol::{
    ConnectorInfo, MSG_ALERT_NOTIFY, MSG_CONFIG_UPDATE, MSG_ENROLLMENT_APPROVED,
    MSG_ENROLLMENT_CHALLENGE, MSG_ENROLLMENT_REJECTED, MSG_PING, Message,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::intervals::IntervalControl;
use crate::offers::{
    EDITION_KEY, EDITION_MONITORING, MODE_EXPLICIT, MODE_KEY, Offer, is_no_request_token,
    is_reserved_key, request_offer,
};
use crate::outbox::ReplySink;
use crate::producers::{HubSender, Producer, Stop};

/// A handler run on a worker thread: the request in, the reply (if any) out.
pub type Work = Arc<dyn Fn(&Message) -> Option<Message> + Send + Sync>;

/// Per-request connection context passed to handlers registered with
/// [`Features::on_message_with_context`] and [`Features::on_stream_message`],
/// as well as [`Features::on_connect`] hooks.
#[derive(Debug, Clone, Default)]
pub struct RequestContext {
    pub asset_id: String,
    pub token: Option<Secret>,
    pub fingerprint: String,
    pub intervals: Option<Arc<IntervalControl>>,
}

/// A handler run on a worker thread that also receives [`RequestContext`].
pub type ContextWork = Arc<dyn Fn(&Message, &RequestContext) -> Option<Message> + Send + Sync>;

/// A handler that emits zero, one, or many replies through [`ReplySink`].
pub type StreamWork = Arc<dyn Fn(&Message, &RequestContext, &dyn ReplySink) + Send + Sync>;

/// Called on the read loop before an ordered message is queued. Returns
/// `false` when the message was rejected or dropped and should not be queued.
pub type OrderedFilter = Arc<dyn Fn(&Message, &dyn ReplySink) -> bool + Send + Sync>;

/// Called on the read loop when an ordered handler's bounded queue stays full
/// past its wait deadline (for example Go's `fileWriteQueue` timeout failure).
pub type OrderedOverflow = Arc<dyn Fn(&Message, &dyn ReplySink) + Send + Sync>;

/// Called when an authenticated Hub WebSocket connection opens, so stateful
/// features (such as runtime settings reporting) can announce initial state.
pub type ConnectHook = Arc<dyn Fn(&RequestContext, &dyn ReplySink) + Send + Sync>;

/// Called when a Hub WebSocket connection closes, so stateful features (such
/// as pending file uploads) can drop in-flight work.
pub type DisconnectHook = Arc<dyn Fn() + Send + Sync>;

/// Registration details for an ordered single-worker handler.
#[derive(Clone)]
pub(crate) struct OrderedSpec {
    pub capacity: usize,
    pub wait: Duration,
    pub work: StreamWork,
    pub before_enqueue: Option<OrderedFilter>,
    pub on_overflow: Option<OrderedOverflow>,
}

/// What a feature puts in each heartbeat's `connectors` list. Called for
/// every heartbeat on the connection's task, so it must return at once
/// (a value its own thread keeps up to date), never probe.
pub type Connectors = Arc<dyn Fn() -> Vec<ConnectorInfo> + Send + Sync>;

/// Message types `core` handles itself; a feature cannot take them.
const CORE_TYPES: [&str; 6] = [
    MSG_ALERT_NOTIFY,
    MSG_PING,
    MSG_CONFIG_UPDATE,
    MSG_ENROLLMENT_CHALLENGE,
    MSG_ENROLLMENT_APPROVED,
    MSG_ENROLLMENT_REJECTED,
];

/// What the heartbeat tells the Hub this agent can do: the capability
/// mode, the edition, the `cap_*` words, the `*_backend` keys, and the
/// heartbeat's `capabilities` list (such as `power`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Advertised {
    pub metadata: BTreeMap<String, String>,
    pub capabilities: Vec<String>,
}

/// The request handlers and the advertisement of every feature in a build.
#[derive(Clone, Default)]
pub struct Features {
    work: Vec<(&'static str, ContextWork)>,
    stream_work: Vec<(&'static str, StreamWork)>,
    ordered_work: Vec<(&'static str, OrderedSpec)>,
    connect_hooks: Vec<ConnectHook>,
    disconnect_hooks: Vec<DisconnectHook>,
    producers: Vec<(&'static str, Producer)>,
    connectors: Vec<Connectors>,
    /// `(key, token)` in the order added: the words of the registered
    /// handlers and the tokens that make the Hub send nothing.
    words: Vec<(&'static str, &'static str)>,
    /// Tokens for the heartbeat's `capabilities` list, in the order added.
    capabilities: Vec<&'static str>,
    /// Keys that describe the host, such as `service_backend`.
    facts: BTreeMap<String, String>,
    monitoring: bool,
}

impl std::fmt::Debug for Features {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Features")
            .field("handles", &self.message_types())
            .field("producers", &self.producer_names())
            .field("advertised", &self.advertised())
            .finish()
    }
}

impl Features {
    pub fn new() -> Self {
        Self::default()
    }

    /// Handles `request` with `answer` and replies with a `reply` message
    /// whose ID is the request's `request_id` (Go replies with
    /// `req.RequestID`, not the envelope ID).
    ///
    /// # Panics
    /// When `request` already has a handler, is a type `core` handles, or
    /// has no word in the Hub's rule ([`crate::offers`]): a build mistake
    /// the capability tests catch.
    pub fn on_request<Req, Rep>(
        &mut self,
        request: &'static str,
        reply: &'static str,
        request_id: fn(&Req) -> &str,
        answer: impl Fn(Req) -> Rep + Send + Sync + 'static,
    ) where
        Req: DeserializeOwned + 'static,
        Rep: Serialize,
    {
        let work = move |message: &Message| {
            let decoded: Req = match message.decode() {
                Ok(decoded) => decoded,
                Err(error) => {
                    log::warn!("invalid {request} request: {error}");
                    return None;
                }
            };
            let id = request_id(&decoded).to_owned();
            let payload = answer(decoded);
            match Message::with_data(reply, &id, &payload) {
                Ok(message) => Some(message),
                Err(error) => {
                    log::warn!("failed to marshal {reply} response: {error}");
                    None
                }
            }
        };
        self.on_message(request, work);
    }

    /// Handles `request` with `answer`, which gets the whole message and
    /// returns the reply message, if any. For a page whose replies Go
    /// builds from the envelope as well as the payload (`package.list`
    /// answers a request it cannot decode, with the envelope's ID); other
    /// pages use [`Features::on_request`].
    ///
    /// # Panics
    /// As [`Features::on_request`].
    pub fn on_message(
        &mut self,
        request: &'static str,
        answer: impl Fn(&Message) -> Option<Message> + Send + Sync + 'static,
    ) {
        self.on_message_with_context(request, move |message, _| answer(message));
    }

    /// Like [`Features::on_message`], also passing [`RequestContext`] (such
    /// as the current asset ID for `power.action` correlation).
    ///
    /// # Panics
    /// As [`Features::on_request`].
    pub fn on_message_with_context(
        &mut self,
        request: &'static str,
        answer: impl Fn(&Message, &RequestContext) -> Option<Message> + Send + Sync + 'static,
    ) {
        self.register_offer(request);
        self.work.push((request, Arc::new(answer)));
    }

    /// Handles `request` on a worker thread with a [`ReplySink`] so it can
    /// stream multiple reply messages (such as `file.read` chunks) and stop
    /// early if the connection closes.
    ///
    /// # Panics
    /// As [`Features::on_request`].
    pub fn on_stream_message(
        &mut self,
        request: &'static str,
        answer: impl Fn(&Message, &RequestContext, &dyn ReplySink) + Send + Sync + 'static,
    ) {
        self.register_offer(request);
        self.stream_work.push((request, Arc::new(answer)));
    }

    /// Handles `request` on a dedicated single ordered worker thread fed by a
    /// bounded FIFO queue (`capacity`, blocking up to `wait` when full).
    /// Preserves WebSocket delivery order (needed for chunked `file.write`
    /// uploads). When the queue remains full after `wait`, `on_overflow` runs
    /// if provided.
    ///
    /// # Panics
    /// As [`Features::on_request`].
    pub fn on_ordered_message(
        &mut self,
        request: &'static str,
        capacity: usize,
        wait: Duration,
        answer: impl Fn(&Message, &RequestContext, &dyn ReplySink) + Send + Sync + 'static,
        before_enqueue: Option<OrderedFilter>,
        on_overflow: Option<OrderedOverflow>,
    ) {
        self.register_offer(request);
        self.ordered_work.push((
            request,
            OrderedSpec {
                capacity: capacity.max(1),
                wait,
                work: Arc::new(answer),
                before_enqueue,
                on_overflow,
            },
        ));
    }

    /// Registers a hook run whenever an authenticated Hub WebSocket session opens.
    pub fn on_connect(
        &mut self,
        hook: impl Fn(&RequestContext, &dyn ReplySink) + Send + Sync + 'static,
    ) {
        self.connect_hooks.push(Arc::new(hook));
    }

    /// Registers a cleanup hook run whenever a Hub WebSocket session ends.
    pub fn on_disconnect(&mut self, hook: impl Fn() + Send + Sync + 'static) {
        self.disconnect_hooks.push(Arc::new(hook));
    }

    fn register_offer(&mut self, request: &'static str) {
        assert!(
            !CORE_TYPES.contains(&request) && !self.handles(request),
            "{request} has two handlers"
        );
        let offer = request_offer(request)
            .unwrap_or_else(|| panic!("{request} has no word in the Hub's rule (offers.rs)"));
        match offer {
            Offer::Metadata(key, token) => self.add_word((key, token)),
            Offer::Capability(token) => self.add_capability(token),
        }
    }

    /// Runs `produce` on its own thread while the agent runs, for a feature
    /// that sends messages the Hub did not ask for (Go starts such a
    /// feature as a goroutine holding the transport). It sends through the
    /// [`HubSender`] and returns when [`Stop`] is set.
    ///
    /// # Panics
    /// When a producer named `name` is already added.
    pub fn on_start(
        &mut self,
        name: &'static str,
        produce: impl Fn(&dyn HubSender, &Stop) + Send + Sync + 'static,
    ) {
        assert!(
            !self.producer_names().contains(&name),
            "{name} is started twice"
        );
        self.producers.push((name, Arc::new(produce)));
    }

    /// Adds `list` to every heartbeat's `connectors` (Go's
    /// `discoverConnectors`). It is not an advertisement: the Hub reads it
    /// to set up its own collector for the device, and sends the agent no
    /// request for it.
    pub fn heartbeat_connectors(
        &mut self,
        list: impl Fn() -> Vec<ConnectorInfo> + Send + Sync + 'static,
    ) {
        self.connectors.push(Arc::new(list));
    }

    /// The `connectors` sources, in the order added.
    pub fn connector_sources(&self) -> Vec<Connectors> {
        self.connectors.clone()
    }

    /// The producers' names, in the order they were added.
    pub fn producer_names(&self) -> Vec<&'static str> {
        self.producers.iter().map(|(name, _)| *name).collect()
    }

    pub(crate) fn producers(&self) -> impl Iterator<Item = &(&'static str, Producer)> {
        self.producers.iter()
    }

    /// Adds a heartbeat metadata key that describes the host, such as
    /// `service_backend`.
    ///
    /// # Panics
    /// For a `cap_*` key, the capability mode or the edition: those come
    /// only from registered handlers and [`Features::advertise_token`] and
    /// [`Features::monitoring_edition`].
    pub fn advertise(&mut self, key: &str, value: &str) {
        assert!(!is_reserved_key(key), "{key} comes from the handlers");
        self.facts.insert(key.to_owned(), value.to_owned());
    }

    /// Adds a `cap_*` token that makes the Hub send no request, such as
    /// `cap_logs=stored`.
    ///
    /// # Panics
    /// For a token the Hub sends a request for: that one comes with its
    /// handler.
    pub fn advertise_token(&mut self, key: &'static str, token: &'static str) {
        assert!(
            is_no_request_token(key, token),
            "{key}={token} needs a handler"
        );
        self.add_word((key, token));
    }

    /// Marks this build as the monitoring edition: the heartbeat says
    /// `agent_edition=monitoring`.
    pub fn monitoring_edition(&mut self) {
        self.monitoring = true;
    }

    fn add_word(&mut self, word: (&'static str, &'static str)) {
        if !self.words.contains(&word) {
            self.words.push(word);
        }
    }

    fn add_capability(&mut self, capability: &'static str) {
        if !self.capabilities.contains(&capability) {
            self.capabilities.push(capability);
        }
    }

    pub fn handles(&self, request: &str) -> bool {
        self.work.iter().any(|(kind, _)| *kind == request)
            || self.stream_work.iter().any(|(kind, _)| *kind == request)
            || self.ordered_work.iter().any(|(kind, _)| *kind == request)
    }

    /// The handler for `request`, for tests that call it directly without
    /// connection context.
    pub fn handler(&self, request: &str) -> Option<Work> {
        let work = self.handler_with_context(request)?;
        Some(Arc::new(move |message| {
            work(message, &RequestContext::default())
        }))
    }

    /// The handler for `request`, taking a [`RequestContext`], for tests.
    pub fn handler_with_context(&self, request: &str) -> Option<ContextWork> {
        self.work
            .iter()
            .find(|(kind, _)| *kind == request)
            .map(|(_, work)| work.clone())
    }

    pub fn message_types(&self) -> Vec<&'static str> {
        self.work
            .iter()
            .map(|(kind, _)| *kind)
            .chain(self.stream_work.iter().map(|(kind, _)| *kind))
            .chain(self.ordered_work.iter().map(|(kind, _)| *kind))
            .collect()
    }

    /// The heartbeat metadata and `capabilities` list for this build:
    /// `agent_capability_mode`, `agent_edition` for the monitoring edition,
    /// one `cap_*` key per page with its tokens comma-joined in the order
    /// added, the host keys, and the registered `capabilities` tokens.
    pub fn advertised(&self) -> Advertised {
        let mut metadata = self.facts.clone();
        metadata.insert(MODE_KEY.to_owned(), MODE_EXPLICIT.to_owned());
        if self.monitoring {
            metadata.insert(EDITION_KEY.to_owned(), EDITION_MONITORING.to_owned());
        }
        for (key, token) in &self.words {
            let value = metadata.entry((*key).to_owned()).or_default();
            if !value.is_empty() {
                value.push(',');
            }
            value.push_str(token);
        }
        let capabilities = self
            .capabilities
            .iter()
            .map(|token| (*token).to_owned())
            .collect();
        Advertised {
            metadata,
            capabilities,
        }
    }

    pub(crate) fn work(&self) -> impl Iterator<Item = &(&'static str, ContextWork)> {
        self.work.iter()
    }

    pub(crate) fn stream_work(&self) -> impl Iterator<Item = &(&'static str, StreamWork)> {
        self.stream_work.iter()
    }

    pub(crate) fn ordered_work(&self) -> impl Iterator<Item = &(&'static str, OrderedSpec)> {
        self.ordered_work.iter()
    }

    pub(crate) fn notify_connect(&self, context: &RequestContext, sink: &dyn ReplySink) {
        for hook in &self.connect_hooks {
            hook(context, sink);
        }
    }

    pub(crate) fn notify_disconnect(&self) {
        for hook in &self.disconnect_hooks {
            hook();
        }
    }
}
