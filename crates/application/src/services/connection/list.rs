//! `ConnectionList` (spec §13.2, §13.3): the connections and their states as a list, for
//! the desktop's connection page and status bar.
//!
//! Like the Graph lists it belongs to its view and reaches ConnectionService through a
//! [`ServiceRef`]. Once per frame the adapter calls [`ConnectionList::tick`]: the rows (one
//! per connection, by source ID) are compared with the shown ones and the difference is
//! applied in one go; a state change is a content change of its row, so the rows of a
//! connection that drops and comes back stay put.

use crate::broker::ServiceRef;
use crate::interfaces::connection::{ConnectionInfo, ConnectionService};
use crate::list::sorted;
use crate::list::ListOps;

pub struct ConnectionList {
    connections: ServiceRef<dyn ConnectionService>,
    rows: Vec<ConnectionInfo>,
}

impl ConnectionList {
    /// An empty list; the first [`tick`](Self::tick) fills it.
    pub fn new(connections: ServiceRef<dyn ConnectionService>) -> ConnectionList {
        ConnectionList { connections, rows: Vec::new() }
    }

    pub fn rows(&self) -> &[ConnectionInfo] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn row(&self, index: usize) -> Option<&ConnectionInfo> {
        self.rows.get(index)
    }

    /// Once per frame: shows what changed since the last tick in one go.
    pub fn tick(ops: &mut impl ListOps<ConnectionList>) {
        let list = ops.service();
        // ConnectionService gone (shutting down): keep what is shown.
        let Ok(mut rows) = list.connections.call(|s, _| s.connections()) else { return };
        rows.sort_by(|a, b| a.source_id.cmp(&b.source_id));
        if rows == list.rows {
            return;
        }
        let plan = sorted::plan(&list.rows, rows, |a, b| a.source_id.cmp(&b.source_id), false);
        sorted::apply(ops, plan, |list| &mut list.rows);
    }
}
