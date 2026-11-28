//! BARS sound banks: AMTA metadata records plus the audio of each track
//! (BWAV), as used by `Sound/Resource/*.bars` and `Voice/**/*.bars`.
//!
//! ```text
//! +0x00 "BARS", u32 file size, BOM, u16 version, u32 count
//! +0x10 u32 CRC32 of each track name (sorted)
//!       then per track {u32 AMTA offset, u32 audio offset}
//! AMTA  "AMTA", BOM, u16 version, u32 size, ...; +0x24 u32 offset of the
//!       track name, relative to that field
//! ```
//! A track may have no audio of its own (offset 0 or 0xFFFFFFFF, streamed
//! from elsewhere). The audio runs up to the next audio block.

use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct Track<'a> {
    pub name: String,
    pub crc: u32,
    /// The audio block (`BWAV`...), when the bank holds it.
    pub audio: Option<&'a [u8]>,
}

pub fn is_bars(d: &[u8]) -> bool {
    d.starts_with(b"BARS")
}

fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

fn amta_name(d: &[u8], at: usize) -> Option<String> {
    if d.get(at..at + 4)? != b"AMTA" {
        return None;
    }
    let size = u32_at(d, at + 8)? as usize;
    let name = at + 0x24 + u32_at(d, at + 0x24)? as usize;
    if name >= at + size.max(0x28) {
        return None;
    }
    let bytes = d.get(name..(at + size).min(d.len()))?;
    let end = bytes.iter().position(|&b| b == 0)?;
    let s = std::str::from_utf8(&bytes[..end]).ok()?;
    (!s.is_empty() && s.chars().all(|c| c.is_ascii_graphic())).then(|| s.to_string())
}

pub fn parse(d: &[u8]) -> Result<Vec<Track<'_>>> {
    if !is_bars(d) || d.len() < 0x10 {
        return Err(Error::Format("not a BARS file"));
    }
    if d[8..10] != [0xFF, 0xFE] {
        return Err(Error::Format("BARS: big-endian banks are not supported"));
    }
    let n = u32_at(d, 0xC).unwrap_or(0) as usize;
    let table = 0x10 + 4 * n;
    if table + 8 * n > d.len() {
        return Err(Error::Format("BARS: truncated track table"));
    }
    let audio_at = |i: usize| -> Option<usize> {
        let o = u32_at(d, table + 8 * i + 4)?;
        (o != 0 && o != u32::MAX && (o as usize) + 4 <= d.len()).then_some(o as usize)
    };
    let mut starts: Vec<usize> = (0..n).filter_map(audio_at).collect();
    starts.sort_unstable();
    starts.dedup();
    Ok((0..n)
        .map(|i| {
            let crc = u32_at(d, 0x10 + 4 * i).unwrap_or(0);
            let amta = u32_at(d, table + 8 * i).unwrap_or(0) as usize;
            let audio = audio_at(i).map(|a| {
                let end = starts.iter().copied().find(|&s| s > a).unwrap_or(d.len());
                &d[a..end]
            });
            Track {
                name: amta_name(d, amta).unwrap_or_else(|| format!("{crc:08x}")),
                crc,
                audio,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amta(name: &str) -> Vec<u8> {
        let mut a = b"AMTA\xFF\xFE\x00\x05".to_vec();
        let size = 0x28 + name.len() + 1;
        a.extend_from_slice(&(size as u32).to_le_bytes());
        a.resize(0x24, 0);
        a.extend_from_slice(&4u32.to_le_bytes());
        a.extend_from_slice(name.as_bytes());
        a.push(0);
        a
    }

    #[test]
    fn reads_names_and_audio() {
        let names = ["SE_A", "SE_B"];
        let mut d = b"BARS\0\0\0\0\xFF\xFE\x02\x01".to_vec();
        d.extend_from_slice(&2u32.to_le_bytes());
        d.extend_from_slice(&[1, 0, 0, 0, 2, 0, 0, 0]);
        let table = d.len();
        d.resize(table + 16, 0);
        let mut offsets = Vec::new();
        for n in names {
            let a = d.len();
            d.extend_from_slice(&amta(n));
            offsets.push(a);
        }
        let w0 = d.len();
        d.extend_from_slice(b"BWAV-first");
        let w1 = d.len();
        d.extend_from_slice(b"BWAV-second");
        for (i, (a, w)) in offsets.iter().zip([w0, w1]).enumerate() {
            d[table + 8 * i..table + 8 * i + 4].copy_from_slice(&(*a as u32).to_le_bytes());
            d[table + 8 * i + 4..table + 8 * i + 8].copy_from_slice(&(w as u32).to_le_bytes());
        }
        let t = parse(&d).unwrap();
        assert_eq!(t[0].name, "SE_A");
        assert_eq!(t[0].audio, Some(&b"BWAV-first"[..]));
        assert_eq!(t[1].name, "SE_B");
        assert_eq!(t[1].audio, Some(&b"BWAV-second"[..]));
    }
}
