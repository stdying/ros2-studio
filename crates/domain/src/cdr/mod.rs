//! CDR decoding of ROS 2 messages into a dynamic value tree, and encoding back (spec
//! §8.3).
//!
//! A serialized message is what travels between ROS nodes, is recorded by rosbag2
//! and MCAP, and is forwarded by the Agent: a 4-byte encapsulation header followed by an
//! XCDR1 (plain CDR) body. [`decode`] reads either byte order; [`encode`] writes
//! little-endian, as rclcpp does on every supported platform (publishing and Service calls,
//! spec §10.2). The type comes from [`msgdef`](crate::msgdef). Both are plain synchronous
//! functions; a failure only affects that message (spec §14.2-3).

mod decode;
mod encode;
mod error;
pub mod json;
mod retain;
mod value;

pub use decode::{decode, decode_with};
pub use encode::encode;
pub use error::{DecodeError, EncodeError};
pub use retain::{keeps_slice, retain, RETAIN_MAX_SHARE, RETAIN_MIN_BYTES};
pub use value::{DecodedMessage, DecodedValue, PrimitiveArray};

/// Primitive arrays with more elements than this are kept as slices of the received
/// buffer ([`DecodedValue::Primitives`]); byte arrays (`uint8`, `int8`, `byte`, `char`)
/// always are. Shorter arrays (covariances, `CameraInfo.k`) are expanded.
pub const SLICE_THRESHOLD: usize = 64;

/// Limits that bound the work and memory of decoding one message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DecodeLimits {
    /// Maximum number of expanded values (fields and array elements; a sliced primitive
    /// array counts once). The default, about 2 million, keeps one decoded message under
    /// roughly 100 MB.
    pub max_values: usize,
}

impl Default for DecodeLimits {
    fn default() -> DecodeLimits {
        DecodeLimits { max_values: 1 << 21 }
    }
}

#[cfg(test)]
mod samples;
#[cfg(test)]
mod tests;
