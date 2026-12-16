//! A bounded, append-only list merged per frame (spec §7.2, §13.3): high-frequency rows
//! (Topic messages, log lines) are [`push`](RingList::push)ed as they are drained, and
//! [`commit`] shows them once per `tick()` with at most **one removal at the head and one
//! insertion at the tail**, or a Reset when that would not pay off.
//!
//! - The list keeps the last `capacity` items; older ones fall off the head.
//! - A filter selects the rows shown; the items it hides are kept, so switching the filter
//!   shows the history under the new one (a Reset).
//! - While paused, rows do not move (the visible region is stable): new items wait, at most
//!   `capacity` of them (the oldest are dropped and counted). Resuming is a Reset.
//! - A frame that replaces the whole history (at least `capacity` new items) is a Reset.
//! - Optionally the items also have a weight (their bytes, [`with_weight`](RingList::with_weight)):
//!   the history and the waiting items each stay within `max_weight` the same way, except
//!   that the newest item always stays.

use std::collections::VecDeque;

use super::{run, ListChange, ListOps};

/// Which items are shown.
pub type RingFilter<T> = Box<dyn Fn(&T) -> bool>;

pub struct RingList<T> {
    capacity: usize,
    /// The last `capacity` items; `history[k]` has sequence number `first_seq + k`.
    history: VecDeque<T>,
    first_seq: u64,
    /// Sequence numbers of the shown items, ascending.
    rows: VecDeque<u64>,
    /// Pushed since the last commit.
    pending: VecDeque<T>,
    filter: Option<RingFilter<T>>,
    paused: bool,
    /// The next commit is a Reset (resume, filter, clear).
    reset: bool,
    /// The next Reset forgets the history ([`clear`](RingList::clear)).
    cleared: bool,
    /// Items dropped before they were shown: pending overflow (paused, or more than
    /// `capacity` items in one frame).
    dropped: u64,
    weight: Option<Weight<T>>,
}

/// The weight limit of a [`RingList`] and what its items weigh now.
struct Weight<T> {
    weigh: fn(&T) -> u64,
    max: u64,
    history: u64,
    pending: u64,
}

/// What the next [`commit`] does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RingPlan {
    Unchanged,
    Reset,
    /// Remove `remove` rows at the head, then append `insert` rows.
    Edit {
        remove: usize,
        insert: usize,
    },
}

impl<T> RingList<T> {
    /// A list of at most `capacity` (at least 1) items.
    pub fn new(capacity: usize) -> RingList<T> {
        RingList {
            capacity: capacity.max(1),
            history: VecDeque::new(),
            first_seq: 0,
            rows: VecDeque::new(),
            pending: VecDeque::new(),
            filter: None,
            paused: false,
            reset: false,
            cleared: false,
            dropped: 0,
            weight: None,
        }
    }

    /// A list of at most `capacity` items weighing at most `max_weight` together (the
    /// newest item stays whatever it weighs). `weigh` must give an item the same weight
    /// every time.
    pub fn with_weight(capacity: usize, max_weight: u64, weigh: fn(&T) -> u64) -> RingList<T> {
        RingList { weight: Some(Weight { weigh, max: max_weight, history: 0, pending: 0 }), ..RingList::new(capacity) }
    }

    /// What the kept and the waiting items weigh (0 without a weight limit).
    pub fn weight(&self) -> u64 {
        self.weight.as_ref().map_or(0, |w| w.history + w.pending)
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Queues an item for the next commit; does not change the rows.
    pub fn push(&mut self, item: T) {
        if self.pending.len() == self.capacity {
            self.pop_pending();
        }
        if let Some(w) = &mut self.weight {
            w.pending += (w.weigh)(&item);
        }
        self.pending.push_back(item);
        while self.pending.len() > 1 && self.weight.as_ref().is_some_and(|w| w.pending > w.max) {
            self.pop_pending();
        }
    }

    fn pop_pending(&mut self) {
        if let Some(item) = self.pending.pop_front() {
            if let Some(w) = &mut self.weight {
                w.pending -= (w.weigh)(&item);
            }
            self.dropped += 1;
        }
    }

    fn pop_history(&mut self) {
        if let Some(item) = self.history.pop_front() {
            if let Some(w) = &mut self.weight {
                w.history -= (w.weigh)(&item);
            }
            self.first_seq += 1;
        }
    }

    /// The oldest items the next absorption of the pending ones evicts: what exceeds the
    /// capacity, then what exceeds the weight. At most the whole history (the pending items
    /// are within both limits, or a single one).
    fn evictions(&self) -> usize {
        let total = self.history.len() + self.pending.len();
        let mut evict = total.saturating_sub(self.capacity);
        if let Some(w) = &self.weight {
            let item = |k: usize| self.history.get(k).or_else(|| self.pending.get(k - self.history.len()));
            let mut weight = w.history + w.pending - (0..evict).filter_map(item).map(w.weigh).sum::<u64>();
            while weight > w.max && evict + 1 < total {
                weight -= item(evict).map_or(0, w.weigh);
                evict += 1;
            }
        }
        evict
    }

    /// Rows shown.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Shown row `index`.
    pub fn row(&self, index: usize) -> Option<&T> {
        let seq = *self.rows.get(index)?;
        self.history.get(usize::try_from(seq - self.first_seq).ok()?)
    }

    /// Items waiting for the next commit.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Items dropped before they could be shown, since the list was made.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Stops moving the rows until [`resume`](Self::resume).
    pub fn pause(&mut self) {
        self.paused = true;
    }

    /// Shows what arrived meanwhile with the next commit (a Reset).
    pub fn resume(&mut self) {
        if self.paused {
            self.paused = false;
            self.reset = true;
        }
    }

    /// Shows only the items `filter` accepts (`None`: all) from the next commit on (a
    /// Reset, also while paused).
    pub fn set_filter(&mut self, filter: Option<RingFilter<T>>) {
        self.filter = filter;
        self.reset = true;
    }

    /// Forgets every item so far with the next commit (a Reset). The rows stay readable
    /// until then: they change only inside the Reset.
    pub fn clear(&mut self) {
        // Not shown yet: safe to drop now.
        self.pending.clear();
        if let Some(w) = &mut self.weight {
            w.pending = 0;
        }
        self.cleared = true;
        self.reset = true;
    }

    fn shown(&self, item: &T) -> bool {
        self.filter.as_ref().is_none_or(|f| f(item))
    }

    /// What the next commit does (read-only).
    pub fn plan(&self) -> RingPlan {
        if self.reset {
            return RingPlan::Reset;
        }
        if self.paused || self.pending.is_empty() {
            return RingPlan::Unchanged;
        }
        let n = self.pending.len();
        let evicted = self.evictions();
        if evicted >= self.history.len() && !self.history.is_empty() || n >= self.capacity {
            return RingPlan::Reset;
        }
        let new_first = self.first_seq + evicted as u64;
        let remove = self.rows.iter().take_while(|&&seq| seq < new_first).count();
        let insert = self.pending.iter().filter(|item| self.shown(item)).count();
        // Both 0 when only hidden items came: they still enter the history, silently.
        RingPlan::Edit { remove, insert }
    }

    /// Moves the pending items into the history, evicting from the head.
    fn absorb_pending(&mut self, shown: bool) {
        while let Some(item) = self.pending.pop_front() {
            if self.history.len() == self.capacity {
                self.pop_history();
            }
            if let Some(w) = &mut self.weight {
                let weight = (w.weigh)(&item);
                w.pending -= weight;
                w.history += weight;
            }
            let seq = self.first_seq + self.history.len() as u64;
            if shown && self.shown(&item) {
                self.rows.push_back(seq);
            }
            self.history.push_back(item);
            while self.history.len() > 1 && self.weight.as_ref().is_some_and(|w| w.history > w.max) {
                self.pop_history();
            }
        }
        while self.rows.front().is_some_and(|&seq| seq < self.first_seq) {
            self.rows.pop_front();
        }
    }

    fn apply_reset(&mut self) {
        self.reset = false;
        if std::mem::take(&mut self.cleared) {
            self.first_seq += self.history.len() as u64;
            self.history.clear();
            if let Some(w) = &mut self.weight {
                w.history = 0;
            }
        }
        if !self.paused {
            self.absorb_pending(false);
        }
        self.rows = (0..self.history.len()).filter(|&k| self.shown(&self.history[k])).map(|k| self.first_seq + k as u64).collect();
    }

    /// Evicts what the head removal announced: the history makes room for the pending
    /// items, and the rows of evicted items go.
    fn apply_remove(&mut self, remove: usize) {
        for _ in 0..self.evictions() {
            self.pop_history();
        }
        self.rows.drain(..remove);
    }
}

/// Shows what was pushed since the last call: at most one head removal and one tail
/// insertion, or one Reset. `ring` reaches the service's list.
pub fn commit<S, T>(ops: &mut impl ListOps<S>, ring: fn(&S) -> &RingList<T>, ring_mut: fn(&mut S) -> &mut RingList<T>) -> RingPlan {
    let plan = ring(ops.service()).plan();
    match plan {
        RingPlan::Unchanged => {}
        RingPlan::Reset => run(ops, ListChange::Reset, |s| ring_mut(s).apply_reset()),
        RingPlan::Edit { remove, insert } => {
            if remove > 0 {
                run(ops, ListChange::Remove { first: 0, last: remove as u64 - 1 }, |s| ring_mut(s).apply_remove(remove));
            } else {
                // Nothing shown is evicted: make room without a list change.
                ops.mutate(&mut |s| ring_mut(s).apply_remove(0));
            }
            if insert > 0 {
                let first = ring(ops.service()).len() as u64;
                run(ops, ListChange::Insert { first, last: first + insert as u64 - 1 }, |s| ring_mut(s).absorb_pending(true));
            } else {
                ops.mutate(&mut |s| ring_mut(s).absorb_pending(true));
            }
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::clock::{post_after, Clock};
    use crate::testing::{channel, StrictList, VirtualClock};
    use crate::wake::WakeQueue;

    const COUNT: fn(&RingList<u32>) -> u64 = |r| r.len() as u64;

    fn ring(r: &RingList<u32>) -> &RingList<u32> {
        r
    }

    fn ring_mut(r: &mut RingList<u32>) -> &mut RingList<u32> {
        r
    }

    fn view(capacity: usize) -> StrictList<RingList<u32>> {
        StrictList::new(RingList::new(capacity), COUNT)
    }

    fn rows(list: &StrictList<RingList<u32>>) -> Vec<u32> {
        (0..list.svc.len()).map(|k| *list.svc.row(k).unwrap()).collect()
    }

    /// Pushes `items` and commits; returns the view log of this frame.
    fn frame(list: &mut StrictList<RingList<u32>>, items: impl IntoIterator<Item = u32>) -> Vec<String> {
        items.into_iter().for_each(|i| list.svc.push(i));
        list.log.clear();
        commit(list, ring, ring_mut);
        std::mem::take(&mut list.log)
    }

    #[test]
    fn appends_at_the_tail_and_evicts_at_the_head() {
        let mut list = view(5);
        assert_eq!(frame(&mut list, [1, 2, 3]), ["+0..2"]);
        assert_eq!(frame(&mut list, [4, 5, 6, 7]), ["-0..1", "+1..4"]);
        assert_eq!(rows(&list), [3, 4, 5, 6, 7]);
        assert!(frame(&mut list, []).is_empty());
        // A frame with the whole capacity replaces everything.
        assert_eq!(frame(&mut list, 10..16), ["reset"]);
        assert_eq!(rows(&list), [11, 12, 13, 14, 15]);
        assert_eq!(list.svc.dropped(), 1);
        // A frame evicting every older item resets as well.
        let mut list = view(4);
        frame(&mut list, [1, 2]);
        assert_eq!(frame(&mut list, [3, 4, 5]), ["-0..0", "+1..3"]);
        assert_eq!(frame(&mut list, [6, 7, 8]), ["-0..2", "+1..3"]);
        assert_eq!(frame(&mut list, [9, 10, 11, 12]), ["reset"]);
        assert_eq!(rows(&list), [9, 10, 11, 12]);
    }

    #[test]
    fn the_filter_hides_rows_and_switching_it_resets() {
        let mut list = view(6);
        list.svc.set_filter(Some(Box::new(|i: &u32| i.is_multiple_of(2))));
        assert_eq!(frame(&mut list, [1, 2, 3, 4]), ["reset"]);
        assert_eq!(rows(&list), [2, 4]);
        // Hidden items take room in the history too; only shown rows are announced.
        assert!(frame(&mut list, [5, 7]).is_empty());
        assert_eq!(frame(&mut list, [8, 9]), ["-0..0", "+1..1"]);
        assert_eq!(rows(&list), [4, 8]);
        // The new filter applies to the kept history.
        list.svc.set_filter(None);
        assert_eq!(frame(&mut list, []), ["reset"]);
        assert_eq!(rows(&list), [3, 4, 5, 7, 8, 9]);
        list.svc.clear();
        // Until the commit the view still reads the old rows.
        assert_eq!(rows(&list), [3, 4, 5, 7, 8, 9]);
        assert_eq!(frame(&mut list, []), ["reset"]);
        assert!(list.svc.is_empty());
    }

    #[test]
    fn paused_rows_stay_put_and_resuming_resets() {
        let mut list = view(4);
        frame(&mut list, [1, 2, 3]);
        list.svc.pause();
        // Nothing moves, however much arrives; the waiting items are bounded.
        for i in 10..20 {
            assert!(frame(&mut list, [i]).is_empty());
            assert_eq!(rows(&list), [1, 2, 3]);
        }
        assert_eq!((list.svc.pending(), list.svc.dropped()), (4, 6));
        // Switching the filter while paused shows the kept history only.
        list.svc.set_filter(Some(Box::new(|i: &u32| *i != 2)));
        assert_eq!(frame(&mut list, []), ["reset"]);
        assert_eq!(rows(&list), [1, 3]);
        list.svc.resume();
        assert_eq!(frame(&mut list, []), ["reset"]);
        assert_eq!(rows(&list), [16, 17, 18, 19]);
        assert_eq!(list.svc.pending(), 0);
    }

    #[test]
    fn the_weight_limit_evicts_like_the_capacity() {
        // Items weigh their value; at most 10 together, at most 10 items.
        let weigh: fn(&u32) -> u64 = |i| u64::from(*i);
        let mut list = StrictList::new(RingList::with_weight(10, 10, weigh), COUNT);
        assert_eq!(frame(&mut list, [1, 2, 3]), ["+0..2"]);
        assert_eq!(frame(&mut list, [4]), ["+3..3"]);
        assert_eq!(list.svc.weight(), 10);
        // 5 more: 1, 2 and 3 go.
        assert_eq!(frame(&mut list, [5]), ["-0..2", "+1..1"]);
        assert_eq!(rows(&list), [4, 5]);
        // Heavier than the limit on its own: it stays, alone.
        assert_eq!(frame(&mut list, [30]), ["reset"]);
        assert_eq!((rows(&list), list.svc.weight()), (vec![30], 30));
        assert_eq!(frame(&mut list, [2]), ["reset"]);
        assert_eq!(rows(&list), [2]);
        // Paused: the waiting items keep within the weight too, dropping the oldest.
        list.svc.pause();
        for i in [6, 3, 4] {
            assert!(frame(&mut list, [i]).is_empty());
        }
        assert_eq!((list.svc.pending(), list.svc.dropped(), list.svc.weight()), (2, 1, 2 + 3 + 4));
        list.svc.resume();
        assert_eq!(frame(&mut list, []), ["reset"]);
        assert_eq!(rows(&list), [2, 3, 4]);
        list.svc.clear();
        frame(&mut list, []);
        assert_eq!((list.svc.len(), list.svc.weight()), (0, 0));
    }

    /// Spec §13.3 / P3-02 acceptance: on a virtual clock, 100 000 appends in one second
    /// through a wake queue give one commit per frame at most (a head removal plus a tail
    /// insertion, or a Reset), and the view never disagrees with the list.
    #[test]
    fn a_hundred_thousand_appends_a_second_commit_once_per_frame() {
        const FRAME: Duration = Duration::from_micros(16_667);
        let clock = Arc::new(VirtualClock::default());
        let (post, rx) = channel::<&str>();
        let wake = post.clone();
        let queue = WakeQueue::new(10_000, move || wake("wake"));
        post_after(clock.as_ref(), FRAME, post.clone(), "frame");
        // Room for three frames: the first ones only append, later ones also evict.
        let mut list = view(5_000);
        let (mut frames, mut wakes, mut busy_frames) = (0, 0, 0);
        for i in 0..100_000u32 {
            queue.push(i);
            // 10 µs per append: one second in total.
            clock.advance(Duration::from_micros(10));
            for msg in rx.try_iter() {
                match msg {
                    // `handle(Wake)` only notes that a frame is due.
                    "wake" => wakes += 1,
                    _ => {
                        frames += 1;
                        for item in queue.drain().items {
                            list.svc.push(item);
                        }
                        list.log.clear();
                        commit(&mut list, ring, ring_mut);
                        match list.log.as_slice() {
                            [] => {}
                            [insert] => assert!(insert.starts_with('+'), "{insert}"),
                            [remove, insert] => assert!(remove.starts_with("-0..") && insert.starts_with('+'), "{remove} {insert}"),
                            more => panic!("more than one commit in a frame: {more:?}"),
                        }
                        busy_frames += usize::from(!list.log.is_empty());
                        post_after(clock.as_ref(), FRAME, post.clone(), "frame");
                    }
                }
            }
        }
        assert_eq!(clock.now(), Duration::from_secs(1));
        assert_eq!(frames, 59);
        assert_eq!(busy_frames, 59);
        // One wake per frame at most: the queue wakes only when it turns non-empty.
        assert!(wakes <= frames + 1, "{wakes} wakes for {frames} frames");
        assert_eq!((list.svc.len(), list.svc.dropped()), (5_000, 0));
        // The view shows the newest items in order.
        let last = *list.svc.row(4_999).unwrap();
        assert_eq!((0..5_000).map(|k| *list.svc.row(k).unwrap()).collect::<Vec<_>>(), ((last - 4_999)..=last).collect::<Vec<_>>());
    }
}
