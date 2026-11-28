//! `Shader/ExternalBinaryString.bfres`: the names behind the 64-bit hashes
//! that BFRES materials use for shader options and parameters.
//!
//! ```text
//! +0xB8 u64 -> u64 hashes, +0xC0 u64 -> name dict (magic, u32 count,
//! 0x10-byte nodes after the root (the magic may be zero), +0x08 -> [u16 length][bytes])
//! ```
//! Hash `i` belongs to name `i`.

use std::collections::HashMap;

fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}

/// Hash -> name. Empty when the file does not have the expected layout.
pub fn parse(d: &[u8]) -> HashMap<u64, String> {
    let read = || -> Option<HashMap<u64, String>> {
        let hashes = u64_at(d, 0xB8)? as usize;
        let dict = u64_at(d, 0xC0)? as usize;
        let n = (u32_at(d, dict + 4)? as usize).min(1 << 20);
        let mut out = HashMap::with_capacity(n);
        for i in 0..n {
            let at = u64_at(d, dict + 8 + 16 * (i + 1) + 8)? as usize;
            let len = u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?) as usize;
            let name = String::from_utf8_lossy(d.get(at + 2..at + 2 + len)?).into_owned();
            out.insert(u64_at(d, hashes + 8 * i)?, name);
        }
        Some(out)
    };
    read().unwrap_or_default()
}
