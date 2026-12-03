//! Background work: posting results back, progress and cancellation, stale-result
//! detection (spec §7.2; template `task.rs`).

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

pub use tokio_util::sync::CancellationToken;

/// Delivers a message from a background thread to the thread the service lives on.
///
/// | Adapter | Implementation |
/// |---|---|
/// | Qt (cxx-qt) | `Arc::new(move \|m\| { let _ = qt.queue(move \|obj\| obj.handle(m)); })` |
/// | CLI | the main loop's channel |
/// | Tests | [`crate::testing::channel`] |
pub type Poster<M> = Arc<dyn Fn(M) + Send + Sync>;

/// Progress and cancellation of a background task.
#[derive(Default, Debug)]
pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    cancel: AtomicBool,
}

impl Progress {
    pub fn set_total(&self, total: u64) {
        self.total.store(total, Relaxed);
    }

    /// Long-running `domain` functions take a `&AtomicU64` for progress: pass this.
    pub fn done(&self) -> &AtomicU64 {
        &self.done
    }

    /// The cancellation flag to pass to `domain` functions.
    pub fn cancel_flag(&self) -> &AtomicBool {
        &self.cancel
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }

    /// 0..=1; 0 while the total is unknown.
    pub fn fraction(&self) -> f64 {
        let total = self.total.load(Relaxed);
        if total == 0 {
            0.0
        } else {
            (self.done.load(Relaxed) as f64 / total as f64).min(1.0)
        }
    }
}

/// A generation counter: `bump()` when starting new work, tag the work's messages with
/// the returned value, and drop messages for which `is_current` is false.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Generation(u64);

impl Generation {
    pub fn bump(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }

    pub fn current(&self) -> u64 {
        self.0
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.0 == generation
    }
}

/// What a connection-scoped request's messages carry: the connection and request
/// generations it was started under.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Stamp {
    pub connection: u64,
    pub request: u64,
}

/// The outer level of the two-level generations (spec §7.2): one per connection.
///
/// `bump()` when (re)connecting. That cancels the previous connection's token, and with
/// it every request token derived from it, so its streams and calls stop; their late
/// messages fail [`RequestGeneration::is_current`] because the connection changed.
#[derive(Debug, Default)]
pub struct ConnectionGeneration {
    value: u64,
    token: CancellationToken,
}

impl ConnectionGeneration {
    pub fn bump(&mut self) -> u64 {
        self.token.cancel();
        self.token = CancellationToken::new();
        self.value += 1;
        self.value
    }

    pub fn current(&self) -> u64 {
        self.value
    }

    /// Cancelled when the connection generation moves on.
    pub fn token(&self) -> &CancellationToken {
        &self.token
    }

    /// Cancels the current connection's work without starting a new one (disconnect).
    pub fn cancel(&mut self) {
        self.bump();
    }
}

/// The inner level: one per kind of request under a connection (a Graph snapshot, a
/// subscription, ...). Starting a new request of the kind cancels the previous one.
#[derive(Debug, Default)]
pub struct RequestGeneration {
    stamp: Option<Stamp>,
    counter: u64,
    token: CancellationToken,
}

impl RequestGeneration {
    /// Starts a request under `connection`'s current generation: cancels the previous
    /// request and returns the stamp for the new one's messages. Pass
    /// [`token`](Self::token) to the background work.
    pub fn bump(&mut self, connection: &ConnectionGeneration) -> Stamp {
        self.token.cancel();
        self.token = connection.token().child_token();
        self.counter += 1;
        let stamp = Stamp { connection: connection.current(), request: self.counter };
        self.stamp = Some(stamp);
        stamp
    }

    /// Ends the current request without starting another.
    pub fn cancel(&mut self) {
        self.token.cancel();
        self.stamp = None;
    }

    /// Whether a message with `stamp` belongs to the current request of the current
    /// connection.
    pub fn is_current(&self, connection: &ConnectionGeneration, stamp: Stamp) -> bool {
        self.stamp == Some(stamp) && stamp.connection == connection.current()
    }

    /// Cancelled when the request is replaced or ended, or the connection moves on.
    pub fn token(&self) -> &CancellationToken {
        &self.token
    }
}

/// Runs `work` on a background thread, posting `on_progress(fraction)` every `every`
/// while it runs and `on_done(result)` once it finishes.
///
/// The returned [`Progress`] cancels (`cancel()`); `work` should check `cancel_flag()`
/// regularly. Progress messages are only posted while the task runs, so the done message
/// always comes after the last progress message.
pub fn spawn<R, M>(
    post: Poster<M>,
    every: Duration,
    work: impl FnOnce(&Progress) -> R + Send + 'static,
    on_progress: impl Fn(f64) -> M + Send + 'static,
    on_done: impl FnOnce(R) -> M + Send + 'static,
) -> Arc<Progress>
where
    R: Send + 'static,
    M: Send + 'static,
{
    let progress = Arc::new(Progress::default());
    let p = progress.clone();
    std::thread::spawn(move || {
        let finished = AtomicBool::new(false);
        let result = std::thread::scope(|s| {
            let (finished, p, post) = (&finished, &p, &post);
            // on_progress moves into the reporter thread (Send is enough, no Sync needed).
            let reporter = s.spawn(move || {
                while !finished.load(Relaxed) {
                    std::thread::sleep(every);
                    if !finished.load(Relaxed) {
                        post(on_progress(p.fraction()));
                    }
                }
            });
            let r = work(p);
            finished.store(true, Relaxed);
            let _ = reporter.join();
            r
        });
        post(on_done(result));
    });
    progress
}

/// Runs the future `work` on the tokio runtime `rt` and posts `on_done(output)` when it
/// completes (spec §7.2: `RosLink` calls, streams, downloads).
///
/// When `cancel` fires first, `work` is dropped (which cancels its gRPC call or stream)
/// and nothing is posted: cancellation comes from a generation bump, so the result would
/// be stale anyway.
pub fn spawn_async<F, M>(
    rt: &tokio::runtime::Handle,
    cancel: CancellationToken,
    post: Poster<M>,
    work: F,
    on_done: impl FnOnce(F::Output) -> M + Send + 'static,
) where
    F: Future + Send + 'static,
    F::Output: Send,
    M: Send + 'static,
{
    rt.spawn(async move {
        if let Some(output) = cancel.run_until_cancelled(work).await {
            post(on_done(output));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{channel, pump};

    enum Msg {
        P(f64),
        Done(u32),
    }

    #[test]
    fn progress_then_done() {
        let (post, rx) = channel();
        let p = spawn(
            post,
            Duration::from_millis(1),
            |p| {
                p.set_total(10);
                for i in 1..=10 {
                    p.done().store(i, Relaxed);
                    std::thread::sleep(Duration::from_millis(3));
                }
                42u32
            },
            Msg::P,
            Msg::Done,
        );
        let mut fractions = Vec::new();
        let mut done = None;
        pump(&rx, |m| {
            match m {
                Msg::P(f) => fractions.push(f),
                Msg::Done(v) => done = Some(v),
            }
            done.is_some()
        });
        assert_eq!(done, Some(42));
        assert!(!fractions.is_empty());
        assert!(fractions.windows(2).all(|w| w[0] <= w[1]), "progress never decreases");
        assert!(!p.is_cancelled());
    }

    #[test]
    fn cancel_is_visible_to_work() {
        let (post, rx) = channel();
        let p = spawn(
            post,
            Duration::from_millis(5),
            |p| {
                while !p.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                "cancelled"
            },
            |_| None,
            Some,
        );
        p.cancel();
        let mut out = None;
        pump(&rx, |m| {
            if m.is_some() {
                out = m;
            }
            out.is_some()
        });
        assert_eq!(out, Some("cancelled"));
    }

    #[test]
    fn generation() {
        let mut g = Generation::default();
        let a = g.bump();
        let b = g.bump();
        assert!(!g.is_current(a) && g.is_current(b));
    }

    #[test]
    fn two_level_generations_drop_stale_messages() {
        let mut connection = ConnectionGeneration::default();
        let mut graph = RequestGeneration::default();
        let mut subscription = RequestGeneration::default();
        connection.bump();

        let snapshot_1 = graph.bump(&connection);
        let stream_1 = subscription.bump(&connection);
        assert!(graph.is_current(&connection, snapshot_1) && subscription.is_current(&connection, stream_1));

        // A new request of one kind invalidates and cancels only that kind.
        let first_token = graph.token().clone();
        let snapshot_2 = graph.bump(&connection);
        assert!(!graph.is_current(&connection, snapshot_1) && graph.is_current(&connection, snapshot_2));
        assert!(first_token.is_cancelled() && !graph.token().is_cancelled());
        assert!(subscription.is_current(&connection, stream_1));

        // Reconnecting invalidates and cancels every request of the old connection, even
        // those not restarted yet.
        let stream_token = subscription.token().clone();
        connection.bump();
        assert!(!graph.is_current(&connection, snapshot_2) && !subscription.is_current(&connection, stream_1));
        assert!(stream_token.is_cancelled() && graph.token().is_cancelled());
        // Requests restarted under the new connection are current again.
        let stream_2 = subscription.bump(&connection);
        assert_eq!(stream_2.connection, 2);
        assert!(subscription.is_current(&connection, stream_2) && !subscription.token().is_cancelled());

        // Ending a request makes its messages stale.
        subscription.cancel();
        assert!(!subscription.is_current(&connection, stream_2) && subscription.token().is_cancelled());
    }

    #[test]
    fn spawn_async_posts_the_result_or_nothing_when_cancelled() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_time().build().unwrap();
        let (post, rx) = channel::<u32>();

        spawn_async(rt.handle(), CancellationToken::new(), post.clone(), async { 7 }, |v| v);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(7));

        let cancel = CancellationToken::new();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        spawn_async(
            rt.handle(),
            cancel.clone(),
            post,
            async move {
                let _ = started_tx.send(());
                tokio::time::sleep(Duration::from_secs(60)).await;
                1
            },
            |v| v,
        );
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        cancel.cancel();
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err(), "a cancelled task posts nothing");
    }
}
