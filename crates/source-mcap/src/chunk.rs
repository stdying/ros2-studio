//! Chunks: decompression into one buffer of their own, and walking their records.
//!
//! A decompressed chunk is a `Bytes`; the messages read from it are slices of it (not
//! copied one by one), kept or copied out by `domain::cdr::retain`. An uncompressed chunk
//! stays the buffer it was read into.

use std::io::Read;

use bytes::Bytes;
use mcap::records::{op, Record};

use crate::index::RECORD_HEADER;

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Compression {
    None,
    Zstd,
    Lz4,
    Other(String),
}

impl Compression {
    pub(crate) fn of(name: &str) -> Compression {
        match name {
            "" => Compression::None,
            "zstd" => Compression::Zstd,
            "lz4" => Compression::Lz4,
            other => Compression::Other(other.to_owned()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ChunkError {
    /// Not a chunk record, or its content does not match its header (size, CRC).
    Damaged,
    Unsupported(String),
}

/// The records of a chunk with `compression`, `size` bytes when decompressed; checked
/// against `crc` unless it is 0 (not computed by the writer).
pub(crate) fn decompress(compression: &Compression, data: Bytes, size: u64, crc: u32) -> Result<Bytes, ChunkError> {
    let size = usize::try_from(size).map_err(|_| ChunkError::Damaged)?;
    let content = match compression {
        Compression::None => data,
        Compression::Zstd => {
            let out = zstd::bulk::decompress(&data, size).map_err(|_| ChunkError::Damaged)?;
            Bytes::from(out)
        }
        Compression::Lz4 => {
            let mut out = Vec::with_capacity(size);
            // One byte more than announced shows a chunk larger than its header says.
            lz4_flex::frame::FrameDecoder::new(&data[..]).take(size as u64 + 1).read_to_end(&mut out).map_err(|_| ChunkError::Damaged)?;
            Bytes::from(out)
        }
        Compression::Other(name) => return Err(ChunkError::Unsupported(format!("chunk compression `{name}`"))),
    };
    if content.len() != size || (crc != 0 && crc32fast::hash(&content) != crc) {
        return Err(ChunkError::Damaged);
    }
    Ok(content)
}

/// The decompressed records of the chunk record `record` (opcode and length included),
/// whose content must take `size` bytes.
pub(crate) fn load(record: Bytes, size: u64) -> Result<Bytes, ChunkError> {
    let body = record.get(RECORD_HEADER as usize..).ok_or(ChunkError::Damaged)?;
    if record[0] != op::CHUNK {
        return Err(ChunkError::Damaged);
    }
    let Ok(Record::Chunk { header, data }) = mcap::parse_record(op::CHUNK, body) else { return Err(ChunkError::Damaged) };
    if header.uncompressed_size != size {
        return Err(ChunkError::Damaged);
    }
    // The compressed data ends the record: slice it rather than copy it.
    let data_start = record.len() - data.len();
    decompress(&Compression::of(&header.compression), record.slice(data_start..), size, header.uncompressed_crc)
}

/// `(opcode, body offset, body)` of each record in `content`; an error ends it if a
/// record overruns.
pub(crate) fn records(content: &[u8]) -> Records<'_> {
    Records { content, at: 0 }
}

pub(crate) struct Records<'a> {
    content: &'a [u8],
    at: usize,
}

impl<'a> Iterator for Records<'a> {
    type Item = Result<(u8, usize, &'a [u8]), ()>;

    fn next(&mut self) -> Option<Self::Item> {
        let rest = self.content.get(self.at..).filter(|r| !r.is_empty())?;
        let header = rest.get(..RECORD_HEADER as usize);
        let body = header.and_then(|h| {
            let len = usize::try_from(u64::from_le_bytes(h[1..9].try_into().ok()?)).ok()?;
            rest.get(RECORD_HEADER as usize..)?.get(..len)
        });
        match (header, body) {
            (Some(h), Some(body)) => {
                let body_at = self.at + RECORD_HEADER as usize;
                self.at = body_at + body.len();
                Some(Ok((h[0], body_at, body)))
            }
            _ => {
                self.at = self.content.len();
                Some(Err(()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(opcode: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![opcode];
        out.extend_from_slice(&(body.len() as u64).to_le_bytes());
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn records_end_at_an_overrun() {
        let mut content = record(op::MESSAGE, b"abc");
        content.extend(record(op::SCHEMA, b""));
        let all: Vec<_> = records(&content).collect();
        assert_eq!(all, [Ok((op::MESSAGE, 9, &b"abc"[..])), Ok((op::SCHEMA, 21, &b""[..]))]);
        content.extend(&record(op::MESSAGE, b"xyz")[..10]);
        let all: Vec<_> = records(&content).collect();
        assert_eq!(all.len(), 3);
        assert_eq!(all[2], Err(()));
    }

    #[test]
    fn decompression_checks_size_and_crc() {
        let content = Bytes::from_static(b"hello hello hello hello");
        let crc = crc32fast::hash(&content);
        let zstd = Bytes::from(zstd::bulk::compress(&content, 3).unwrap());
        assert_eq!(decompress(&Compression::Zstd, zstd.clone(), content.len() as u64, crc).unwrap(), content);
        assert_eq!(decompress(&Compression::Zstd, zstd.clone(), content.len() as u64, crc ^ 1), Err(ChunkError::Damaged));
        assert_eq!(decompress(&Compression::Zstd, zstd, content.len() as u64 - 1, 0), Err(ChunkError::Damaged));
        let mut lz4 = lz4_flex::frame::FrameEncoder::new(Vec::new());
        std::io::Write::write_all(&mut lz4, &content).unwrap();
        let lz4 = Bytes::from(lz4.finish().unwrap());
        assert_eq!(decompress(&Compression::Lz4, lz4.clone(), content.len() as u64, 0).unwrap(), content);
        assert_eq!(decompress(&Compression::Lz4, lz4, 3, 0), Err(ChunkError::Damaged), "larger than announced");
        let same = decompress(&Compression::None, content.clone(), content.len() as u64, crc).unwrap();
        assert_eq!(same.as_ptr(), content.as_ptr(), "an uncompressed chunk is not copied");
        assert_eq!(
            decompress(&Compression::of("brotli"), content, 1, 0),
            Err(ChunkError::Unsupported("chunk compression `brotli`".into()))
        );
    }
}
