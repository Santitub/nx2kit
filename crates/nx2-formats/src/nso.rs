//! NSO executables (`exefs/main`, `sdk`, `subsdk*`): segments compressed
//! with LZ4 (Switch 1) or ZBIC (Switch 2, flag bit 7).
//!
//! ```text
//! +0x00 "NSO0", +0x0C u32 flags (bits 0-2 text/ro/data compressed,
//!       3-5 hash checked, 7 ZBIC instead of LZ4)
//! +0x10 3 x (u32 file offset, u32 memory offset, u32 size, u32 extra)
//! +0x40 module id (32 bytes), +0x60 3 x u32 compressed size,
//! +0xA0 3 x SHA-256 of the decompressed segments
//! ```

use crate::error::{Error, Result};
use crate::zbic;

const NAMES: [&str; 3] = ["text", "rodata", "data"];

#[derive(Debug, Clone)]
pub struct Segment {
    pub name: &'static str,
    pub memory_offset: u32,
    pub data: Vec<u8>,
    /// "none", "lz4" or "zbic".
    pub compression: &'static str,
    pub compressed_size: u32,
}

fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or(Error::Format("NSO: truncated header"))
}

pub fn is_nso(d: &[u8]) -> bool {
    d.starts_with(b"NSO0") && d.len() >= 0x100
}

/// LZ4 block decompression into exactly `size` bytes.
pub fn lz4_block(src: &[u8], size: usize) -> Result<Vec<u8>> {
    let bad = || Error::Format("LZ4: damaged block");
    // LZ4 expands at most 255 times; `size` comes from the header.
    let mut out = Vec::with_capacity(size.min(src.len().saturating_mul(255)));
    let mut i = 0;
    let len = |i: &mut usize, mut n: usize| -> Result<usize> {
        if n == 15 {
            loop {
                let b = *src.get(*i).ok_or_else(bad)?;
                *i += 1;
                n += usize::from(b);
                if b != 255 {
                    break;
                }
            }
        }
        Ok(n)
    };
    while i < src.len() {
        let t = src[i];
        i += 1;
        let l = len(&mut i, usize::from(t >> 4))?;
        out.extend_from_slice(src.get(i..i + l).ok_or_else(bad)?);
        i += l;
        if i >= src.len() {
            break;
        }
        let off = usize::from(u16::from_le_bytes([
            src[i],
            *src.get(i + 1).ok_or_else(bad)?,
        ]));
        i += 2;
        let m = len(&mut i, usize::from(t & 15))? + 4;
        if off == 0 || off > out.len() || out.len() + m > size {
            return Err(bad());
        }
        let start = out.len() - off;
        for k in 0..m {
            out.push(out[start + k]);
        }
    }
    if out.len() != size {
        return Err(bad());
    }
    Ok(out)
}

/// The three segments, decompressed.
pub fn segments(d: &[u8]) -> Result<Vec<Segment>> {
    if !is_nso(d) {
        return Err(Error::Format("not an NSO file"));
    }
    let flags = u32_at(d, 0xC)?;
    (0..3)
        .map(|k| {
            let h = 0x10 + 0x10 * k;
            let (file_off, mem, size) = (
                u32_at(d, h)? as usize,
                u32_at(d, h + 4)?,
                u32_at(d, h + 8)? as usize,
            );
            let csize = u32_at(d, 0x60 + 4 * k)?;
            let raw = d
                .get(file_off..file_off + csize as usize)
                .ok_or(Error::Format("NSO: segment out of range"))?;
            let (data, compression) = if flags >> k & 1 == 0 {
                (raw.to_vec(), "none")
            } else if zbic::is_zbic(raw) {
                (zbic::decompress(raw, size)?, "zbic")
            } else {
                (lz4_block(raw, size)?, "lz4")
            };
            Ok(Segment {
                name: NAMES[k],
                memory_offset: mem,
                data,
                compression,
                compressed_size: csize,
            })
        })
        .collect()
}

/// The same NSO with uncompressed segments (loadable by tools that do
/// not know ZBIC). Hashes stay valid: they cover decompressed data.
pub fn decompress(d: &[u8]) -> Result<Vec<u8>> {
    let segs = segments(d)?;
    let mut out = d[..0x100].to_vec();
    let flags = u32_at(d, 0xC)? & !0x87;
    out[0xC..0x10].copy_from_slice(&flags.to_le_bytes());
    for (k, s) in segs.iter().enumerate() {
        let off = out.len() as u32;
        let size = s.data.len() as u32;
        out[0x10 + 0x10 * k..0x14 + 0x10 * k].copy_from_slice(&off.to_le_bytes());
        out[0x60 + 4 * k..0x64 + 4 * k].copy_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&s.data);
    }
    Ok(out)
}

/// Flat memory image: each segment at its memory offset (gaps zeroed).
pub fn image(segs: &[Segment]) -> Vec<u8> {
    let end = segs
        .iter()
        .map(|s| s.memory_offset as usize + s.data.len())
        .max()
        .unwrap_or(0);
    let mut out = vec![0u8; end];
    for s in segs {
        let o = s.memory_offset as usize;
        out[o..o + s.data.len()].copy_from_slice(&s.data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lz4_literals_and_match() {
        // "abc" then a 6-byte match at offset 3 -> "abcabcabc".
        let block = [0x32, b'a', b'b', b'c', 3, 0, 0x00];
        // The final sequence must be literals only; add an empty one.
        let out = lz4_block(&block[..6], 9).unwrap();
        assert_eq!(out, b"abcabcabc");
        assert!(lz4_block(&[0x10, b'a', 5, 0], 6).is_err());
    }

    #[test]
    fn uncompressed_round_trip() {
        let mut d = vec![0u8; 0x100];
        d[..4].copy_from_slice(b"NSO0");
        let body = [b"TEXT".as_slice(), b"RO".as_slice(), b"DATA!".as_slice()];
        let mut off = 0x100u32;
        for (k, b) in body.iter().enumerate() {
            let h = 0x10 + 0x10 * k;
            d[h..h + 4].copy_from_slice(&off.to_le_bytes());
            d[h + 4..h + 8].copy_from_slice(&(0x1000 * k as u32).to_le_bytes());
            d[h + 8..h + 12].copy_from_slice(&(b.len() as u32).to_le_bytes());
            d[0x60 + 4 * k..0x64 + 4 * k].copy_from_slice(&(b.len() as u32).to_le_bytes());
            off += b.len() as u32;
        }
        for b in body {
            d.extend_from_slice(b);
        }
        let segs = segments(&d).unwrap();
        assert_eq!(segs[2].data, b"DATA!");
        assert_eq!(decompress(&d).unwrap(), d);
        assert_eq!(&image(&segs)[0x2000..], b"DATA!");
    }
}
