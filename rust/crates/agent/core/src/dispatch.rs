//! Incoming messages are handled through a registry keyed by message type,
//! in place of the Go agent's one dispatch function that takes every
//! manager. Every message passes the same two checks first, in Go's order
//! (`receiveLoop`): a socket without a token accepts only the enrollment
//! messages, then the token check of [`crate::authorize`]. Only then is the
//! handler looked up, so a feature added later inherits both checks.
//!
//! Two kinds of handler: `core`'s own (ping, enrollment, `config.update`)
//! run inline on the read loop because they are quick; feature requests
//! run on a bounded set of worker threads (see [`crate::workers`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use labtether_protocol::{
    MSG_ENROLLMENT_APPROVED, MSG_ENROLLMENT_CHALLENGE, MSG_ENROLLMENT_REJECTED, MSG_POWER_ACTION,
    Message, is_known_message_type,
};

use crate::agent::Agent;
use crate::authorize;
use crate::features::{
    ContextWork, OrderedFilter, OrderedOverflow, OrderedSpec, RequestContext, StreamWork,
};
use crate::outbox::Outbox;

/// What the session does after a handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    /// Close this socket and connect again (after enrollment approval).
    Reconnect,
    /// Close this socket: a request found every handler slot taken.
    Close,
}

/// What a handler can use.
pub struct Context<'a> {
    pub agent: &'a Agent,
    pub outbox: &'a Outbox,
}

pub type Handler = fn(&Message, &Context<'_>) -> Flow;

/// Handlers by message type.
pub struct Registry {
    handlers: HashMap<&'static str, Handler>,
    work: HashMap<&'static str, ContextWork>,
    stream_work: HashMap<&'static str, StreamWork>,
    ordered_work: HashMap<&'static str, OrderedWorker>,
    logged: HashSet<String>,
}

impl Registry {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
            work: HashMap::new(),
            stream_work: HashMap::new(),
            ordered_work: HashMap::new(),
            logged: HashSet::new(),
        }
    }

    pub fn register(&mut self, message_type: &'static str, handler: Handler) {
        self.handlers.insert(message_type, handler);
    }

    pub fn register_work(&mut self, message_type: &'static str, work: ContextWork) {
        self.work.insert(message_type, work);
    }

    pub fn register_stream(&mut self, message_type: &'static str, work: StreamWork) {
        self.stream_work.insert(message_type, work);
    }

    pub(crate) fn register_ordered(&mut self, message_type: &'static str, spec: OrderedSpec) {
        self.ordered_work
            .insert(message_type, OrderedWorker::spawn(message_type, spec));
    }

    /// Checks `message` and runs its handler. A type with no handler is
    /// ignored and logged once at debug level.
    pub fn dispatch(&mut self, message: &Message, context: &Context<'_>) -> Flow {
        let kind = message.r#type.as_str();
        if context.outbox.is_pending_enrollment() && !allowed_while_pending(kind) {
            log::debug!("ignored {kind:?} on a pending enrollment socket");
            return Flow::Continue;
        }
        let required = authorize::required_for(kind);
        if !required.is_empty() {
            let snapshot = context.agent.identity.snapshot();
            if !authorize::allows(snapshot.token.as_ref().map(|t| t.expose()), required) {
                log::warn!("rejected {kind}: token lacks required capability");
                if kind == MSG_POWER_ACTION
                    && self.work.contains_key(kind)
                    && let Some(rejection) =
                        authorize::power_capability_denied(message, &snapshot.asset_id)
                    && let Err(error) = context.outbox.send(&rejection)
                {
                    log::warn!("failed to send power.result rejection: {error}");
                }
                return Flow::Continue;
            }
        }
        if let Some(handler) = self.handlers.get(kind) {
            return handler(message, context);
        }
        if let Some(work) = self.work.get(kind) {
            return start_work(kind, work, message, context);
        }
        if let Some(work) = self.stream_work.get(kind) {
            return start_stream(kind, work, message, context);
        }
        if let Some(worker) = self.ordered_work.get(kind) {
            let request_ctx = build_request_context(context);
            worker.enqueue(message.clone(), request_ctx, context.outbox.clone());
            return Flow::Continue;
        }
        if self.logged.len() < 256 && self.logged.insert(kind.to_owned()) {
            if is_known_message_type(kind) {
                log::debug!("no handler for {kind:?} in this agent; ignored");
            } else {
                log::debug!("unknown message type {kind:?}; ignored");
            }
        }
        Flow::Continue
    }

    /// Message types already logged as ignored (for tests).
    pub fn ignored_types(&self) -> impl Iterator<Item = &str> {
        self.logged.iter().map(String::as_str)
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

fn build_request_context(context: &Context<'_>) -> RequestContext {
    let snapshot = context.agent.identity.snapshot();
    RequestContext {
        asset_id: snapshot.asset_id,
        token: snapshot.token,
        fingerprint: context.agent.device.fingerprint.clone(),
        intervals: Some(Arc::clone(&context.agent.intervals)),
    }
}

/// Runs `work` on a worker and queues its reply on this connection. A
/// handler whose connection closed before a worker picked it up does not
/// run (Go checks the sender's context the same way).
fn start_work(kind: &str, work: &ContextWork, message: &Message, context: &Context<'_>) -> Flow {
    let work = work.clone();
    let message = message.clone();
    let outbox = context.outbox.clone();
    let request_ctx = build_request_context(context);
    let started = context.agent.workers.try_spawn(kind, move || {
        if outbox.is_closed() {
            return;
        }
        if let Some(reply) = work(&message, &request_ctx)
            && let Err(error) = outbox.send(&reply)
        {
            log::warn!(
                "failed to send {} for request {}: {error}",
                reply.r#type,
                reply.id
            );
        }
    });
    if started {
        return Flow::Continue;
    }
    log::warn!(
        "{kind}: {} requests are already running; closing the connection",
        context.agent.workers.limit()
    );
    Flow::Close
}

fn start_stream(kind: &str, work: &StreamWork, message: &Message, context: &Context<'_>) -> Flow {
    let work = work.clone();
    let message = message.clone();
    let outbox = context.outbox.clone();
    let request_ctx = build_request_context(context);
    let started = context.agent.workers.try_spawn(kind, move || {
        if outbox.is_closed() {
            return;
        }
        work(&message, &request_ctx, &outbox);
    });
    if started {
        return Flow::Continue;
    }
    log::warn!(
        "{kind}: {} requests are already running; closing the connection",
        context.agent.workers.limit()
    );
    Flow::Close
}

struct OrderedItem {
    message: Message,
    context: RequestContext,
    outbox: Outbox,
}

struct OrderedState {
    queue: VecDeque<OrderedItem>,
    closed: bool,
}

struct OrderedChannel {
    capacity: usize,
    state: Mutex<OrderedState>,
    not_empty: Condvar,
    not_full: Condvar,
}

struct OrderedWorker {
    channel: Arc<OrderedChannel>,
    wait: std::time::Duration,
    before_enqueue: Option<OrderedFilter>,
    on_overflow: Option<OrderedOverflow>,
}

impl OrderedWorker {
    fn spawn(kind: &'static str, spec: OrderedSpec) -> Self {
        let channel = Arc::new(OrderedChannel {
            capacity: spec.capacity,
            state: Mutex::new(OrderedState {
                queue: VecDeque::with_capacity(spec.capacity.min(64)),
                closed: false,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        });
        let worker_chan = Arc::clone(&channel);
        let work = spec.work;
        let _ = std::thread::Builder::new()
            .name(format!("ordered-{kind}"))
            .spawn(move || {
                loop {
                    let item = {
                        let mut state = worker_chan.state.lock().unwrap_or_else(|e| e.into_inner());
                        while state.queue.is_empty() && !state.closed {
                            state = worker_chan
                                .not_empty
                                .wait(state)
                                .unwrap_or_else(|e| e.into_inner());
                        }
                        match state.queue.pop_front() {
                            Some(item) => {
                                worker_chan.not_full.notify_one();
                                item
                            }
                            None => return,
                        }
                    };
                    if item.outbox.is_closed() {
                        continue;
                    }
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        work(&item.message, &item.context, &item.outbox);
                    }));
                }
            });
        Self {
            channel,
            wait: spec.wait,
            before_enqueue: spec.before_enqueue,
            on_overflow: spec.on_overflow,
        }
    }

    fn enqueue(&self, message: Message, context: RequestContext, outbox: Outbox) {
        if let Some(filter) = &self.before_enqueue
            && !filter(&message, &outbox)
        {
            return;
        }
        let deadline = Instant::now() + self.wait;
        let mut state = self.channel.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.queue.len() >= self.channel.capacity && !state.closed && !outbox.is_closed() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(state);
                if let Some(on_overflow) = &self.on_overflow {
                    on_overflow(&message, &outbox);
                }
                return;
            }
            let slice = left.min(std::time::Duration::from_millis(50));
            let (next, _) = self
                .channel
                .not_full
                .wait_timeout(state, slice)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
        }
        if state.closed || outbox.is_closed() {
            return;
        }
        state.queue.push_back(OrderedItem {
            message,
            context,
            outbox,
        });
        self.channel.not_empty.notify_one();
    }
}

impl Drop for OrderedWorker {
    fn drop(&mut self) {
        let mut state = self.channel.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.queue.clear();
        self.channel.not_empty.notify_all();
        self.channel.not_full.notify_all();
    }
}

fn allowed_while_pending(kind: &str) -> bool {
    matches!(
        kind,
        MSG_ENROLLMENT_CHALLENGE | MSG_ENROLLMENT_APPROVED | MSG_ENROLLMENT_REJECTED
    )
}
