//! `BFFH` containers: the serialisation of .NET resource classes used by
//! Switch 2 games for animation events (`.baev`) and UI layouts (`.buil`).
//!
//! ```text
//! header   "BFFH", u32 0, u32 file size, u32 alignment,
//!          +0x10 u64 section table, u32 section count, u32 entry size (0x28),
//!          +0x20 u64 root object, +0x28 char[0x80] class name
//! section  "BFSI", u32 offset, u32 size, u32 alignment, u64 base,
//!          char[16] name ("Default", "StringPool", ...)
//! ```
//!
//! Inside the sections, pointers are absolute u64 file offsets and arrays
//! are `{u64 offset, u32 count, u32 element size}`.

use crate::bytes::Reader;
use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct Section {
    pub name: String,
    pub offset: usize,
    pub size: usize,
}

#[derive(Debug, Clone)]
pub struct Container {
    pub class: String,
    /// Offset of the root object.
    pub root: usize,
    pub sections: Vec<Section>,
}

pub fn is_bffh(d: &[u8]) -> bool {
    d.starts_with(b"BFFH")
}

pub fn parse(d: &[u8]) -> Result<Container> {
    if !is_bffh(d) {
        return Err(Error::Format("not a BFFH container"));
    }
    let r = Reader::le(d);
    let table = r.u64(0x10)? as usize;
    let count = r.u32(0x18)? as usize;
    let entry = r.u32(0x1C)? as usize;
    if entry < 0x28 || count > 64 {
        return Err(Error::Format("BFFH: bad section table"));
    }
    let class = r.cstr(0x28).unwrap_or_default();
    let mut sections = Vec::with_capacity(count);
    for i in 0..count {
        let o = table + i * entry;
        if r.bytes(o, 4)? != b"BFSI" {
            return Err(Error::Format("BFFH: bad section header"));
        }
        let name = String::from_utf8_lossy(r.bytes(o + 0x18, 16)?)
            .trim_end_matches('\0')
            .to_string();
        sections.push(Section {
            name,
            offset: r.u32(o + 4)? as usize,
            size: r.u32(o + 8)? as usize,
        });
    }
    Ok(Container {
        class,
        root: r.u64(0x20)? as usize,
        sections,
    })
}

/// `{u64 offset, u32 count, u32 element size}` at `o`.
pub fn array(r: &Reader, o: usize) -> Result<(usize, usize, usize)> {
    let off = r.u64(o)? as usize;
    let n = r.u32(o + 8)? as usize;
    let size = r.u32(o + 12)? as usize;
    if n > 0 {
        let end = n
            .checked_mul(size)
            .and_then(|l| l.checked_add(off))
            .ok_or(Error::Format("BFFH: array overflow"))?;
        if end > r.len() {
            return Err(Error::Format("BFFH: array outside the file"));
        }
    }
    Ok((off, n, size))
}

/// The string a u64 pointer at `o` refers to.
pub fn string(r: &Reader, o: usize) -> Result<String> {
    let p = r.u64(o)? as usize;
    r.cstr(p).ok_or(Error::Format("BFFH: bad string pointer"))
}
