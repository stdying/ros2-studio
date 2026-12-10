//! Which received payloads stay slices of their buffer (spec §8.8).
//!
//! A `Bytes` slice keeps its whole buffer alive: a gRPC message batch, an MCAP chunk. Decoded
//! messages hold slices of their payload (large arrays, [`PrimitiveArray`](super::PrimitiveArray)),
//! so one small message kept in a cache would pin the whole batch. [`retain`] gives such a
//! payload its own buffer and keeps large payloads, which are most of their buffer anyway, as
//! slices: they are never copied.

use bytes::Bytes;

/// Payloads smaller than this are copied out of a shared buffer: copying them costs about as
/// much as one allocation of the decoded value.
pub const RETAIN_MIN_BYTES: usize = 16 * 1024;

/// A payload stays a slice only if it is at least `1 / RETAIN_MAX_SHARE` of its buffer: a
/// kept slice pins at most this many times its own size.
pub const RETAIN_MAX_SHARE: usize = 4;

/// `payload` as it should be kept, given that it is a slice of a buffer of `buffer_len`
/// bytes: the same slice when it is large and at least a quarter of the buffer, otherwise a
/// copy that pins nothing else.
pub fn retain(payload: Bytes, buffer_len: usize) -> Bytes {
    if keeps_slice(payload.len(), buffer_len) {
        payload
    } else {
        Bytes::copy_from_slice(&payload)
    }
}

/// Whether [`retain`] keeps a payload of `len` bytes in a buffer of `buffer_len` as a slice.
pub fn keeps_slice(len: usize, buffer_len: usize) -> bool {
    len >= RETAIN_MIN_BYTES && len.saturating_mul(RETAIN_MAX_SHARE) >= buffer_len
}

#[cfg(test)]
mod tests {
    use super::*;

    fn within(part: &Bytes, buffer: &Bytes) -> bool {
        let start = buffer.as_ptr() as usize;
        let p = part.as_ptr() as usize;
        p >= start && p + part.len() <= start + buffer.len()
    }

    #[test]
    fn large_parts_stay_slices_small_ones_are_copied() {
        let buffer = Bytes::from(vec![7u8; 1 << 20]);
        let large = retain(buffer.slice(0..300 * 1024), buffer.len());
        assert!(within(&large, &buffer));
        // Large in itself, but a small share of the buffer.
        let share = retain(buffer.slice(0..200 * 1024), buffer.len());
        assert!(!within(&share, &buffer));
        assert_eq!(share, buffer.slice(0..200 * 1024));
        // A small payload alone in a small buffer is copied too: the buffer may be larger
        // than the caller knows.
        let small = Bytes::from(vec![1u8; 1000]);
        assert!(!within(&retain(small.clone(), small.len()), &small));
        assert!(retain(Bytes::new(), 0).is_empty());
    }

    #[test]
    fn the_thresholds() {
        assert!(keeps_slice(RETAIN_MIN_BYTES, RETAIN_MIN_BYTES * 4));
        assert!(!keeps_slice(RETAIN_MIN_BYTES, RETAIN_MIN_BYTES * 4 + 1));
        assert!(!keeps_slice(RETAIN_MIN_BYTES - 1, RETAIN_MIN_BYTES));
        assert!(keeps_slice(usize::MAX, usize::MAX));
    }
}
