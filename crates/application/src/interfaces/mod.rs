//! Service interfaces (spec §5.1): the traits services are registered and called
//! through. Implementations live in [`services`](crate::services); services reach each
//! other only through these traits and the Broker.

pub mod connection;
pub mod data;
pub mod graph;
