//! Resource size tables (`System/Resource/ResourceSizeTable.*.rsizetable`):
//! the memory the game reserves to load each file. A modded file larger
//! than its entry needs the entry raised.
//!
//! ```text
//! +0x00 "RESTBL", u32 version (1), u32 name length (0xA0),
//!       u32 hash entry count, u32 name entry count
//! +0x16 { u32 crc32(path), u32 size } sorted by hash
//!       { char path[name length], u32 size } for paths whose CRC collides
//! ```
//!
//! Paths are romfs-relative without `.zs`. Sizes observed in Ocarina of
//! Time are the decompressed size rounded up to 32 plus an overhead that
//! depends on the type (264 for most, 312 for SARC packs, ...) or, for
//! some (BFRES, BGYML, BCUL...), on the contents.

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq)]
pub struct Restbl {
    pub version: u32,
    pub name_len: usize,
    /// Sorted by hash.
    pub hashes: Vec<(u32, u32)>,
    pub names: Vec<(String, u32)>,
}

pub fn is_restbl(d: &[u8]) -> bool {
    d.starts_with(b"RESTBL")
}

pub fn crc32(s: &str) -> u32 {
    let mut c = !0u32;
    for &b in s.as_bytes() {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
        }
    }
    !c
}

fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or(Error::Format("RESTBL: truncated"))
}

pub fn parse(d: &[u8]) -> Result<Restbl> {
    if !is_restbl(d) {
        return Err(Error::Format("not a RESTBL file"));
    }
    let version = u32_at(d, 6)?;
    let name_len = u32_at(d, 10)? as usize;
    let nh = u32_at(d, 14)? as usize;
    let nn = u32_at(d, 18)? as usize;
    if name_len == 0 || 0x16 + nh * 8 + nn * (name_len + 4) > d.len() {
        return Err(Error::Format("RESTBL: tables out of range"));
    }
    let mut o = 0x16;
    let mut hashes = Vec::with_capacity(nh);
    for _ in 0..nh {
        hashes.push((u32_at(d, o)?, u32_at(d, o + 4)?));
        o += 8;
    }
    let mut names = Vec::with_capacity(nn);
    for _ in 0..nn {
        let raw = &d[o..o + name_len];
        let end = raw.iter().position(|&c| c == 0).unwrap_or(name_len);
        names.push((
            String::from_utf8_lossy(&raw[..end]).into_owned(),
            u32_at(d, o + name_len)?,
        ));
        o += name_len + 4;
    }
    Ok(Restbl {
        version,
        name_len,
        hashes,
        names,
    })
}

impl Restbl {
    /// The entry of a romfs path (`.zs` ignored).
    pub fn get(&self, path: &str) -> Option<u32> {
        let path = path.strip_suffix(".zs").unwrap_or(path);
        if let Some((_, v)) = self.names.iter().find(|(n, _)| n == path) {
            return Some(*v);
        }
        let h = crc32(path);
        self.hashes
            .binary_search_by_key(&h, |e| e.0)
            .ok()
            .map(|i| self.hashes[i].1)
    }

    /// Sets (or adds) the entry of a path. A path whose hash belongs to
    /// another path in the table would be ambiguous: callers only add
    /// paths that are new, so it goes to the name list when its hash is
    /// already taken.
    pub fn set(&mut self, path: &str, size: u32) {
        let path = path.strip_suffix(".zs").unwrap_or(path);
        if let Some(e) = self.names.iter_mut().find(|(n, _)| n == path) {
            e.1 = size;
            return;
        }
        let h = crc32(path);
        match self.hashes.binary_search_by_key(&h, |e| e.0) {
            Ok(i) => self.hashes[i].1 = size,
            Err(i) => self.hashes.insert(i, (h, size)),
        }
    }

    /// Adds a path that is not in the game (see [`Restbl::set`]).
    pub fn add_new(&mut self, path: &str, size: u32) -> Result<()> {
        let path = path.strip_suffix(".zs").unwrap_or(path);
        let h = crc32(path);
        if self.hashes.binary_search_by_key(&h, |e| e.0).is_ok() {
            if path.len() >= self.name_len {
                return Err(Error::Format("RESTBL: path too long for the name table"));
            }
            self.names.push((path.to_string(), size));
            self.names.sort();
        } else {
            self.set(path, size);
        }
        Ok(())
    }

    pub fn write(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(0x16 + self.hashes.len() * 8);
        v.extend_from_slice(b"RESTBL");
        for x in [
            self.version,
            self.name_len as u32,
            self.hashes.len() as u32,
            self.names.len() as u32,
        ] {
            v.extend_from_slice(&x.to_le_bytes());
        }
        for (h, s) in &self.hashes {
            v.extend_from_slice(&h.to_le_bytes());
            v.extend_from_slice(&s.to_le_bytes());
        }
        for (n, s) in &self.names {
            let mut raw = n.as_bytes().to_vec();
            raw.resize(self.name_len, 0);
            v.extend_from_slice(&raw);
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }
}

fn round32(n: u64) -> u64 {
    (n + 31) & !31
}

/// Fixed overhead per extension, measured on Ocarina of Time; `None` for
/// types whose overhead depends on the contents.
fn fixed_overhead(ext: &str) -> Option<u64> {
    Some(match ext {
        "pack" | "sarc" => 312,
        "bphsh" => 368,
        "ainb" => 400,
        "bars" | "asb" => 584,
        "bfevfl" | "baev" => 272,
        "bphnm" | "bklight" => 304,
        "bfsha" => 256,
        "bfres" | "bgyml" | "bcul" | "bkprb" | "bkres" | "bphsc" | "bbox" | "bntx" => return None,
        _ => 264,
    })
}

/// The entry for a file whose decompressed size becomes `new_size`.
///
/// With the game's entry and original size, the original overhead is
/// kept (scaled with the size when it is content dependent, i.e. larger
/// than the fixed ones), never going below the original entry. For a new
/// file, the fixed overhead of its type, or the size again for types
/// whose overhead depends on the contents (a generous estimate).
pub fn estimate(path: &str, new_size: u64, original: Option<(u32, u64)>) -> u32 {
    let name = path.rsplit('/').next().unwrap_or(path);
    let name = name.strip_suffix(".zs").unwrap_or(name);
    let ext = name.rsplit('.').next().unwrap_or("");
    let v = match original {
        Some((entry, old_size)) => {
            let entry = u64::from(entry);
            let overhead = entry.saturating_sub(round32(old_size));
            let scaled = if overhead > 1024 && new_size > old_size && old_size > 0 {
                overhead.saturating_mul(new_size).div_ceil(old_size)
            } else {
                overhead
            };
            (round32(new_size) + scaled).max(entry)
        }
        None => round32(new_size) + fixed_overhead(ext).unwrap_or(new_size.max(0x4000)),
    };
    u32::try_from(v).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_zlib() {
        assert_eq!(crc32("123456789"), 0xCBF4_3926);
        assert_eq!(crc32(""), 0);
    }

    #[test]
    fn round_trip_and_update() {
        let mut t = Restbl {
            version: 1,
            name_len: 0xA0,
            hashes: vec![(crc32("A.byml"), 296), (crc32("B.pack"), 1000)],
            names: vec![("C.bntx".into(), 7)],
        };
        t.hashes.sort();
        let d = t.write();
        assert_eq!(d.len(), 0x16 + 2 * 8 + 0xA4);
        let p = parse(&d).unwrap();
        assert_eq!(p, t);
        assert_eq!(p.get("A.byml.zs"), Some(296));
        assert_eq!(p.get("C.bntx"), Some(7));
        let mut p = p;
        p.set("A.byml", 400);
        p.add_new("D/E.byml", 50).unwrap();
        assert_eq!(p.get("A.byml"), Some(400));
        assert_eq!(p.get("D/E.byml"), Some(50));
        assert!(p.hashes.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn estimates() {
        // byml 12352 -> 12616 in the game: same overhead for a new size.
        assert_eq!(estimate("X.byml.zs", 20000, Some((12616, 12352))), 20264);
        // Smaller files keep the original entry.
        assert_eq!(estimate("X.byml", 10, Some((12616, 12352))), 12616);
        // Content-dependent overhead grows with the file.
        assert_eq!(estimate("X.bgyml", 1160, Some((5740, 380))), 1184 + 16350);
        assert_eq!(estimate("New.pack", 1000, None), 1024 + 312);
        assert_eq!(estimate("New.bfres", 100_000, None), 100_000 + 100_000);
    }
}
