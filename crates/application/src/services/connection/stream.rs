//! Topic links: Agent subscriptions held for the Data Engine. The stream's tokio task hands
//! every event to the link's [`TopicSink`] (the Data Engine decodes on its own pool, spec
//! §7.2); nothing of the data passes through the service thread.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use crate::interfaces::connection::{TopicDelivery, TopicSink};
use crate::port::{LinkError, RosLink, SubscribeRequest, SubscriptionEvent};
use crate::task::Stamp;

/// Lets an event through only if it belongs to the stream that is current when it is
/// delivered (session stamp and link epoch). The check and the delivery happen under one
/// lock, so once [`close`](Self::close) or [`open`](Self::open) returns, nothing of an
/// earlier stream reaches the sink, even from a task that has not noticed its cancellation
/// yet.
pub(super) struct Gate {
    inner: Mutex<GateInner>,
}

struct GateInner {
    current: Option<(Stamp, u64)>,
    sink: Arc<dyn TopicSink>,
}

impl Gate {
    pub(super) fn new(sink: Arc<dyn TopicSink>) -> Gate {
        Gate { inner: Mutex::new(GateInner { current: None, sink }) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GateInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn open(&self, stamp: Stamp, epoch: u64) {
        self.lock().current = Some((stamp, epoch));
    }

    pub(super) fn close(&self) {
        self.lock().current = None;
    }

    fn deliver(&self, stamp: Stamp, delivery: TopicDelivery) {
        let inner = self.lock();
        if inner.current == Some((stamp, delivery.epoch)) {
            inner.sink.deliver(delivery);
        }
    }
}

/// What a stream task needs.
pub(super) struct StreamTask {
    pub(super) link: Arc<dyn RosLink>,
    pub(super) topic: String,
    pub(super) max_rate_hz: Option<f64>,
    pub(super) stamp: Stamp,
    pub(super) epoch: u64,
    pub(super) gate: Arc<Gate>,
    /// Agent clock minus Studio clock.
    pub(super) clock_offset_ns: Arc<AtomicI64>,
    /// Set once a session subscribed the topic: a later `NOT_FOUND` then most likely means the
    /// Agent has not discovered it again yet (it just restarted), and is retried.
    pub(super) subscribed_once: Arc<AtomicBool>,
}

impl StreamTask {
    /// Runs until the stream fails or ends; the link's cancellation token stops it otherwise.
    pub(super) async fn run(self) -> LinkError {
        // No type, even when one is known: the Agent then follows the topic's current type and
        // adapts the QoS to its publishers (a latched topic stays TRANSIENT_LOCAL).
        let request = SubscribeRequest { topic: self.topic.clone(), max_rate_hz: self.max_rate_hz, ..SubscribeRequest::default() };
        let mut stream = match self.link.subscribe(request).await {
            Ok(stream) => stream,
            Err(error) => return error,
        };
        while let Some(event) = stream.next().await {
            let event = match event {
                Ok(event) => event,
                Err(error) => return error,
            };
            if matches!(event, SubscriptionEvent::Subscribed { .. }) {
                self.subscribed_once.store(true, Ordering::Relaxed);
            }
            let clock_offset_ns = self.clock_offset_ns.load(Ordering::Relaxed);
            self.gate.deliver(self.stamp, TopicDelivery { epoch: self.epoch, clock_offset_ns, event });
        }
        LinkError::Unavailable
    }
}
