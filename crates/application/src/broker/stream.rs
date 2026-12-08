//! Data streams handed out through the Broker (spec §5.3): high-frequency data goes
//! from a producer (the Data Engine's decode threads, P3-01) to a consumer through a
//! bounded [`WakeQueue`], never through the event bus.

use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::registry::Core;
use crate::model::{Principal, ServiceId, StreamId};
use crate::wake::{Drained, WakeQueue};

/// A stream as the diagnostics page lists it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StreamInfo {
    pub id: StreamId,
    /// The consumer.
    pub owner: Principal,
    pub topic: String,
    /// The service that produces it.
    pub service: ServiceId,
}

/// The consumer's end, on the UI thread. Dropping it closes the stream.
pub struct StreamHandle<T> {
    id: StreamId,
    topic: String,
    queue: WakeQueue<T>,
    open: Arc<AtomicBool>,
    core: Weak<Core>,
}

/// The producer's end; may move to another thread.
pub struct StreamSender<T> {
    queue: WakeQueue<T>,
    open: Arc<AtomicBool>,
}

impl<T> StreamHandle<T> {
    pub(super) fn new(
        id: StreamId,
        topic: &str,
        queue: WakeQueue<T>,
        open: Arc<AtomicBool>,
        core: &Rc<Core>,
    ) -> (StreamHandle<T>, StreamSender<T>) {
        let sender = StreamSender { queue: queue.clone(), open: Arc::clone(&open) };
        (StreamHandle { id, topic: topic.to_owned(), queue, open, core: Rc::downgrade(core) }, sender)
    }

    pub fn id(&self) -> StreamId {
        self.id
    }

    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// `false` once the Broker closed it (its owner's capabilities were revoked, or the
    /// producing service went away).
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }

    /// Everything queued since the last call (once per frame).
    pub fn drain(&self) -> Drained<T> {
        self.queue.drain()
    }
}

impl<T> std::fmt::Debug for StreamHandle<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamHandle").field("id", &self.id).field("topic", &self.topic).field("open", &self.is_open()).finish()
    }
}

impl<T> Drop for StreamHandle<T> {
    fn drop(&mut self) {
        self.open.store(false, Ordering::Release);
        if let Some(core) = self.core.upgrade() {
            core.remove_stream(self.id);
        }
    }
}

impl<T> StreamSender<T> {
    /// Queues an item (dropping the oldest when full); `false`, and the item is dropped,
    /// once the stream is closed. Producers stop on `false`.
    pub fn push(&self, item: T) -> bool {
        if !self.is_open() {
            return false;
        }
        self.queue.push(item);
        true
    }

    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }
}
