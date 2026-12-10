//! msg/srv definition parsing and the type tree (spec §8.3, §6.8).
//!
//! The input is the full definition text that the Agent (`GetTypeDefinition`), MCAP
//! (`ros2msg` schemas) and rosbag2 provide: the definition of the type, then the
//! definition of every type it depends on. [`TypeRegistry`] parses such texts into
//! resolved [`MessageType`] / [`ServiceType`] trees; [`FieldPath`] addresses fields inside
//! them for Panel bindings, queries and monitor rules.
//!
//! Not supported: `.idl` definitions (`ros2idl`), actions.

mod error;
mod parse;
mod path;
mod registry;
mod types;

pub use error::{DefinitionError, SyntaxError};
pub use path::{FieldPath, PathError, PathSegment};
pub use registry::TypeRegistry;
pub use types::{Array, Constant, DefaultValue, ElementType, Field, FieldType, MessageType, Primitive, ServiceType, TypeName, Value};

/// Maximum nesting of message types below a root. Real ROS types nest well under 20
/// levels; the limit protects against hostile definition texts.
pub const MAX_DEPTH: usize = 64;

/// Largest definition text accepted, in bytes (the Agent sends at most 1 MiB).
pub const MAX_TEXT_BYTES: usize = 4 << 20;

/// Most message types one [`TypeRegistry`] holds.
pub const MAX_TYPES: usize = 16_384;

/// Most values the default message of one type may consist of: fixed-size arrays multiply
/// (`Inner[1000]` of `float64[9]` ...). As many as one decoded message may hold
/// (`DecodeLimits::max_values`); a larger type could be neither decoded nor built.
pub const MAX_DEFAULT_VALUES: u64 = 1 << 21;

/// Most bytes of primitive data in the default message of one type (`uint8[N]` ...).
pub const MAX_DEFAULT_BYTES: u64 = 256 << 20;
