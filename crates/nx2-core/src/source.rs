//! Random-access byte sources.
//!
//! Everything that can back a NUP implements [`ReadAt`]: a local file, an
//! HTTP URL that honours `Range`, or a set of RAR5 volumes that store the
//! package uncompressed. Readers are `Send + Sync` so extraction can fan out
//! over a thread pool without a global lock.

use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use crate::error::{Error, Result};

/// Positional, thread-safe reads.
pub trait ReadAt: Send + Sync {
    /// Number of bytes addressable through this source.
    fn len(&self) -> u64;

    /// Fill `buf` with the bytes starting at `offset`. Short reads are errors.
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()>;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Convenience wrapper that allocates the destination buffer.
    fn read_vec(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; len];
        self.read_exact_at(offset, &mut buf)?;
        Ok(buf)
    }

    /// Short human-readable description, used in diagnostics.
    fn describe(&self) -> String;
}

impl<T: ReadAt + ?Sized> ReadAt for Arc<T> {
    fn len(&self) -> u64 {
        (**self).len()
    }
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        (**self).read_exact_at(offset, buf)
    }
    fn describe(&self) -> String {
        (**self).describe()
    }
}

impl ReadAt for Box<dyn ReadAt> {
    fn len(&self) -> u64 {
        (**self).len()
    }
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        (**self).read_exact_at(offset, buf)
    }
    fn describe(&self) -> String {
        (**self).describe()
    }
}

/// A local file read with `pread`, so concurrent readers never contend.
pub struct LocalFile {
    file: File,
    len: u64,
    name: String,
}

impl LocalFile {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let file = File::open(path).map_err(|e| Error::io(path.display(), e))?;
        let len = file
            .metadata()
            .map_err(|e| Error::io(path.display(), e))?
            .len();
        Ok(Self {
            file,
            len,
            name: path.display().to_string(),
        })
    }
}

impl ReadAt for LocalFile {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        check_bounds(self, offset, buf.len())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            self.file
                .read_exact_at(buf, offset)
                .map_err(|e| Error::io(&self.name, e))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt;
            let mut done = 0usize;
            while done < buf.len() {
                let n = self
                    .file
                    .seek_read(&mut buf[done..], offset + done as u64)
                    .map_err(|e| Error::io(&self.name, e))?;
                if n == 0 {
                    return Err(Error::ShortRead {
                        offset,
                        wanted: buf.len(),
                        got: done,
                    });
                }
                done += n;
            }
            Ok(())
        }
        #[cfg(not(any(unix, windows)))]
        {
            // No files on WebAssembly: the page gives its own ReadAt.
            let _ = (&self.file, offset);
            Err(Error::io(
                &self.name,
                std::io::ErrorKind::Unsupported.into(),
            ))
        }
    }

    fn describe(&self) -> String {
        self.name.clone()
    }
}

/// A window `[start, start + len)` of another source.
pub struct Slice<S> {
    inner: S,
    start: u64,
    len: u64,
}

impl<S: ReadAt> Slice<S> {
    pub fn new(inner: S, start: u64, len: u64) -> Self {
        Self { inner, start, len }
    }
}

impl<S: ReadAt> ReadAt for Slice<S> {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        check_bounds(self, offset, buf.len())?;
        self.inner.read_exact_at(self.start + offset, buf)
    }
    fn describe(&self) -> String {
        format!("{}[{:#x}..]", self.inner.describe(), self.start)
    }
}

/// Several sources laid end to end (e.g. the stored payload of each RAR volume).
pub struct Concat {
    parts: Vec<(u64, Box<dyn ReadAt>)>,
    len: u64,
}

impl Concat {
    pub fn new(parts: Vec<Box<dyn ReadAt>>) -> Self {
        let mut cursor = 0;
        let parts = parts
            .into_iter()
            .map(|p| {
                let start = cursor;
                cursor += p.len();
                (start, p)
            })
            .collect();
        Self { parts, len: cursor }
    }
}

impl ReadAt for Concat {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        check_bounds(self, offset, buf.len())?;
        let mut done = 0usize;
        while done < buf.len() {
            let pos = offset + done as u64;
            let idx = self.parts.partition_point(|(start, _)| *start <= pos) - 1;
            let (start, part) = &self.parts[idx];
            let local = pos - start;
            let take = ((part.len() - local) as usize).min(buf.len() - done);
            part.read_exact_at(local, &mut buf[done..done + take])?;
            done += take;
        }
        Ok(())
    }

    fn describe(&self) -> String {
        format!("{} concatenated parts", self.parts.len())
    }
}

/// In-memory source, mainly for tests.
impl ReadAt for Vec<u8> {
    fn len(&self) -> u64 {
        self.as_slice().len() as u64
    }
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        check_bounds(self, offset, buf.len())?;
        let o = offset as usize;
        buf.copy_from_slice(&self[o..o + buf.len()]);
        Ok(())
    }
    fn describe(&self) -> String {
        format!("<memory, {} bytes>", self.as_slice().len())
    }
}

pub fn check_bounds(src: &(impl ReadAt + ?Sized), offset: u64, len: usize) -> Result<()> {
    let end = offset.checked_add(len as u64);
    match end {
        Some(end) if end <= src.len() => Ok(()),
        _ => Err(Error::OutOfRange {
            offset,
            len: len as u64,
            available: src.len(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concat_reads_across_boundaries() {
        let c = Concat::new(vec![
            Box::new(vec![1u8, 2, 3]),
            Box::new(vec![4u8, 5]),
            Box::new(vec![6u8]),
        ]);
        assert_eq!(c.len(), 6);
        assert_eq!(c.read_vec(1, 5).unwrap(), vec![2, 3, 4, 5, 6]);
        assert!(c.read_vec(4, 3).is_err());
    }

    #[test]
    fn slice_is_bounded() {
        let s = Slice::new(vec![0u8, 1, 2, 3, 4, 5], 2, 3);
        assert_eq!(s.read_vec(0, 3).unwrap(), vec![2, 3, 4]);
        assert!(s.read_vec(1, 3).is_err());
    }
}
