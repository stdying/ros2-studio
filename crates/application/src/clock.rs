//! Time for the services: monotonic and wall-clock readings, and timers whose firing posts
//! a message (backoff, heartbeat timeouts, debouncing).
//!
//! Services hold an `Arc<dyn Clock>`: [`SystemClock`] in the apps,
//! [`VirtualClock`](crate::testing::VirtualClock) in tests, so timer-driven behaviour is
//! tested without sleeping. This is the services' clock; it has nothing to do with the
//! data timeline (spec §8.4) or ROS time.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::task::Poster;

/// Identifies a scheduled timer.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct TimerId(u64);

/// A timer callback. It runs on a timer thread (or the test thread for the virtual
/// clock), so it should only post a message.
pub type TimerFn = Box<dyn FnOnce() + Send>;

pub trait Clock: Send + Sync {
    /// Monotonic time since an arbitrary, fixed origin.
    fn now(&self) -> Duration;
    /// Wall-clock time in nanoseconds since the Unix epoch.
    fn wall_ns(&self) -> i64;
    /// Runs `fire` once `delay` has passed, unless cancelled first.
    fn schedule(&self, delay: Duration, fire: TimerFn) -> TimerId;
    /// Cancels a timer; `false` if it already fired or was cancelled.
    fn cancel(&self, id: TimerId) -> bool;
}

/// Schedules `msg` to be posted after `delay`.
pub fn post_after<M: Send + 'static>(clock: &dyn Clock, delay: Duration, post: Poster<M>, msg: M) -> TimerId {
    clock.schedule(delay, Box::new(move || post(msg)))
}

/// Timers ordered by due time, then by id (first scheduled first), shared by
/// [`SystemClock`] and the virtual clock.
#[derive(Default)]
pub(crate) struct TimerQueue {
    next_id: u64,
    heap: BinaryHeap<Reverse<(Duration, u64)>>,
    pending: HashMap<u64, TimerFn>,
}

impl TimerQueue {
    pub(crate) fn push(&mut self, due: Duration, fire: TimerFn) -> TimerId {
        self.next_id += 1;
        self.heap.push(Reverse((due, self.next_id)));
        self.pending.insert(self.next_id, fire);
        TimerId(self.next_id)
    }

    /// Live (not fired, not cancelled) timers.
    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn cancel(&mut self, id: TimerId) -> bool {
        self.pending.remove(&id.0).is_some()
    }

    /// The earliest live timer's due time (dropping cancelled entries on the way).
    pub(crate) fn next_due(&mut self) -> Option<Duration> {
        while let Some(Reverse((due, id))) = self.heap.peek().copied() {
            if self.pending.contains_key(&id) {
                return Some(due);
            }
            self.heap.pop();
        }
        None
    }

    /// Removes and returns the earliest live timer if it is due at `now`.
    pub(crate) fn pop_due(&mut self, now: Duration) -> Option<(Duration, TimerFn)> {
        let due = self.next_due()?;
        if due > now {
            return None;
        }
        let Reverse((due, id)) = self.heap.pop()?;
        self.pending.remove(&id).map(|fire| (due, fire))
    }
}

/// The real clock: `Instant` and `SystemTime`, with one timer thread started on first use.
pub struct SystemClock {
    origin: Instant,
    shared: Arc<(Mutex<TimerState>, Condvar)>,
}

#[derive(Default)]
struct TimerState {
    queue: TimerQueue,
    thread_started: bool,
    shutdown: bool,
}

impl SystemClock {
    pub fn new() -> SystemClock {
        SystemClock { origin: Instant::now(), shared: Arc::default() }
    }

    fn start_thread(&self, state: &mut TimerState) {
        if state.thread_started {
            return;
        }
        state.thread_started = true;
        let shared = Arc::clone(&self.shared);
        let origin = self.origin;
        std::thread::Builder::new()
            .name("ros2studio-timers".into())
            .spawn(move || timer_thread(origin, &shared))
            .expect("cannot start the timer thread");
    }
}

impl Default for SystemClock {
    fn default() -> SystemClock {
        SystemClock::new()
    }
}

impl Drop for SystemClock {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        lock.lock().unwrap_or_else(|e| e.into_inner()).shutdown = true;
        wake.notify_all();
    }
}

fn timer_thread(origin: Instant, shared: &(Mutex<TimerState>, Condvar)) {
    let (lock, wake) = shared;
    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if state.shutdown {
            return;
        }
        let now = origin.elapsed();
        if let Some((_, fire)) = state.queue.pop_due(now) {
            // Run the callback without the lock: it may schedule further timers.
            drop(state);
            fire();
            state = lock.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }
        state = match state.queue.next_due() {
            Some(due) => wake.wait_timeout(state, due.saturating_sub(now)).unwrap_or_else(|e| e.into_inner()).0,
            None => wake.wait(state).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    fn wall_ns(&self) -> i64 {
        let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        i64::try_from(since_epoch.as_nanos()).unwrap_or(i64::MAX)
    }

    fn schedule(&self, delay: Duration, fire: TimerFn) -> TimerId {
        let (lock, wake) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        self.start_thread(&mut state);
        let id = state.queue.push(self.now().saturating_add(delay), fire);
        wake.notify_all();
        id
    }

    fn cancel(&self, id: TimerId) -> bool {
        let (lock, wake) = &*self.shared;
        let cancelled = lock.lock().unwrap_or_else(|e| e.into_inner()).queue.cancel(id);
        wake.notify_all();
        cancelled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::channel;

    #[test]
    fn system_timers_fire_in_order_and_can_be_cancelled() {
        let clock = SystemClock::new();
        let (post, rx) = channel::<u32>();
        post_after(&clock, Duration::from_millis(30), post.clone(), 3);
        post_after(&clock, Duration::from_millis(10), post.clone(), 1);
        let cancelled = post_after(&clock, Duration::from_millis(20), post, 2);
        assert!(clock.cancel(cancelled));
        assert!(!clock.cancel(cancelled));
        let got: Vec<u32> = (0..2).map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap()).collect();
        assert_eq!(got, [1, 3]);
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        assert!(clock.wall_ns() > 1_600_000_000_000_000_000);
    }
}
