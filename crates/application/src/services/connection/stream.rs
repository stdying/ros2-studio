//! Topic streams: subscribe on the Agent, decode, hand decoded messages to the consumer.
//!
//! Interim until the Data Engine (P3-01) takes over subscriptions and decoding (on its
//! decode pool): here the stream's tokio task decodes.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ros2studio_domain::cdr::decode;
use ros2studio_domain::msgdef::{MessageType, TypeRegistry};

use crate::broker::StreamSender;
use crate::model::{MessageEnvelope, SourceId};
use crate::port::{LinkError, RawMessage, RosLink, SubscribeRequest, SubscriptionEvent};
use crate::task::Stamp;

/// Lets a message through only if it belongs to the stream generation that is current
/// when it is pushed. The check and the push happen under one lock, so once
/// [`close`](Self::close) or [`open`](Self::open) returns, no message of an earlier
/// generation reaches the consumer, even from a task that has not noticed its
/// cancellation yet.
pub(super) struct Gate {
    inner: Mutex<GateInner>,
    pub(super) undecodable: AtomicU64,
}

struct GateInner {
    stamp: Option<Stamp>,
    sender: StreamSender<Arc<MessageEnvelope>>,
}

impl Gate {
    pub(super) fn new(sender: StreamSender<Arc<MessageEnvelope>>) -> Gate {
        Gate { inner: Mutex::new(GateInner { stamp: None, sender }), undecodable: AtomicU64::new(0) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GateInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn open(&self, stamp: Stamp) {
        self.lock().stamp = Some(stamp);
    }

    pub(super) fn close(&self) {
        self.lock().stamp = None;
    }

    /// Whether the consumer still holds the stream.
    pub(super) fn is_open(&self) -> bool {
        self.lock().sender.is_open()
    }

    fn push(&self, stamp: Stamp, message: Arc<MessageEnvelope>) {
        let inner = self.lock();
        if inner.stamp == Some(stamp) {
            inner.sender.push(message);
        }
    }
}

/// What a stream task needs.
pub(super) struct StreamTask {
    pub(super) link: Arc<dyn RosLink>,
    pub(super) source: SourceId,
    pub(super) topic: String,
    pub(super) stamp: Stamp,
    pub(super) gate: Arc<Gate>,
    /// Agent clock minus Studio clock.
    pub(super) clock_offset_ns: Arc<AtomicI64>,
    /// Set once a session subscribed the topic: a later `NOT_FOUND` then most likely means the
    /// Agent has not discovered it again yet (it just restarted), and is retried.
    pub(super) subscribed_once: Arc<AtomicBool>,
}

impl StreamTask {
    /// Runs until the stream fails or ends (an error), or the consumer drops it (`Ok`).
    pub(super) async fn run(self) -> Result<(), LinkError> {
        // No type, even when one is known: the Agent then follows the topic's current type and
        // adapts the QoS to its publishers (a latched topic stays TRANSIENT_LOCAL).
        let request = SubscribeRequest { topic: self.topic.clone(), ..SubscribeRequest::default() };
        let mut stream = self.link.subscribe(request).await?;
        let mut current: Option<(String, Arc<MessageType>)> = None;
        while let Some(event) = stream.next().await {
            match event? {
                SubscriptionEvent::Subscribed { type_name, definition, .. } => {
                    self.subscribed_once.store(true, Ordering::Relaxed);
                    // Without a definition the type is not installed on the robot (§6.8).
                    let ty = definition.and_then(|d| TypeRegistry::new().add_message(&type_name, &d.text).ok());
                    current = ty.map(|ty| (type_name, ty));
                }
                SubscriptionEvent::Batch(batch) => {
                    if !self.gate.is_open() {
                        return Ok(());
                    }
                    for raw in batch.messages {
                        match current.as_ref().and_then(|(name, ty)| self.envelope(name, ty, raw)) {
                            Some(envelope) => self.gate.push(self.stamp, Arc::new(envelope)),
                            None => {
                                self.gate.undecodable.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }
        }
        Err(LinkError::Unavailable)
    }

    fn envelope(&self, type_name: &str, ty: &Arc<MessageType>, raw: RawMessage) -> Option<MessageEnvelope> {
        if raw.omitted {
            return None;
        }
        // A decoding failure only loses this message (spec §8.3).
        let value = decode(ty, &raw.cdr).ok()?;
        let offset = self.clock_offset_ns.load(Ordering::Relaxed);
        Some(MessageEnvelope {
            source_id: self.source.clone(),
            topic: self.topic.clone(),
            type_name: type_name.to_owned(),
            log_time_ns: raw.receive_time_ns,
            timeline_time_ns: raw.receive_time_ns - offset,
            publish_time_ns: raw.publish_time_ns,
            receive_time_ns: Some(raw.receive_time_ns),
            header_time_ns: value.header_stamp_ns(),
            frame_id: value.header_frame_id().map(str::to_owned),
            sequence: raw.sequence,
            value: Arc::new(value),
        })
    }
}
