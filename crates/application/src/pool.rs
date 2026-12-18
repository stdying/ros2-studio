//! Worker pools for background work that is not I/O (spec §7.2: the decode pool; the file
//! and plugin pools follow the same shape).
//!
//! A pool runs [`Job`]s. A job is queued at most once at a time: whoever has work for it
//! calls [`schedule`] (`Arc<J>` with a [`Scheduled`] flag), and the job drains everything
//! that is pending before it finishes, so a burst of work queues the job once. The
//! queue is therefore bounded by the number of jobs alive, not by the amount of work, and
//! the work of one job runs in order on one thread at a time while different jobs run in
//! parallel (one subscription's messages are decoded in order).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// Work a pool runs; [`schedule`] queues it.
pub trait Job: Send + Sync {
    /// The flag that keeps the job queued at most once.
    fn scheduled(&self) -> &Scheduled;

    /// Does what is pending.
    fn run(&self);

    /// Work is pending (asked after the run, once the job no longer counts as scheduled,
    /// so work that arrived during the run is not left behind).
    fn has_pending(&self) -> bool;
}

/// Where jobs run: a [`ThreadPool`], or `testing::ManualExecutor` in tests.
pub trait Executor: Send + Sync {
    fn execute(&self, job: Arc<dyn Job>);
}

/// Whether a job is queued or running.
#[derive(Debug, Default)]
pub struct Scheduled(AtomicBool);

/// Queues `job` on `executor` unless it is queued or running already; in that case the
/// running job picks the new work up (see [`Job::run`]).
pub fn schedule(executor: &dyn Executor, job: Arc<dyn Job>) {
    if !job.scheduled().0.swap(true, Ordering::AcqRel) {
        executor.execute(job);
    }
}

/// Runs a queued job once and releases it; queues it again if work is pending.
///
/// The flag is cleared before looking for pending work: work queued before that is seen
/// here, work queued after it schedules the job itself. A panicking run is contained (no
/// panic crosses a thread boundary); the job stays usable.
pub fn run_job(executor: &dyn Executor, job: Arc<dyn Job>) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run()));
    job.scheduled().0.store(false, Ordering::Release);
    if job.has_pending() {
        schedule(executor, job);
    }
}

/// Runs `work` once on `executor` (opening a file, a query): a job that is done after
/// one run.
pub fn execute_once(executor: &dyn Executor, work: impl FnOnce() + Send + 'static) {
    schedule(executor, Arc::new(Once { scheduled: Scheduled::default(), work: Mutex::new(Some(Box::new(work))) }));
}

type Work = Box<dyn FnOnce() + Send>;

struct Once {
    scheduled: Scheduled,
    work: Mutex<Option<Work>>,
}

impl Job for Once {
    fn scheduled(&self) -> &Scheduled {
        &self.scheduled
    }

    fn run(&self) {
        let work = self.work.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(work) = work {
            work();
        }
    }

    fn has_pending(&self) -> bool {
        false
    }
}

/// A fixed number of named threads running [`Job`]s. Dropping the last clone stops the
/// threads once the queued jobs are done.
#[derive(Clone)]
pub struct ThreadPool {
    shared: Arc<Shared>,
    _stop: Arc<StopOnDrop>,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

struct Queue {
    /// At most one entry per live job (see the module documentation).
    jobs: VecDeque<Arc<dyn Job>>,
    stop: bool,
}

struct StopOnDrop(Arc<Shared>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.queue.lock().unwrap_or_else(|e| e.into_inner()).stop = true;
        self.0.ready.notify_all();
    }
}

impl ThreadPool {
    /// `threads` workers (at least 1) named `<name>-<n>`.
    pub fn new(name: &str, threads: usize) -> std::io::Result<ThreadPool> {
        let shared = Arc::new(Shared { queue: Mutex::new(Queue { jobs: VecDeque::new(), stop: false }), ready: Condvar::new() });
        let pool = ThreadPool { shared: Arc::clone(&shared), _stop: Arc::new(StopOnDrop(Arc::clone(&shared))) };
        for n in 0..threads.max(1) {
            let worker = WorkerHandle { shared: Arc::clone(&shared), pool: pool.weak() };
            std::thread::Builder::new().name(format!("{name}-{n}")).spawn(move || worker.run())?;
        }
        Ok(pool)
    }

    /// A handle for the workers: it queues jobs again without keeping the pool alive.
    fn weak(&self) -> Requeue {
        Requeue(Arc::clone(&self.shared))
    }
}

impl Executor for ThreadPool {
    fn execute(&self, job: Arc<dyn Job>) {
        self.weak().execute(job);
    }
}

/// Queues jobs on a pool's queue (what workers use to queue a job again).
struct Requeue(Arc<Shared>);

impl Executor for Requeue {
    fn execute(&self, job: Arc<dyn Job>) {
        let mut queue = self.0.queue.lock().unwrap_or_else(|e| e.into_inner());
        if !queue.stop {
            queue.jobs.push_back(job);
            self.0.ready.notify_one();
        }
    }
}

struct WorkerHandle {
    shared: Arc<Shared>,
    pool: Requeue,
}

impl WorkerHandle {
    fn run(self) {
        loop {
            let job = {
                let mut queue = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(job) = queue.jobs.pop_front() {
                        break job;
                    }
                    if queue.stop {
                        return;
                    }
                    queue = self.shared.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
                }
            };
            run_job(&self.pool, job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    /// Appends pending numbers to `done` in order; `running` catches overlapping runs.
    #[derive(Default)]
    struct Counter {
        scheduled: Scheduled,
        pending: Mutex<Vec<u32>>,
        done: Mutex<Vec<u32>>,
        running: AtomicUsize,
        overlaps: AtomicUsize,
        /// Queued at the very end of the next run, after it took its work.
        arrives_late: Mutex<Option<u32>>,
    }

    impl Job for Counter {
        fn scheduled(&self) -> &Scheduled {
            &self.scheduled
        }

        fn run(&self) {
            if self.running.fetch_add(1, Ordering::SeqCst) > 0 {
                self.overlaps.fetch_add(1, Ordering::SeqCst);
            }
            let work: Vec<u32> = std::mem::take(&mut *self.pending.lock().unwrap());
            assert!(!work.contains(&u32::MAX), "poisoned work");
            std::thread::sleep(Duration::from_micros(50));
            self.done.lock().unwrap().extend(work);
            self.running.fetch_sub(1, Ordering::SeqCst);
            if let Some(late) = self.arrives_late.lock().unwrap().take() {
                // A producer queues work; the job still counts as scheduled, so its
                // `schedule` call does nothing.
                self.pending.lock().unwrap().push(late);
            }
        }

        fn has_pending(&self) -> bool {
            !self.pending.lock().unwrap().is_empty()
        }
    }

    fn wait(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn one_job_runs_its_work_in_order_and_never_twice_at_once() {
        let pool = ThreadPool::new("test", 4).unwrap();
        let jobs: Vec<Arc<Counter>> = (0..3).map(|_| Arc::default()).collect();
        let producers: Vec<_> = jobs
            .iter()
            .map(|job| {
                let (job, pool) = (Arc::clone(job), pool.clone());
                std::thread::spawn(move || {
                    for i in 0..2000 {
                        job.pending.lock().unwrap().push(i);
                        schedule(&pool, job.clone());
                    }
                })
            })
            .collect();
        producers.into_iter().for_each(|p| p.join().unwrap());
        for job in &jobs {
            wait("all work", || job.done.lock().unwrap().len() == 2000);
            assert_eq!(*job.done.lock().unwrap(), (0..2000).collect::<Vec<_>>());
            assert_eq!(job.overlaps.load(Ordering::SeqCst), 0);
        }
        // Bounded: never more queue entries than jobs.
        assert!(pool.shared.queue.lock().unwrap().jobs.len() <= jobs.len());
    }

    /// Work queued while the job is finishing its run is not left behind (the run saw an
    /// empty queue, the producer saw the job still scheduled).
    #[test]
    fn work_arriving_as_a_run_ends_is_picked_up() {
        let executor = crate::testing::ManualExecutor::new();
        let job: Arc<Counter> = Arc::default();
        job.pending.lock().unwrap().push(1);
        *job.arrives_late.lock().unwrap() = Some(2);
        schedule(executor.as_ref(), job.clone());
        assert_eq!(executor.run(), 2, "run again for the late work");
        assert_eq!(*job.done.lock().unwrap(), [1, 2]);
    }

    #[test]
    fn a_panicking_run_leaves_the_job_usable() {
        let pool = ThreadPool::new("panic", 1).unwrap();
        let job: Arc<Counter> = Arc::default();
        job.pending.lock().unwrap().push(u32::MAX);
        schedule(&pool, job.clone());
        wait("the panicking run", || !job.scheduled.0.load(Ordering::SeqCst) && job.pending.lock().unwrap().is_empty());
        job.running.store(0, Ordering::SeqCst);
        job.pending.lock().unwrap().push(3);
        schedule(&pool, job.clone());
        wait("the next run", || *job.done.lock().unwrap() == [3]);
    }

    #[test]
    fn dropping_the_pool_stops_its_threads() {
        let pool = ThreadPool::new("stop", 2).unwrap();
        let job: Arc<Counter> = Arc::default();
        let shared = Arc::downgrade(&pool.shared);
        job.pending.lock().unwrap().push(1);
        schedule(&pool, job.clone());
        wait("the job", || job.done.lock().unwrap().len() == 1);
        drop(pool);
        // The workers hold the shared state until they exit.
        wait("the workers to exit", || shared.strong_count() == 0);
    }
}
