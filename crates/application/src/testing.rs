//! Test tools, public so that other crates' service tests can use them (template
//! `testing.rs`):
//! - [`channel`] / [`pump`]: a channel in place of the UI thread's message loop;
//! - [`StrictList`]: a list view that strictly checks the list change protocol;
//! - [`temp_file`]: a file in its own temporary directory;
//! - [`VirtualClock`]: a [`Clock`] whose time only moves when the test says so;
//! - [`ManualExecutor`]: a pool [`Executor`] whose jobs run when the test says so.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use crate::clock::{Clock, TimerFn, TimerId, TimerQueue};
use crate::list::ListOps;
use crate::pool::{run_job, Executor, Job};
use crate::task::Poster;

/// A [`Poster`] for tests: messages go into a channel the test thread reads.
pub fn channel<M: Send + 'static>() -> (Poster<M>, mpsc::Receiver<M>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    (
        Arc::new(move |m| {
            let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(m);
        }),
        rx,
    )
}

/// Handles messages one by one until `step` returns true; panics after 30 seconds.
pub fn pump<M>(rx: &mpsc::Receiver<M>, mut step: impl FnMut(M) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for messages");
        if let Ok(m) = rx.recv_timeout(Duration::from_millis(20)) {
            if step(m) {
                return;
            }
        }
    }
}

/// Writes `body` to a file in a fresh temporary directory and returns its path.
pub fn temp_file(tag: &str, body: &[u8]) -> std::path::PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("ros2studio-test-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).expect("create the temporary directory");
    let path = dir.join("data");
    std::fs::write(&path, body).expect("write the temporary file");
    path
}

/// A strict list view simulator:
/// * begin/end come in pairs and do not nest; ranges lie within the current rows;
/// * at begin, the service still has the view's row count (ranges are counted before the
///   change);
/// * after end, the view's row count equals the service's.
pub struct StrictList<S> {
    pub svc: S,
    pub rows: u64,
    count: fn(&S) -> u64,
    pending: Option<(char, u64, u64)>,
    /// Every change, e.g. "+3..5", "-0..2", "reset", "~4..4".
    pub log: Vec<String>,
}

impl<S> StrictList<S> {
    pub fn new(svc: S, count: fn(&S) -> u64) -> StrictList<S> {
        let rows = count(&svc);
        StrictList { svc, rows, count, pending: None, log: Vec::new() }
    }
}

impl<S> ListOps<S> for StrictList<S> {
    fn service(&self) -> &S {
        &self.svc
    }

    fn mutate(&mut self, f: &mut dyn FnMut(&mut S)) {
        if self.pending.is_some() {
            assert_eq!((self.count)(&self.svc), self.rows, "the service changed before begin: row count differs from the view");
        }
        f(&mut self.svc);
    }

    fn begin_insert(&mut self, first: u64, last: u64) {
        assert!(self.pending.is_none(), "nested begin");
        assert!(first <= self.rows && last >= first, "insert {first}..={last} into {} rows", self.rows);
        self.pending = Some(('+', first, last));
        self.log.push(format!("+{first}..{last}"));
    }

    fn end_insert(&mut self) {
        let (kind, first, last) = self.pending.take().expect("end without begin");
        assert_eq!(kind, '+');
        self.rows += last - first + 1;
        assert_eq!(self.rows, (self.count)(&self.svc), "row count after insert differs");
    }

    fn begin_remove(&mut self, first: u64, last: u64) {
        assert!(self.pending.is_none(), "nested begin");
        assert!(last < self.rows && last >= first, "remove {first}..={last} from {} rows", self.rows);
        self.pending = Some(('-', first, last));
        self.log.push(format!("-{first}..{last}"));
    }

    fn end_remove(&mut self) {
        let (kind, first, last) = self.pending.take().expect("end without begin");
        assert_eq!(kind, '-');
        self.rows -= last - first + 1;
        assert_eq!(self.rows, (self.count)(&self.svc), "row count after remove differs");
    }

    fn begin_reset(&mut self) {
        assert!(self.pending.is_none(), "nested begin");
        self.pending = Some(('r', 0, 0));
        self.log.push("reset".into());
    }

    fn end_reset(&mut self) {
        let (kind, _, _) = self.pending.take().expect("end without begin");
        assert_eq!(kind, 'r');
        self.rows = (self.count)(&self.svc);
    }

    fn changed(&mut self, first: u64, last: u64) {
        assert!(self.pending.is_none(), "changed inside begin/end");
        assert!(last < self.rows && first <= last, "changed {first}..={last} in {} rows", self.rows);
        self.log.push(format!("~{first}..{last}"));
    }
}

/// A [`Clock`] for tests: time stands still until [`advance`](Self::advance), which fires
/// the timers that fall due, in due-time order, on the calling thread.
#[derive(Default)]
pub struct VirtualClock {
    state: Mutex<VirtualState>,
}

#[derive(Default)]
struct VirtualState {
    now: Duration,
    /// Wall time at `now == 0`.
    wall_origin_ns: i64,
    queue: TimerQueue,
}

impl VirtualClock {
    /// A clock at monotonic time 0 whose wall clock reads `wall_ns` then.
    pub fn new(wall_ns: i64) -> VirtualClock {
        VirtualClock { state: Mutex::new(VirtualState { wall_origin_ns: wall_ns, ..VirtualState::default() }) }
    }

    /// Moves time forward by `by`, firing every timer due by then (including timers that
    /// fired callbacks schedule within the window). Returns how many fired.
    pub fn advance(&self, by: Duration) -> usize {
        let target = self.lock().now.saturating_add(by);
        let mut fired = 0;
        loop {
            let next = {
                let mut state = self.lock();
                let next = state.queue.pop_due(target);
                if let Some((due, _)) = &next {
                    // Callbacks observe the time they were due at.
                    state.now = state.now.max(*due);
                }
                next
            };
            match next {
                // Run without the lock: the callback may schedule or cancel timers.
                Some((_, fire)) => {
                    fire();
                    fired += 1;
                }
                None => break,
            }
        }
        self.lock().now = target;
        fired
    }

    /// Number of timers waiting to fire.
    pub fn pending(&self) -> usize {
        self.lock().queue.len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VirtualState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Clock for VirtualClock {
    fn now(&self) -> Duration {
        self.lock().now
    }

    fn wall_ns(&self) -> i64 {
        let state = self.lock();
        state.wall_origin_ns.saturating_add(i64::try_from(state.now.as_nanos()).unwrap_or(i64::MAX))
    }

    fn schedule(&self, delay: Duration, fire: TimerFn) -> TimerId {
        let mut state = self.lock();
        let due = state.now.saturating_add(delay);
        state.queue.push(due, fire)
    }

    fn cancel(&self, id: TimerId) -> bool {
        self.lock().queue.cancel(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::post_after;

    #[test]
    fn virtual_timers_fire_only_when_time_advances() {
        let clock = Arc::new(VirtualClock::new(1_000));
        let (post, rx) = channel::<&str>();
        post_after(clock.as_ref(), Duration::from_secs(3), post.clone(), "3s");
        post_after(clock.as_ref(), Duration::from_secs(1), post.clone(), "1s");
        let cancelled = post_after(clock.as_ref(), Duration::from_secs(2), post.clone(), "2s");
        // Same due time: first scheduled fires first.
        post_after(clock.as_ref(), Duration::from_secs(3), post.clone(), "3s-second");
        assert!(clock.cancel(cancelled));
        assert_eq!(clock.pending(), 3);

        assert_eq!(clock.advance(Duration::from_millis(999)), 0);
        assert!(rx.try_recv().is_err());
        assert_eq!(clock.advance(Duration::from_millis(1)), 1);
        assert_eq!(rx.try_recv(), Ok("1s"));
        assert_eq!(clock.advance(Duration::from_secs(5)), 2);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["3s", "3s-second"]);
        assert_eq!(clock.now(), Duration::from_secs(6));
        assert_eq!(clock.wall_ns(), 1_000 + 6_000_000_000);
        assert_eq!(clock.pending(), 0);
    }

    #[test]
    fn timers_scheduled_by_timers_fire_within_the_same_advance() {
        // A backoff chain: each firing schedules the next attempt at double the delay.
        let clock = Arc::new(VirtualClock::default());
        let fired = Arc::new(Mutex::new(Vec::new()));
        fn attempt(clock: Arc<VirtualClock>, fired: Arc<Mutex<Vec<Duration>>>, delay: Duration) {
            let (c, f) = (Arc::clone(&clock), Arc::clone(&fired));
            clock.schedule(
                delay,
                Box::new(move || {
                    f.lock().unwrap().push(c.now());
                    if delay < Duration::from_secs(8) {
                        attempt(Arc::clone(&c), f, delay * 2);
                    }
                }),
            );
        }
        attempt(Arc::clone(&clock), Arc::clone(&fired), Duration::from_secs(1));
        assert_eq!(clock.advance(Duration::from_secs(10)), 3);
        let secs: Vec<u64> = fired.lock().unwrap().iter().map(|d| d.as_secs()).collect();
        // Fired at 1, 1+2, 1+2+4; the 8 s attempt is due at 15 s.
        assert_eq!(secs, [1, 3, 7]);
        assert_eq!(clock.pending(), 1);
        assert_eq!(clock.advance(Duration::from_secs(5)), 1);
        assert_eq!(fired.lock().unwrap().last(), Some(&Duration::from_secs(15)));
    }
}

/// An [`Executor`] for tests: jobs wait until [`run`](Self::run) runs them on the calling
/// thread, so what a pool would do concurrently happens at a point the test chooses.
#[derive(Default)]
pub struct ManualExecutor {
    jobs: Mutex<Vec<Arc<dyn Job>>>,
}

impl ManualExecutor {
    pub fn new() -> Arc<ManualExecutor> {
        Arc::default()
    }

    /// Runs queued jobs (and the jobs they queue) until none is left; returns how many runs.
    pub fn run(self: &Arc<Self>) -> usize {
        let mut runs = 0;
        loop {
            let jobs = std::mem::take(&mut *self.jobs.lock().unwrap_or_else(|e| e.into_inner()));
            if jobs.is_empty() {
                return runs;
            }
            for job in jobs {
                run_job(self.as_ref(), job);
                runs += 1;
            }
        }
    }

    /// Jobs waiting to run.
    pub fn queued(&self) -> usize {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl Executor for ManualExecutor {
    fn execute(&self, job: Arc<dyn Job>) {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).push(job);
    }
}
