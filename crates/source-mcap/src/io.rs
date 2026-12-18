//! Random-access reading: every read says where it starts, so several reads of one file
//! (the Player, the Query Engine) run in parallel without sharing a seek position.

use std::fs::File;
use std::io;
use std::path::Path;

use bytes::Bytes;

/// Bytes readable at any offset from any thread: a local file ([`LocalFile`]), a buffer,
/// or (P4-06) a recording on an Agent fetched by byte ranges.
pub trait ReadAt: Send + Sync {
    /// The size when opened; reads stay below it.
    fn size(&self) -> u64;

    /// Fills `buf` with the bytes at `offset`; `UnexpectedEof` if they are not all there.
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}

/// A local file, read with `pread` (Unix) or `seek_read` (Windows).
pub struct LocalFile {
    file: File,
    size: u64,
}

impl LocalFile {
    pub fn open(path: &Path) -> io::Result<LocalFile> {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        if meta.is_dir() {
            return Err(io::Error::new(io::ErrorKind::IsADirectory, "a directory"));
        }
        Ok(LocalFile { size: meta.len(), file })
    }
}

impl ReadAt for LocalFile {
    fn size(&self) -> u64 {
        self.size
    }

    #[cfg(unix)]
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(&self.file, buf, offset)
    }

    #[cfg(windows)]
    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            match self.file.seek_read(buf, offset) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    buf = &mut buf[n..];
                    offset += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

impl ReadAt for Bytes {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let start = usize::try_from(offset).map_err(|_| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        let end = start.checked_add(buf.len()).filter(|&end| end <= self.len()).ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(&self[start..end]);
        Ok(())
    }
}

/// `len` bytes at `offset` in a buffer of their own.
pub(crate) fn read_bytes(reader: &dyn ReadAt, offset: u64, len: usize) -> io::Result<Bytes> {
    let mut buf = vec![0; len];
    reader.read_exact_at(&mut buf, offset)?;
    Ok(Bytes::from(buf))
}

/// Sequential reading through a window, for scanning a file record by record without a
/// read per record.
pub(crate) struct Sequential<'a> {
    reader: &'a dyn ReadAt,
    window: Vec<u8>,
    /// File offset of `window[0]`.
    start: u64,
    /// Reads larger than the window.
    large: Vec<u8>,
}

/// Bytes the window holds.
const WINDOW: usize = 1 << 20;

impl<'a> Sequential<'a> {
    pub(crate) fn new(reader: &'a dyn ReadAt) -> Sequential<'a> {
        Sequential { reader, window: Vec::new(), start: 0, large: Vec::new() }
    }

    /// The `len` bytes at `offset`.
    pub(crate) fn get(&mut self, offset: u64, len: usize) -> io::Result<&[u8]> {
        let end = offset.checked_add(len as u64).filter(|&end| end <= self.reader.size()).ok_or(io::ErrorKind::UnexpectedEof)?;
        let in_window = offset >= self.start && end <= self.start + self.window.len() as u64;
        if !in_window {
            if len > WINDOW {
                self.large.resize(len, 0);
                self.reader.read_exact_at(&mut self.large, offset)?;
                return Ok(&self.large);
            }
            let fill = (self.reader.size() - offset).min(WINDOW as u64) as usize;
            self.window.resize(fill, 0);
            self.reader.read_exact_at(&mut self.window, offset)?;
            self.start = offset;
        }
        let at = (offset - self.start) as usize;
        Ok(&self.window[at..at + len])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_in_and_beyond_the_window() {
        let data = Bytes::from((0..3 * WINDOW).map(|i| (i % 251) as u8).collect::<Vec<u8>>());
        let mut seq = Sequential::new(&data);
        assert_eq!(seq.get(10, 3).unwrap(), &data[10..13]);
        assert_eq!(seq.get(WINDOW as u64 - 2, 4).unwrap(), &data[WINDOW - 2..WINDOW + 2], "across the window's end");
        assert_eq!(seq.get(5, 2 * WINDOW).unwrap(), &data[5..5 + 2 * WINDOW], "larger than the window");
        assert_eq!(seq.get(3 * WINDOW as u64 - 1, 1).unwrap(), &data[3 * WINDOW - 1..]);
        assert_eq!(seq.get(3 * WINDOW as u64 - 1, 2).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(read_bytes(&data, 7, 2).unwrap(), data.slice(7..9));
    }
}
