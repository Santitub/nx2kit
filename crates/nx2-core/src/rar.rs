//! RAR5 volumes holding a NUP with the `store` method.
//!
//! Only the headers are parsed; the payload of the selected entry is exposed
//! as a [`Slice`] of the volume, and consecutive volumes are joined with
//! [`Concat`]. Compressed entries cannot be read by range and are rejected.

use crate::error::{Error, Result};
use crate::source::{Concat, ReadAt, Slice};

const SIGNATURE: &[u8; 8] = b"Rar!\x1a\x07\x01\x00";
const MAX_HEADERS: usize = 4096;
const HEADER_WINDOW: usize = 64 * 1024;

const HEAD_FILE: u64 = 2;
const HEAD_END: u64 = 5;

const HFL_EXTRA: u64 = 0x1;
const HFL_DATA: u64 = 0x2;
const FHFL_MTIME: u64 = 0x2;
const FHFL_CRC32: u64 = 0x4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RarEntry {
    pub name: String,
    pub data_offset: u64,
    pub packed_size: u64,
    pub stored: bool,
}

/// Lists the file entries of one volume without reading their data.
pub fn entries(src: &dyn ReadAt) -> Result<Vec<RarEntry>> {
    let head = src.read_vec(0, SIGNATURE.len().min(src.len() as usize))?;
    if head.as_slice() != SIGNATURE {
        return Err(Error::Rar(format!(
            "{} is not a RAR5 volume",
            src.describe()
        )));
    }
    let mut pos = SIGNATURE.len() as u64;
    let mut out = Vec::new();
    for _ in 0..MAX_HEADERS {
        if pos + 7 > src.len() {
            break;
        }
        let window = HEADER_WINDOW.min((src.len() - pos) as usize);
        let buf = src.read_vec(pos, window)?;
        let mut r = Cursor::new(&buf, 4); // skip header CRC32
        let header_size = r.vint()?;
        let body_start = r.pos;
        let header_end = body_start as u64 + header_size;
        if header_end as usize > buf.len() {
            return Err(Error::Rar(format!(
                "header at {pos:#x} exceeds the scan window"
            )));
        }
        let kind = r.vint()?;
        let flags = r.vint()?;
        if flags & HFL_EXTRA != 0 {
            r.vint()?;
        }
        let data_size = if flags & HFL_DATA != 0 { r.vint()? } else { 0 };
        let data_offset = pos + header_end;

        match kind {
            HEAD_FILE => {
                let file_flags = r.vint()?;
                let _unpacked = r.vint()?;
                let _attributes = r.vint()?;
                if file_flags & FHFL_MTIME != 0 {
                    r.skip(4)?;
                }
                if file_flags & FHFL_CRC32 != 0 {
                    r.skip(4)?;
                }
                let compression = r.vint()?;
                let _host_os = r.vint()?;
                let name_len = r.vint()? as usize;
                let name = String::from_utf8_lossy(r.take(name_len)?).into_owned();
                out.push(RarEntry {
                    name,
                    data_offset,
                    packed_size: data_size.min(src.len().saturating_sub(data_offset)),
                    stored: (compression >> 7) & 0x7 == 0,
                });
            }
            HEAD_END => break,
            _ => {}
        }
        pos = data_offset + data_size;
    }
    Ok(out)
}

/// Picks the NUP payload of a volume: the largest `*.nup` entry, or else the
/// largest entry overall.
pub fn nup_payload(src: &dyn ReadAt) -> Result<RarEntry> {
    let all = entries(src)?;
    let pick = all
        .iter()
        .filter(|e| e.name.to_ascii_lowercase().ends_with(".nup"))
        .max_by_key(|e| e.packed_size)
        .or_else(|| all.iter().max_by_key(|e| e.packed_size))
        .cloned()
        .ok_or_else(|| Error::Rar(format!("{}: no file entries", src.describe())))?;
    if !pick.stored {
        return Err(Error::Rar(format!(
            "{}: entry {:?} is compressed; only RAR archives created with -m0 (store) can be read by range",
            src.describe(),
            pick.name
        )));
    }
    Ok(pick)
}

/// Joins the stored NUP payloads of consecutive volumes into one source.
pub fn open_volumes(volumes: Vec<Box<dyn ReadAt>>) -> Result<Concat> {
    let mut parts: Vec<Box<dyn ReadAt>> = Vec::with_capacity(volumes.len());
    for vol in volumes {
        let entry = nup_payload(vol.as_ref())?;
        parts.push(Box::new(Slice::new(
            vol,
            entry.data_offset,
            entry.packed_size,
        )));
    }
    Ok(Concat::new(parts))
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8], pos: usize) -> Self {
        Self { buf, pos }
    }

    fn vint(&mut self) -> Result<u64> {
        let mut value = 0u64;
        for i in 0..10 {
            let b = *self
                .buf
                .get(self.pos)
                .ok_or_else(|| Error::Rar("truncated header".into()))?;
            self.pos += 1;
            value |= u64::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(Error::Rar("variable-length integer too long".into()))
    }

    fn skip(&mut self, n: usize) -> Result<()> {
        self.take(n).map(|_| ())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos + n;
        let s = self
            .buf
            .get(self.pos..end)
            .ok_or_else(|| Error::Rar("truncated header".into()))?;
        self.pos = end;
        Ok(s)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn vint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                break;
            }
            out.push(b | 0x80);
        }
    }

    fn header(kind: u64, flags: u64, data_size: Option<u64>, body: &[u8]) -> Vec<u8> {
        let mut fields = Vec::new();
        vint(kind, &mut fields);
        vint(flags, &mut fields);
        if let Some(d) = data_size {
            vint(d, &mut fields);
        }
        fields.extend_from_slice(body);
        let mut h = vec![0, 0, 0, 0];
        vint(fields.len() as u64, &mut h);
        h.extend(fields);
        h
    }

    /// Minimal RAR5 volume with one stored entry (CRCs are not checked).
    pub(crate) fn stored_volume(name: &str, payload: &[u8]) -> Vec<u8> {
        let mut v = SIGNATURE.to_vec();
        v.extend(header(1, 0, None, &[0]));
        let mut body = Vec::new();
        vint(0, &mut body); // file flags
        vint(payload.len() as u64, &mut body);
        vint(0x20, &mut body); // attributes
        vint(0, &mut body); // compression: store
        vint(1, &mut body); // host OS
        vint(name.len() as u64, &mut body);
        body.extend_from_slice(name.as_bytes());
        v.extend(header(
            HEAD_FILE,
            HFL_DATA,
            Some(payload.len() as u64),
            &body,
        ));
        v.extend_from_slice(payload);
        v.extend(header(HEAD_END, 0, None, &[0]));
        v
    }

    #[test]
    fn finds_stored_entry() {
        let vol = stored_volume("game.nup", b"NUP\x01payload");
        let e = nup_payload(&vol).unwrap();
        assert_eq!(e.name, "game.nup");
        assert!(e.stored);
        assert_eq!(vol.read_vec(e.data_offset, 4).unwrap(), b"NUP\x01");
    }

    #[test]
    fn joins_volumes() {
        let a = stored_volume("g.nup", b"abc");
        let b = stored_volume("g.nup", b"defg");
        let joined = open_volumes(vec![Box::new(a), Box::new(b)]).unwrap();
        assert_eq!(joined.read_vec(0, 7).unwrap(), b"abcdefg");
    }
}
