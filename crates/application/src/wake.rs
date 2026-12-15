//! High-frequency data handoff (spec §7.2, §8.8): bounded queues that wake the service
//! once, not once per item.
//!
//! Background threads (decoding, file reading) [`push`](WakeQueue::push) items; only the
//! push that makes an empty queue non-empty calls the wake function, which posts one
//! `Wake` message to the service. The service does not handle data in `handle(Wake)`; it
//! only notes that a frame is needed. The adapter then calls the service's `tick()` once
//! per frame (Qt: frame timer; CLI: its loop), and `tick()` [`drain`](WakeQueue::drain)s
//! every queue and applies the data in one go, merging list changes per frame.
//!
//! When full, the oldest item is dropped (DropOldest) and counted; the count is reported
//! with the next drain (Studio-side drops, spec §8.8).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// A bounded multi-producer queue drained on the service thread. Clones share the queue.
pub struct WakeQueue<T> {
    shared: Arc<Shared<T>>,
}

struct Shared<T> {
    state: Mutex<State<T>>,
    capacity: usize,
    wake: Box<dyn Fn() + Send + Sync>,
}

struct State<T> {
    items: VecDeque<T>,
    /// A wake was sent and the queue has not been drained since.
    woken: bool,
    dropped: u64,
}

/// What [`WakeQueue::drain`] returns.
#[derive(Debug, PartialEq, Eq)]
pub struct Drained<T> {
    /// Items in arrival order.
    pub items: Vec<T>,
    /// Items dropped because the queue was full since the previous drain.
    pub dropped: u64,
}

impl<T> Clone for WakeQueue<T> {
    fn clone(&self) -> WakeQueue<T> {
        WakeQueue { shared: Arc::clone(&self.shared) }
    }
}

impl<T> WakeQueue<T> {
    /// A queue holding at most `capacity` items (at least 1); `wake` posts the service's
    /// `Wake` message.
    pub fn new(capacity: usize, wake: impl Fn() + Send + Sync + 'static) -> WakeQueue<T> {
        let state = State { items: VecDeque::new(), woken: false, dropped: 0 };
        WakeQueue { shared: Arc::new(Shared { state: Mutex::new(state), capacity: capacity.max(1), wake: Box::new(wake) }) }
    }

    /// Adds an item from any thread; wakes the service if it is not woken yet.
    pub fn push(&self, item: T) {
        self.push_counted(item);
    }

    /// [`push`](Self::push), telling whether the oldest item was dropped to make room.
    pub fn push_counted(&self, item: T) -> bool {
        let (wake, dropped) = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            let full = state.items.len() == self.shared.capacity;
            if full {
                state.items.pop_front();
                state.dropped += 1;
            }
            state.items.push_back(item);
            (!std::mem::replace(&mut state.woken, true), full)
        };
        // Outside the lock: the wake function posts to another thread.
        if wake {
            (self.shared.wake)();
        }
        dropped
    }

    /// Takes everything queued (on the service thread, in `tick()`); the next push wakes
    /// again.
    pub fn drain(&self) -> Drained<T> {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.woken = false;
        Drained { items: state.items.drain(..).collect(), dropped: std::mem::take(&mut state.dropped) }
    }

    pub fn len(&self) -> usize {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::channel;
    use std::time::Duration;

    #[derive(Debug, PartialEq)]
    struct Wake;

    #[test]
    fn a_thousand_pushes_wake_once() {
        let (post, rx) = channel();
        let queue = WakeQueue::new(2000, move || post(Wake));
        let producer = queue.clone();
        std::thread::spawn(move || (0..1000).for_each(|i| producer.push(i))).join().unwrap();

        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Wake));
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err(), "only one wake for 1000 pushes");
        let drained = queue.drain();
        assert_eq!((drained.items.len(), drained.dropped), (1000, 0));
        assert_eq!(drained.items[999], 999);

        // After a drain the next push wakes again, once.
        queue.push(1);
        queue.push(2);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Wake));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn full_queues_drop_the_oldest_and_count() {
        let queue = WakeQueue::new(3, || {});
        let dropped: Vec<bool> = (1..=5).map(|i| queue.push_counted(i)).collect();
        assert_eq!(dropped, [false, false, false, true, true]);
        assert_eq!(queue.drain(), Drained { items: vec![3, 4, 5], dropped: 2 });
        assert_eq!(queue.drain(), Drained { items: vec![], dropped: 0 });
    }
}
