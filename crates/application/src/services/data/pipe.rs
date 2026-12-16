//! Message Pipeline (spec §8.1, §8.3, §8.8) of one subscription: the topic link's sink
//! queues what the Agent sends, a decode job turns it into envelopes on the decode pool,
//! and hands them to every consumer and the cache.
//!
//! ```text
//! tokio (link task) ── deliver ──▶ input queue ── decode job (pool) ──▶ consumer streams
//!                                   (bounded,       in order,           (bounded, DropOldest)
//!                                    DropOldest)    epoch-checked        + cache
//! ```
//!
//! Epochs: each stream of the link (a session, a retry, a new rate) has a higher epoch and
//! starts with `Subscribed`. Seeing it raises the epoch the consumers accept, under the
//! lock the decode job pushes under, so messages of an earlier stream that are still
//! queued or being decoded are dropped (counted as stale), never handed out after the new
//! stream's.
//!
//! The link task only queues: the type definition is parsed by the decode job, the first
//! time a message of the stream needs it, so the link's gate (which the UI thread also
//! takes) is never held for longer than a few queue operations.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use ros2studio_domain::cdr::decode;
use ros2studio_domain::msgdef::MessageType;

use super::cache::{CacheLimits, MessageCache, MESSAGE_OVERHEAD};
use super::schema::SchemaRegistry;
use crate::broker::{Pushed, StreamSender};
use crate::interfaces::connection::{TopicDelivery, TopicSink};
use crate::interfaces::data::SubscriptionStats;
use crate::model::{MessageEnvelope, SourceId, StreamId};
use crate::pool::{schedule, Executor, Job, Scheduled};
use crate::port::{MessageBatch, RawMessage, SubscriptionEvent, TypeDefinition};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) struct Pipe {
    source: SourceId,
    topic: String,
    executor: Arc<dyn Executor>,
    schemas: Arc<SchemaRegistry>,
    scheduled: Scheduled,
    input: Mutex<Input>,
    out: Mutex<Out>,
    counters: Counters,
}

/// The producer side (link task).
struct Input {
    /// The current stream's epoch and type.
    current: Option<(u64, Arc<StreamType>)>,
    queue: VecDeque<Item>,
    capacity: usize,
}

/// A stream's type as `Subscribed` announced it; resolved (Schema Registry) on first use.
struct StreamType {
    name: String,
    definition: Option<TypeDefinition>,
    /// `None` inside: no usable definition, the stream's messages do not decode.
    resolved: OnceLock<Option<Arc<MessageType>>>,
}

struct Item {
    epoch: u64,
    clock_offset_ns: i64,
    /// `None`: no `Subscribed` was seen for the epoch.
    typed: Option<Arc<StreamType>>,
    raw: RawMessage,
    arrived: Instant,
}

/// The consumer side (decode job, UI thread).
struct Out {
    /// Messages of other epochs are stale.
    epoch: u64,
    type_name: Option<String>,
    consumers: Vec<Consumer>,
    cache: MessageCache,
}

pub(super) struct Consumer {
    pub(super) stream: StreamId,
    pub(super) sender: StreamSender<Arc<MessageEnvelope>>,
    /// `None` or a positive finite rate.
    pub(super) max_rate_hz: Option<f64>,
    pub(super) dropped: u64,
}

#[derive(Default)]
struct Counters {
    received: AtomicU64,
    decoded: AtomicU64,
    undecodable: AtomicU64,
    agent_dropped: AtomicU64,
    rate_limited: AtomicU64,
    studio_dropped: AtomicU64,
    input_dropped: AtomicU64,
    stale: AtomicU64,
    latency_total_ns: AtomicU64,
    latency_count: AtomicU64,
    latency_max_ns: AtomicU64,
}

/// Mean and maximum latency since the last [`Pipe::take_latency`].
pub(super) struct Latency {
    pub(super) mean: Duration,
    pub(super) max: Duration,
}

impl Pipe {
    pub(super) fn new(
        source: SourceId,
        topic: String,
        executor: Arc<dyn Executor>,
        schemas: Arc<SchemaRegistry>,
        input_capacity: usize,
        cache: CacheLimits,
        budget: Arc<AtomicU64>,
    ) -> Arc<Pipe> {
        Arc::new(Pipe {
            source,
            topic,
            executor,
            schemas,
            scheduled: Scheduled::default(),
            input: Mutex::new(Input { current: None, queue: VecDeque::new(), capacity: input_capacity.max(1) }),
            out: Mutex::new(Out { epoch: 0, type_name: None, consumers: Vec::new(), cache: MessageCache::new(cache, budget) }),
            counters: Counters::default(),
        })
    }

    /// The sink to give the topic link.
    pub(super) fn sink(self: &Arc<Self>) -> Arc<dyn TopicSink> {
        Arc::new(PipeSink(Arc::clone(self)))
    }

    pub(super) fn add_consumer(&self, consumer: Consumer) {
        lock(&self.out).consumers.push(consumer);
    }

    /// The subscription ends: its consumers' streams close (they can tell and subscribe
    /// again).
    pub(super) fn close_consumers(&self) {
        for consumer in lock(&self.out).consumers.drain(..) {
            consumer.sender.close();
        }
    }

    /// Forgets consumers that dropped their stream; returns the rates of those left.
    pub(super) fn prune(&self) -> Vec<Option<f64>> {
        let mut out = lock(&self.out);
        out.consumers.retain(|c| c.sender.is_open());
        out.consumers.iter().map(|c| c.max_rate_hz).collect()
    }

    /// Consumers still holding their stream.
    pub(super) fn consumer_count(&self) -> usize {
        lock(&self.out).consumers.iter().filter(|c| c.sender.is_open()).count()
    }

    pub(super) fn consumer_dropped(&self, stream: StreamId) -> Option<u64> {
        lock(&self.out).consumers.iter().find(|c| c.stream == stream).map(|c| c.dropped)
    }

    pub(super) fn type_name(&self) -> Option<String> {
        lock(&self.out).type_name.clone()
    }

    pub(super) fn cached(&self) -> Vec<Arc<MessageEnvelope>> {
        lock(&self.out).cache.messages()
    }

    pub(super) fn cache_bytes(&self) -> u64 {
        lock(&self.out).cache.bytes()
    }

    pub(super) fn shrink_cache(&self, bytes: u64) -> u64 {
        lock(&self.out).cache.shrink(bytes)
    }

    pub(super) fn relax_cache(&self) {
        lock(&self.out).cache.relax();
    }

    /// The counters, queue depth and cache size; `rate_hz` and the latencies are the
    /// engine's (it measures them over time).
    pub(super) fn stats(&self) -> SubscriptionStats {
        let c = &self.counters;
        let input = lock(&self.input).queue.len();
        let out = lock(&self.out);
        SubscriptionStats {
            received: c.received.load(Ordering::Relaxed),
            decoded: c.decoded.load(Ordering::Relaxed),
            undecodable: c.undecodable.load(Ordering::Relaxed),
            agent_dropped: c.agent_dropped.load(Ordering::Relaxed),
            rate_limited: c.rate_limited.load(Ordering::Relaxed),
            studio_dropped: c.studio_dropped.load(Ordering::Relaxed),
            input_dropped: c.input_dropped.load(Ordering::Relaxed),
            stale: c.stale.load(Ordering::Relaxed),
            queue_depth: input + out.consumers.iter().map(|c| c.sender.len()).max().unwrap_or(0),
            cached: out.cache.len(),
            cached_bytes: out.cache.bytes(),
            ..SubscriptionStats::default()
        }
    }

    pub(super) fn take_latency(&self) -> Option<Latency> {
        let c = &self.counters;
        let count = c.latency_count.swap(0, Ordering::Relaxed);
        let total = c.latency_total_ns.swap(0, Ordering::Relaxed);
        let max = c.latency_max_ns.swap(0, Ordering::Relaxed);
        (count > 0).then(|| Latency { mean: Duration::from_nanos(total / count), max: Duration::from_nanos(max) })
    }

    fn deliver(self: &Arc<Self>, delivery: TopicDelivery) {
        let TopicDelivery { epoch, clock_offset_ns, event } = delivery;
        match event {
            SubscriptionEvent::Subscribed { type_name, definition, .. } => {
                let typed = Arc::new(StreamType { name: type_name.clone(), definition, resolved: OnceLock::new() });
                lock(&self.input).current = Some((epoch, typed));
                let mut out = lock(&self.out);
                out.epoch = out.epoch.max(epoch);
                out.type_name = Some(type_name);
            }
            SubscriptionEvent::Batch(MessageBatch { messages, dropped_since_last, rate_limited_since_last, .. }) => {
                let c = &self.counters;
                c.agent_dropped.fetch_add(dropped_since_last, Ordering::Relaxed);
                c.rate_limited.fetch_add(rate_limited_since_last, Ordering::Relaxed);
                c.received.fetch_add(messages.len() as u64, Ordering::Relaxed);
                let arrived = Instant::now();
                {
                    let mut input = lock(&self.input);
                    let typed = match &input.current {
                        Some((current, typed)) if *current == epoch => Some(Arc::clone(typed)),
                        _ => None,
                    };
                    for raw in messages {
                        if input.queue.len() == input.capacity {
                            input.queue.pop_front();
                            c.studio_dropped.fetch_add(1, Ordering::Relaxed);
                            c.input_dropped.fetch_add(1, Ordering::Relaxed);
                        }
                        input.queue.push_back(Item { epoch, clock_offset_ns, typed: typed.clone(), raw, arrived });
                    }
                }
                schedule(self.executor.as_ref(), Arc::clone(self) as Arc<dyn Job>);
            }
        }
    }

    /// Decodes one message; `None` (counted) when it does not decode. A failure only loses
    /// this message (spec §8.3).
    fn envelope(&self, item: &Item) -> Option<MessageEnvelope> {
        let typed = item.typed.as_ref()?;
        let raw = &item.raw;
        if raw.omitted {
            return None;
        }
        let ty = typed.resolved.get_or_init(|| self.schemas.resolve(&self.source, &typed.name, typed.definition.as_ref())).as_ref()?;
        // Even a decoder bug only loses this message.
        let value = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode(ty, &raw.cdr))).ok()?.ok()?;
        Some(MessageEnvelope {
            source_id: self.source.clone(),
            topic: self.topic.clone(),
            type_name: typed.name.clone(),
            // The Agent's receive time is the message's time in the robot's clock domain;
            // the session's clock offset maps it onto the Studio's timeline (spec §8.5;
            // the full synchronization comes with P4-03).
            log_time_ns: raw.receive_time_ns,
            timeline_time_ns: raw.receive_time_ns - item.clock_offset_ns,
            publish_time_ns: raw.publish_time_ns,
            receive_time_ns: Some(raw.receive_time_ns),
            header_time_ns: value.header_stamp_ns(),
            frame_id: value.header_frame_id().map(str::to_owned),
            sequence: raw.sequence,
            value: Arc::new(value),
        })
    }

    fn note_latency(&self, arrived: Instant) {
        let ns = u64::try_from(arrived.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let c = &self.counters;
        c.latency_total_ns.fetch_add(ns, Ordering::Relaxed);
        c.latency_count.fetch_add(1, Ordering::Relaxed);
        c.latency_max_ns.fetch_max(ns, Ordering::Relaxed);
    }
}

impl Job for Pipe {
    fn scheduled(&self) -> &Scheduled {
        &self.scheduled
    }

    fn run(&self) {
        let items: Vec<Item> = lock(&self.input).queue.drain(..).collect();
        let c = &self.counters;
        // Messages of an ended stream are not decoded at all.
        let epoch = lock(&self.out).epoch;
        // Decoded without holding a lock: the link task keeps queueing meanwhile.
        let decoded: Vec<(Item, Option<MessageEnvelope>)> = items
            .into_iter()
            .filter(|item| {
                let current = item.epoch == epoch;
                if !current {
                    c.stale.fetch_add(1, Ordering::Relaxed);
                }
                current
            })
            .map(|item| {
                let envelope = self.envelope(&item);
                (item, envelope)
            })
            .collect();
        let mut out = lock(&self.out);
        for (item, envelope) in decoded {
            // The next stream may have started while these were decoded.
            if item.epoch != out.epoch {
                c.stale.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let Some(envelope) = envelope else {
                c.undecodable.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            let envelope = Arc::new(envelope);
            for consumer in &mut out.consumers {
                if consumer.sender.push(Arc::clone(&envelope)) == Pushed::DroppedOldest {
                    consumer.dropped += 1;
                    c.studio_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            out.cache.insert(envelope, item.raw.cdr.len() as u64 + MESSAGE_OVERHEAD);
            c.decoded.fetch_add(1, Ordering::Relaxed);
            self.note_latency(item.arrived);
        }
    }

    fn has_pending(&self) -> bool {
        !lock(&self.input).queue.is_empty()
    }
}

/// What the topic link delivers to.
struct PipeSink(Arc<Pipe>);

impl TopicSink for PipeSink {
    fn deliver(&self, delivery: TopicDelivery) {
        self.0.deliver(delivery);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::StreamHandle;
    use crate::port::{DefinitionEncoding, TypeDefinition};
    use crate::testing::ManualExecutor;
    use bytes::Bytes;
    use ros2studio_domain::cdr::{encode, DecodedValue};
    use ros2studio_domain::msgdef::TypeRegistry;

    const TYPE: &str = "std_msgs/msg/UInt32";

    fn subscribed(epoch: u64) -> TopicDelivery {
        let definition = TypeDefinition { type_name: TYPE.into(), encoding: DefinitionEncoding::Ros2Msg, text: "uint32 data".into() };
        TopicDelivery {
            epoch,
            clock_offset_ns: 0,
            event: SubscriptionEvent::Subscribed { type_name: TYPE.into(), qos: None, definition: Some(definition) },
        }
    }

    fn cdr(value: u32) -> Bytes {
        let ty = TypeRegistry::new().add_message(TYPE, "uint32 data").unwrap();
        let message = ros2studio_domain::cdr::json::from_json(&ty, &serde_json::json!({ "data": value })).unwrap();
        Bytes::from(encode(&message).unwrap())
    }

    fn batch(epoch: u64, values: &[u32], dropped_since_last: u64) -> TopicDelivery {
        let messages = values
            .iter()
            .map(|v| RawMessage {
                receive_time_ns: i64::from(*v),
                publish_time_ns: None,
                sequence: Some(u64::from(*v)),
                size: 8,
                cdr: cdr(*v),
                omitted: false,
            })
            .collect();
        TopicDelivery {
            epoch,
            clock_offset_ns: 0,
            event: SubscriptionEvent::Batch(MessageBatch { messages, dropped_since_last, ..MessageBatch::default() }),
        }
    }

    struct Fixture {
        executor: Arc<ManualExecutor>,
        pipe: Arc<Pipe>,
        sink: Arc<dyn TopicSink>,
        handle: StreamHandle<Arc<MessageEnvelope>>,
    }

    /// A pipe with one consumer of `capacity`; decoding runs when the test says so.
    fn fixture(input: usize, capacity: usize) -> Fixture {
        let executor = ManualExecutor::new();
        let pipe = Pipe::new(
            SourceId::new("s"),
            "/t".into(),
            executor.clone(),
            Arc::new(SchemaRegistry::new(8)),
            input,
            CacheLimits::default(),
            Arc::new(AtomicU64::new(0)),
        );
        let (handle, sender) = crate::broker::detached_stream(capacity);
        pipe.add_consumer(Consumer { stream: handle.id(), sender, max_rate_hz: None, dropped: 0 });
        let sink = pipe.sink();
        Fixture { executor, pipe, sink, handle }
    }

    fn values(handle: &StreamHandle<Arc<MessageEnvelope>>) -> (Vec<u32>, u64) {
        let drained = handle.drain();
        let values = drained
            .items
            .iter()
            .map(|m| match m.value.field("data") {
                Some(DecodedValue::UInt(v)) => u32::try_from(*v).unwrap(),
                other => panic!("{other:?}"),
            })
            .collect();
        (values, drained.dropped)
    }

    #[test]
    fn messages_of_an_ended_stream_are_not_handed_out_after_the_next_one_started() {
        let f = fixture(100, 100);
        f.sink.deliver(subscribed(1));
        let mut old = batch(1, &[1, 2], 0);
        if let SubscriptionEvent::Batch(b) = &mut old.event {
            b.messages[1].cdr = Bytes::from_static(&[0, 1, 0, 0, 0xff]);
        }
        f.sink.deliver(old);
        // The next session starts before the decode job ran.
        f.sink.deliver(subscribed(2));
        f.sink.deliver(batch(2, &[3], 0));
        f.executor.run();
        assert_eq!(values(&f.handle), (vec![3], 0));
        let stats = f.pipe.stats();
        // Stale ones are not decoded at all: the bad one counts as stale, not undecodable.
        assert_eq!((stats.received, stats.decoded, stats.stale, stats.undecodable), (3, 1, 2, 0));
    }

    #[test]
    fn a_message_that_does_not_decode_only_loses_itself() {
        let f = fixture(100, 100);
        f.sink.deliver(subscribed(1));
        let mut bad = batch(1, &[1, 2, 3], 0);
        if let SubscriptionEvent::Batch(b) = &mut bad.event {
            b.messages[1].cdr = Bytes::from_static(&[0, 1, 0, 0, 0xff]);
            b.messages[2].omitted = true;
        }
        f.sink.deliver(bad);
        f.sink.deliver(batch(1, &[4], 0));
        f.executor.run();
        assert_eq!(values(&f.handle), (vec![1, 4], 0));
        let stats = f.pipe.stats();
        assert_eq!((stats.decoded, stats.undecodable), (2, 2));
        // Without a usable definition nothing decodes, and nothing else breaks.
        let undefined = TopicDelivery {
            epoch: 2,
            clock_offset_ns: 0,
            event: SubscriptionEvent::Subscribed { type_name: "pkg/msg/Unknown".into(), qos: None, definition: None },
        };
        f.sink.deliver(undefined);
        f.sink.deliver(batch(2, &[5], 0));
        f.executor.run();
        assert_eq!(values(&f.handle), (vec![], 0));
        assert_eq!((f.pipe.stats().undecodable, f.pipe.type_name().as_deref()), (3, Some("pkg/msg/Unknown")));
    }

    #[test]
    fn studio_and_agent_drops_are_counted_apart() {
        // Input queue of 4, consumer queue of 2.
        let f = fixture(4, 2);
        f.sink.deliver(subscribed(1));
        f.sink.deliver(batch(1, &[1, 2, 3], 7));
        f.sink.deliver(batch(1, &[4, 5, 6], 0));
        assert_eq!(f.executor.queued(), 1, "a burst schedules the decode job once");
        assert_eq!(f.pipe.stats().queue_depth, 4, "bounded");
        f.executor.run();
        // 1 and 2 were dropped from the input; 3..=6 decoded; the consumer kept 5 and 6.
        assert_eq!(values(&f.handle), (vec![5, 6], 2));
        let stats = f.pipe.stats();
        assert_eq!((stats.received, stats.decoded, stats.agent_dropped, stats.studio_dropped), (6, 4, 7, 4));
        assert_eq!(f.pipe.consumer_dropped(f.handle.id()), Some(2));
        assert_eq!(stats.input_dropped, 2, "the input queue's part");
        assert_eq!(stats.cached, 4);
        // Every received message is accounted for once.
        assert_eq!(stats.received, stats.decoded + stats.undecodable + stats.stale + 2);
    }

    #[test]
    fn times_come_from_the_agent_and_its_session_offset() {
        let f = fixture(10, 10);
        f.sink.deliver(subscribed(1));
        let mut delivery = batch(1, &[1_000], 0);
        delivery.clock_offset_ns = 300;
        f.sink.deliver(delivery);
        f.executor.run();
        let message = f.handle.drain().items.remove(0);
        assert_eq!((message.log_time_ns, message.receive_time_ns, message.timeline_time_ns), (1_000, Some(1_000), 700));
        assert_eq!((message.publish_time_ns, message.header_time_ns, message.sequence), (None, None, Some(1_000)));
        assert!(f.pipe.take_latency().is_some() && f.pipe.take_latency().is_none());
    }
}
