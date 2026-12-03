//! ROS2 Studio domain layer: pure computation (spec §4.1, §4.3 rule 1).
//!
//! Planned contents: msg/srv definition parsing and type trees, CDR decode/encode,
//! time synchronization algorithms, TF math, the query expression language and
//! monitor rule evaluation.
//!
//! Rules: no dependency on other workspace crates, Qt, Protobuf, async runtimes,
//! networking or Wasmtime. Long-running functions are plain synchronous functions.

// Lets unit tests share `tests/support` with the integration tests.
#[cfg(test)]
extern crate self as ros2studio_domain;

pub mod cdr;
pub mod error;
pub mod msgdef;
