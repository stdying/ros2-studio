//! Message Cache (spec §8.1, §8.8): each subscription's recent messages, within a count,
//! byte and time window; every cache adds its bytes to the global memory budget, which the
//! engine enforces by trimming the largest caches ([`super::DataEngineImpl::tick`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::model::MessageEnvelope;

/// Bytes accounted for a message besides its CDR payload: the envelope, the decoded tree's
/// own allocations are estimated by the payload size (spec §8.8 asks for a budget, not an
/// exact count).
pub const MESSAGE_OVERHEAD: u64 = 256;

/// One subscription's cache limits (spec §8.1: count, bytes and time window).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CacheLimits {
    pub messages: usize,
    pub bytes: u64,
    /// Messages older than the newest one by more than this (log time) are evicted.
    pub window: Duration,
}

impl Default for CacheLimits {
    fn default() -> CacheLimits {
        CacheLimits { messages: 10_000, bytes: 64 << 20, window: Duration::from_secs(60) }
    }
}

pub(super) struct MessageCache {
    entries: VecDeque<(Arc<MessageEnvelope>, u64)>,
    bytes: u64,
    limits: CacheLimits,
    /// The byte limit now: `limits.bytes`, or less while the memory budget is exceeded.
    cap: u64,
    /// All caches' bytes together.
    used: Arc<AtomicU64>,
}

impl MessageCache {
    pub(super) fn new(limits: CacheLimits, used: Arc<AtomicU64>) -> MessageCache {
        MessageCache { entries: VecDeque::new(), bytes: 0, limits, cap: limits.bytes, used }
    }

    pub(super) fn insert(&mut self, message: Arc<MessageEnvelope>, size: u64) {
        // The window is measured back from the message just added, not from the newest time
        // ever seen: after the robot's clock steps back, the cache fills again.
        let oldest_kept = message.log_time_ns.saturating_sub(i64::try_from(self.limits.window.as_nanos()).unwrap_or(i64::MAX));
        self.entries.push_back((message, size));
        self.bytes += size;
        self.used.fetch_add(size, Ordering::Relaxed);
        // The newest message always stays, whatever its size.
        while self.entries.len() > 1
            && (self.entries.len() > self.limits.messages
                || self.bytes > self.cap
                || self.entries.front().is_some_and(|(m, _)| m.log_time_ns < oldest_kept))
        {
            self.evict_oldest();
        }
    }

    fn evict_oldest(&mut self) -> u64 {
        let Some((_, size)) = self.entries.pop_front() else { return 0 };
        self.bytes -= size;
        self.used.fetch_sub(size, Ordering::Relaxed);
        size
    }

    /// Frees at least `bytes` (as far as it can) and keeps the cache at most that much
    /// smaller from now on; returns what was freed.
    pub(super) fn shrink(&mut self, bytes: u64) -> u64 {
        let mut freed = 0;
        while freed < bytes && !self.entries.is_empty() {
            freed += self.evict_oldest();
        }
        self.cap = self.bytes.min(self.cap);
        freed
    }

    /// Back to the cache's own limits (the budget has room again).
    pub(super) fn relax(&mut self) {
        self.cap = self.limits.bytes;
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(super) fn messages(&self) -> Vec<Arc<MessageEnvelope>> {
        self.entries.iter().map(|(m, _)| Arc::clone(m)).collect()
    }
}

impl Drop for MessageCache {
    fn drop(&mut self) {
        self.used.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceId;
    use ros2studio_domain::cdr::DecodedMessage;
    use ros2studio_domain::msgdef::TypeRegistry;

    fn message(log_time_ns: i64) -> Arc<MessageEnvelope> {
        let ty = TypeRegistry::new().add_message("std_msgs/msg/Empty", "").unwrap();
        Arc::new(MessageEnvelope {
            source_id: SourceId::new("s"),
            topic: "/t".into(),
            type_name: "std_msgs/msg/Empty".into(),
            log_time_ns,
            timeline_time_ns: log_time_ns,
            publish_time_ns: None,
            receive_time_ns: Some(log_time_ns),
            header_time_ns: None,
            frame_id: None,
            sequence: None,
            value: Arc::new(DecodedMessage::default_of(&ty)),
        })
    }

    fn times(cache: &MessageCache) -> Vec<i64> {
        cache.messages().iter().map(|m| m.log_time_ns).collect()
    }

    const S: i64 = 1_000_000_000;

    #[test]
    fn the_count_bytes_and_window_each_bound_the_cache() {
        let used = Arc::new(AtomicU64::new(0));
        let limits = CacheLimits { messages: 3, bytes: 1000, window: Duration::from_secs(10) };
        let mut cache = MessageCache::new(limits, Arc::clone(&used));
        (1..=5).for_each(|t| cache.insert(message(t * S), 100));
        assert_eq!(times(&cache), [3 * S, 4 * S, 5 * S], "count");
        assert_eq!((cache.bytes(), used.load(Ordering::Relaxed)), (300, 300));

        cache.insert(message(6 * S), 850);
        assert_eq!(times(&cache), [5 * S, 6 * S], "bytes: 100 + 850 fit, 200 + 850 do not");
        cache.insert(message(17 * S), 50);
        assert_eq!(times(&cache), [17 * S], "window: 6 s is more than 10 s older than 17 s");
        // A message larger than the whole cache is still kept, alone.
        cache.insert(message(18 * S), 5000);
        assert_eq!(times(&cache), [18 * S]);
        assert_eq!(used.load(Ordering::Relaxed), 5000);
        drop(cache);
        assert_eq!(used.load(Ordering::Relaxed), 0, "a dropped cache gives its bytes back");
    }

    #[test]
    fn the_cache_fills_again_after_the_clock_steps_back() {
        let used = Arc::new(AtomicU64::new(0));
        let mut cache = MessageCache::new(CacheLimits { messages: 3, bytes: 10_000, window: Duration::from_secs(10) }, used);
        cache.insert(message(1000 * S), 100);
        (1..=4).for_each(|t| cache.insert(message(t * S), 100));
        assert_eq!(times(&cache), [2 * S, 3 * S, 4 * S]);
    }

    #[test]
    fn a_shrunk_cache_stays_small_until_relaxed() {
        let used = Arc::new(AtomicU64::new(0));
        let mut cache = MessageCache::new(CacheLimits { messages: 100, bytes: 10_000, window: Duration::from_secs(60) }, used.clone());
        (0..10).for_each(|t| cache.insert(message(t * S), 100));
        assert_eq!(cache.shrink(450), 500);
        assert_eq!(cache.len(), 5);
        cache.insert(message(10 * S), 100);
        assert_eq!((cache.len(), cache.bytes()), (5, 500), "the shrunk cap holds");
        cache.relax();
        cache.insert(message(11 * S), 100);
        assert_eq!((cache.len(), used.load(Ordering::Relaxed)), (6, 600));
    }
}
