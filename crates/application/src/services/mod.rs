//! Built-in service implementations, one module per service. A service never names
//! another service's module (`cargo xtask check`: `service-isolation`).

pub mod connection;
pub mod data;
pub mod graph;
pub mod panels;
