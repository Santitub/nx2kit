//! SARC archives (`.pack`, `.bfarc`, `.sarc`).
//!
//! Header (0x14, or larger when `header_size` says so), then `SFAT` with one
//! 0x10-byte node per file (`name_hash, name_offset/4 (u16), attributes,
//! data_start, data_end`, offsets relative to `data_offset`), then `SFNT`
//! with NUL-terminated names. Both byte orders are supported.

use crate::bytes::{Endian, Reader};
use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<'a> {
    pub name: String,
    pub data: &'a [u8],
}

pub fn is_sarc(data: &[u8]) -> bool {
    data.starts_with(b"SARC")
}

pub fn entries(data: &[u8]) -> Result<Vec<Entry<'_>>> {
    if !is_sarc(data) {
        return Err(Error::Format("not a SARC archive"));
    }
    let endian = match data.get(6..8) {
        Some([0xff, 0xfe]) => Endian::Little,
        Some([0xfe, 0xff]) => Endian::Big,
        _ => return Err(Error::Format("SARC: invalid byte-order mark")),
    };
    let r = Reader::new(data, endian);
    let header_size = r.u16(4)? as usize;
    let data_offset = r.u32(12)? as usize;
    let sfat = header_size.max(0x14);
    if r.bytes(sfat, 4)? != b"SFAT" {
        return Err(Error::Format("SARC: missing SFAT"));
    }
    let fat_header = r.u16(sfat + 4)? as usize;
    let node_count = r.u16(sfat + 6)? as usize;
    if fat_header < 0x0c {
        return Err(Error::Format("SARC: unsupported SFAT layout"));
    }
    let nodes = sfat + fat_header;
    let sfnt = nodes + node_count * 0x10;
    if r.bytes(sfnt, 4)? != b"SFNT" {
        return Err(Error::Format("SARC: missing SFNT"));
    }
    let names = sfnt + 8;

    let mut out = Vec::with_capacity(node_count);
    for i in 0..node_count {
        let node = nodes + i * 0x10;
        let name_offset = r.u16(node + 4)? as usize;
        let start = data_offset + r.u32(node + 8)? as usize;
        let end = data_offset + r.u32(node + 12)? as usize;
        let name = r
            .cstr(names + name_offset * 4)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("entry{i}"));
        let end = end.min(data.len());
        let file = data
            .get(start..end)
            .ok_or(Error::Format("SARC: entry outside the archive"))?;
        out.push(Entry { name, data: file });
    }
    Ok(out)
}

/// SFAT name hash (multiplier 0x65, signed bytes).
pub fn name_hash(name: &str) -> u32 {
    name.bytes().fold(0u32, |h, c| {
        h.wrapping_mul(0x65).wrapping_add(c as i8 as i32 as u32)
    })
}

/// A little-endian SARC (version 0x0100) with the given members: nodes
/// sorted by name hash, as the game looks them up, and each member aligned
/// to `align` bytes (a power of two; 8 when 0).
pub fn write(files: &[(&str, &[u8])], align: usize) -> Vec<u8> {
    let align = align.max(8).next_power_of_two();
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by_key(|&i| (name_hash(files[i].0), files[i].0));
    let mut names = Vec::new();
    let mut name_offsets = vec![0u16; files.len()];
    for &i in &order {
        name_offsets[i] = (names.len() / 4) as u16;
        names.extend_from_slice(files[i].0.as_bytes());
        names.push(0);
        while names.len() % 4 != 0 {
            names.push(0);
        }
    }
    let header = 0x14 + 0x0c + files.len() * 0x10 + 8 + names.len();
    let data_offset = (header + align - 1) & !(align - 1);
    let mut blob = Vec::new();
    let mut ranges = vec![(0u32, 0u32); files.len()];
    for &i in &order {
        while blob.len() % align != 0 {
            blob.push(0);
        }
        let s = blob.len();
        blob.extend_from_slice(files[i].1);
        ranges[i] = (s as u32, blob.len() as u32);
    }
    let mut v = Vec::with_capacity(data_offset + blob.len());
    v.extend_from_slice(b"SARC");
    v.extend_from_slice(&0x14u16.to_le_bytes());
    v.extend_from_slice(&[0xff, 0xfe]);
    v.extend_from_slice(&((data_offset + blob.len()) as u32).to_le_bytes());
    v.extend_from_slice(&(data_offset as u32).to_le_bytes());
    v.extend_from_slice(&0x0100u16.to_le_bytes());
    v.extend_from_slice(&0u16.to_le_bytes());
    v.extend_from_slice(b"SFAT");
    v.extend_from_slice(&0x0cu16.to_le_bytes());
    v.extend_from_slice(&(files.len() as u16).to_le_bytes());
    v.extend_from_slice(&0x65u32.to_le_bytes());
    for &i in &order {
        let (s, e) = ranges[i];
        v.extend_from_slice(&name_hash(files[i].0).to_le_bytes());
        v.extend_from_slice(&name_offsets[i].to_le_bytes());
        v.extend_from_slice(&0x0100u16.to_le_bytes());
        v.extend_from_slice(&s.to_le_bytes());
        v.extend_from_slice(&e.to_le_bytes());
    }
    v.extend_from_slice(b"SFNT");
    v.extend_from_slice(&8u16.to_le_bytes());
    v.extend_from_slice(&0u16.to_le_bytes());
    v.extend_from_slice(&names);
    v.resize(data_offset, 0);
    v.extend_from_slice(&blob);
    v
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn build(files: &[(&str, &[u8])]) -> Vec<u8> {
        write(files, 8)
    }

    #[test]
    fn reads_entries() {
        let sarc = build(&[("a.bgyml", b"YB\x07\x00"), ("anim/b.bflan", b"FLAN")]);
        let e = entries(&sarc).unwrap();
        assert_eq!(e.len(), 2);
        let b = e.iter().find(|x| x.name == "anim/b.bflan").unwrap();
        assert_eq!(b.data, b"FLAN");
    }

    #[test]
    fn writes_sorted_hashes_and_aligned_data() {
        let files: [(&str, &[u8]); 3] = [("z.bin", b"Z"), ("a.bin", b"AA"), ("m/n.bin", b"N")];
        let sarc = write(&files, 0x80);
        let e = entries(&sarc).unwrap();
        let hashes: Vec<u32> = e.iter().map(|x| name_hash(&x.name)).collect();
        assert!(hashes.windows(2).all(|w| w[0] <= w[1]));
        for (n, d) in files {
            let hit = e.iter().find(|x| x.name == n).unwrap();
            assert_eq!(hit.data, d);
            let off = hit.data.as_ptr() as usize - sarc.as_ptr() as usize;
            assert_eq!(off % 0x80, 0);
        }
    }

    #[test]
    fn rejects_other_data() {
        assert!(entries(b"YB\x07\x00").is_err());
    }
}
