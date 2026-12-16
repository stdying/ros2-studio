//! The list change protocol, independent of the UI framework (spec §7.2; template
//! `list.rs`).
//!
//! List views (Qt's `QAbstractListModel`, the CLI's printer, ...) need to know which rows
//! were inserted, removed, changed, or that everything was reset. Qt also requires a strict
//! order: **begin (rows counted before the change) → modify the data → end**, and it may
//! read the data back synchronously during "begin".
//!
//! [`run`] encodes that order; adapters implement only the [`ListOps`] primitives. A
//! service first *plans* a change (read-only), then hands the modification to `run` as a
//! closure, so no mutable borrow of the service is held while a primitive runs — which
//! satisfies Qt's re-entrancy constraint. Changes are merged per frame by the services
//! (spec §7.2): a service applies what accumulated since the last `tick()` in one go.
//!
//! Two merging helpers cover the usual lists:
//! - [`sorted`]: lists recomputed as a whole (Node / Topic lists): the difference to the
//!   shown rows as a few removal, insertion and change runs, or a Reset;
//! - [`ring`]: bounded append-only lists (messages, logs): one head removal plus one tail
//!   insertion per frame, or a Reset; pausing keeps the rows still;
//! - [`tree`]: trees shown as flat lists (value trees, the Graph Panel): expanding a row
//!   inserts its children, data changes become change runs.

pub mod ring;
pub mod sorted;
pub mod tree;

/// One list change. Rows are numbered as the list was **before** the change; ranges are
/// inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListChange {
    /// Insert `last - first + 1` rows at `first`.
    Insert { first: u64, last: u64 },
    /// Remove `first..=last`.
    Remove { first: u64, last: u64 },
    /// The contents of `first..=last` changed (row count unchanged).
    Changed { first: u64, last: u64 },
    /// Everything changed.
    Reset,
}

/// Primitives an adapter implements. `S` is the service type.
pub trait ListOps<S> {
    /// Read-only access to the service (the reference ends before the next primitive).
    fn service(&self) -> &S;
    /// Modifies the service; adapters also clear their row caches here.
    fn mutate(&mut self, f: &mut dyn FnMut(&mut S));
    fn begin_insert(&mut self, first: u64, last: u64);
    fn end_insert(&mut self);
    fn begin_remove(&mut self, first: u64, last: u64);
    fn end_remove(&mut self);
    fn begin_reset(&mut self);
    fn end_reset(&mut self);
    fn changed(&mut self, first: u64, last: u64);
}

/// Applies one change following the protocol: begin → modify → end.
pub fn run<S>(ops: &mut impl ListOps<S>, change: ListChange, mut apply: impl FnMut(&mut S)) {
    match change {
        ListChange::Insert { first, last } => {
            ops.begin_insert(first, last);
            ops.mutate(&mut apply);
            ops.end_insert();
        }
        ListChange::Remove { first, last } => {
            ops.begin_remove(first, last);
            ops.mutate(&mut apply);
            ops.end_remove();
        }
        ListChange::Reset => {
            ops.begin_reset();
            ops.mutate(&mut apply);
            ops.end_reset();
        }
        ListChange::Changed { first, last } => {
            ops.mutate(&mut apply);
            ops.changed(first, last);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::StrictList;

    // A closure: `StrictList` needs `fn(&Vec<u32>) -> u64`.
    const ROWS: fn(&Vec<u32>) -> u64 = |v| v.len() as u64;

    #[test]
    fn every_change_kind_follows_the_protocol() {
        let mut list = StrictList::new(vec![1, 2, 3, 4], ROWS);
        run(&mut list, ListChange::Insert { first: 4, last: 5 }, |v| v.extend([5, 6]));
        run(&mut list, ListChange::Remove { first: 0, last: 1 }, |v| {
            v.drain(0..2);
        });
        run(&mut list, ListChange::Changed { first: 0, last: 0 }, |v| v[0] = 30);
        run(&mut list, ListChange::Reset, |v| *v = vec![9]);
        assert_eq!(list.log, ["+4..5", "-0..1", "~0..0", "reset"]);
        assert_eq!((list.rows, list.svc.as_slice()), (1, [9].as_slice()));
    }

    #[test]
    #[should_panic(expected = "row count")]
    fn modifying_more_than_announced_is_caught() {
        let mut list = StrictList::new(vec![1], ROWS);
        run(&mut list, ListChange::Insert { first: 1, last: 1 }, |v| v.extend([2, 3]));
    }
}
