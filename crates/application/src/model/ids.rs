//! Opaque ID newtypes (`CLAUDE.md`: IDs are never bare integers or strings).

use std::fmt;
use std::marker::PhantomData;

use serde::{Deserialize, Serialize};

macro_rules! numeric_id {
    ($(#[$doc:meta])* $name:ident, $prefix:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(u64);

        impl NumericId for $name {
            fn from_raw(raw: u64) -> $name {
                $name(raw)
            }

            fn raw(self) -> u64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "-{}"), self.0)
            }
        }
    };
}

macro_rules! string_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(id: impl Into<String>) -> $name {
                $name(id.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

/// A `u64`-backed ID. `from_raw` / `raw` exist for persistence and protocol mapping only.
pub trait NumericId: Copy {
    fn from_raw(raw: u64) -> Self;
    fn raw(self) -> u64;
}

numeric_id!(
    /// A long-running operation (spec §5.3, §7.1): its result arrives as an event.
    OpId,
    "op"
);
numeric_id!(
    /// A subscription held by the Data Engine (one per topic and source, shared by its
    /// consumers, spec §8.8).
    SubscriptionId,
    "sub"
);
numeric_id!(
    /// A Panel instance (spec §11.2); saved in the workspace, unique within it.
    PanelInstanceId,
    "panel"
);

numeric_id!(
    /// An event on the Broker's event bus (spec §5.3).
    EventId,
    "event"
);
numeric_id!(
    /// A data stream handed out through the Broker (spec §5.3): one consumer's view of a
    /// topic.
    StreamId,
    "stream"
);
numeric_id!(
    /// An Agent subscription ConnectionService holds for the Data Engine: one topic of one
    /// connection, opened again in every session.
    TopicLinkId,
    "link"
);
numeric_id!(
    /// An event subscription on the Broker.
    ListenerId,
    "listener"
);

string_id!(
    /// A registered service (spec §5.1): `data.query`, `monitor.alerts`, ...
    ServiceId
);
string_id!(
    /// Ties together what one user action causes, from the UI to the Agent's audit log
    /// (spec §5.3, §14.3).
    CorrelationId
);
string_id!(
    /// A data source (spec §8.2). Stable for the source's configuration (for example
    /// `agent:robot1` or `file:run3`), so Panel bindings in a saved workspace still refer
    /// to it after reopening.
    SourceId
);
string_id!(
    /// The robot a source belongs to (the Agent's configured `robot_id`, spec §6.2).
    RobotId
);
string_id!(
    /// A clock domain (spec §8.5): one robot or one file.
    ClockDomainId
);
string_id!(
    /// A plugin, from its manifest (spec §12.4).
    PluginId
);

/// Hands out increasing IDs, starting at 1.
#[derive(Debug)]
pub struct IdAllocator<T> {
    last: u64,
    _id: PhantomData<T>,
}

impl<T: NumericId> IdAllocator<T> {
    pub fn new() -> IdAllocator<T> {
        IdAllocator { last: 0, _id: PhantomData }
    }

    /// Continues after `last` (for IDs loaded from a workspace).
    pub fn starting_after(last: T) -> IdAllocator<T> {
        IdAllocator { last: last.raw(), _id: PhantomData }
    }

    pub fn allocate(&mut self) -> T {
        self.last += 1;
        T::from_raw(self.last)
    }
}

impl<T: NumericId> Default for IdAllocator<T> {
    fn default() -> IdAllocator<T> {
        IdAllocator::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_allocated_in_order_and_serialize_transparently() {
        let mut ops = IdAllocator::<OpId>::new();
        let (a, b) = (ops.allocate(), ops.allocate());
        assert!(a < b);
        assert_eq!(b.to_string(), "op-2");
        let mut panels = IdAllocator::starting_after(PanelInstanceId::from_raw(41));
        assert_eq!(panels.allocate().raw(), 42);
        assert_eq!(serde_json::to_string(&SourceId::new("agent:robot1")).unwrap(), "\"agent:robot1\"");
        assert_eq!(serde_json::from_str::<PanelInstanceId>("7").unwrap(), PanelInstanceId::from_raw(7));
    }
}
