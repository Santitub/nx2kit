//! Minimal Matroska/WebM reading: the duration in the Segment Info, which
//! sits in the first kilobytes of the file.

const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const CLUSTER: u32 = 0x1F43_B675;
const TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
const DURATION: u32 = 0x4489;

/// Reads an EBML variable-length integer. With `keep_marker` the length
/// marker stays in the value (element IDs); otherwise it is removed
/// (sizes), and an all-ones size means "unknown" (`u64::MAX`).
fn vint(data: &[u8], pos: &mut usize, keep_marker: bool) -> Option<u64> {
    let first = *data.get(*pos)?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let bytes = data.get(*pos..*pos + len)?;
    *pos += len;
    let mut v = if keep_marker {
        first as u64
    } else {
        (first as u64) & (0xFF >> len)
    };
    for &b in &bytes[1..] {
        v = (v << 8) | b as u64;
    }
    if !keep_marker && v == (1u64 << (7 * len)) - 1 {
        return Some(u64::MAX);
    }
    Some(v)
}

fn header(data: &[u8], pos: &mut usize) -> Option<(u32, u64)> {
    let id = vint(data, pos, true)? as u32;
    let size = vint(data, pos, false)?;
    Some((id, size))
}

fn uint(b: &[u8]) -> u64 {
    b.iter().fold(0, |v, &x| (v << 8) | x as u64)
}

/// Duration in seconds, if the Segment Info states it within `head`.
pub fn duration(head: &[u8]) -> Option<f64> {
    let mut pos = 0;
    // EBML header, then the Segment.
    let (id, size) = header(head, &mut pos)?;
    if id != 0x1A45_DFA3 {
        return None;
    }
    pos = pos.checked_add(size as usize)?;
    let (id, _) = header(head, &mut pos)?;
    if id != SEGMENT {
        return None;
    }
    loop {
        let (id, size) = header(head, &mut pos)?;
        if id == CLUSTER || size == u64::MAX {
            return None;
        }
        let end = pos.checked_add(size as usize)?;
        if id != INFO {
            pos = end;
            continue;
        }
        let info = head.get(pos..end)?;
        let (mut p, mut scale, mut dur) = (0, 1_000_000u64, None);
        while p < info.len() {
            let (cid, csize) = header(info, &mut p)?;
            let body = info.get(p..p + csize as usize)?;
            match (cid, body.len()) {
                (TIMESTAMP_SCALE, _) => scale = uint(body),
                (DURATION, 4) => dur = Some(f32::from_be_bytes(body.try_into().ok()?) as f64),
                (DURATION, 8) => dur = Some(f64::from_be_bytes(body.try_into().ok()?)),
                _ => {}
            }
            p += csize as usize;
        }
        return dur.map(|d| d * scale as f64 / 1e9);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_duration() {
        let mut f = vec![0x1A, 0x45, 0xDF, 0xA3, 0x80]; // empty EBML header
        f.extend_from_slice(&[
            0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        ]);
        f.extend_from_slice(&[0xEC, 0x82, 0, 0]); // Void
        f.extend_from_slice(&[0x15, 0x49, 0xA9, 0x66, 0x92]);
        f.extend_from_slice(&[0x2A, 0xD7, 0xB1, 0x83, 0x0F, 0x42, 0x40]); // 1 ms
        f.extend_from_slice(&[0x44, 0x89, 0x88]);
        f.extend_from_slice(&39_416.0f64.to_be_bytes());
        assert_eq!(duration(&f), Some(39.416));
    }
}
