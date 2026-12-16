//! The CLI's list view: Panels keep their rows in Core; after each tick the CLI prints from
//! the service, so the list changes themselves need no output. They are counted, so the CLI
//! can report how many changes one frame made at most (spec §13.3: one commit per frame).

use ros2studio_application::list::ListOps;

/// A view that applies every change and shows nothing by itself.
pub(crate) struct Plain<S> {
    pub(crate) service: S,
    /// List changes (insertions, removals, resets, change runs) since the last `take_changes`.
    changes: usize,
}

impl<S> Plain<S> {
    pub(crate) fn new(service: S) -> Plain<S> {
        Plain { service, changes: 0 }
    }

    /// The changes since the last call.
    pub(crate) fn take_changes(&mut self) -> usize {
        std::mem::take(&mut self.changes)
    }
}

impl<S> ListOps<S> for Plain<S> {
    fn service(&self) -> &S {
        &self.service
    }

    fn mutate(&mut self, f: &mut dyn FnMut(&mut S)) {
        f(&mut self.service);
    }

    fn begin_insert(&mut self, _first: u64, _last: u64) {
        self.changes += 1;
    }
    fn end_insert(&mut self) {}
    fn begin_remove(&mut self, _first: u64, _last: u64) {
        self.changes += 1;
    }
    fn end_remove(&mut self) {}
    fn begin_reset(&mut self) {
        self.changes += 1;
    }
    fn end_reset(&mut self) {}
    fn changed(&mut self, _first: u64, _last: u64) {
        self.changes += 1;
    }
}
