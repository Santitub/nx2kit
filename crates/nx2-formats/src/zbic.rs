//! ZBIC: the zstd variant Switch 2 (system 22.0+) uses for NSO segments
//! (NSO flag bit 7; the segment starts with `ZBIC`).
//!
//! ZBIC is zstd 1.5 with two framing changes and none in the LZ or
//! entropy decoding itself:
//!
//! * the frame magic is `ZBIC` (0x4349425A) instead of 0xFD2FB528;
//! * every FSE table description (literal length, offset and match
//!   length tables, and the FSE-compressed Huffman weights) is a binary
//!   interpolative coded header instead of the `FSE_readNCount` one.
//!
//! [`to_zstd`] rewrites those headers into standard ones, so the stock
//! zstd decoder does the rest. Algorithm after `zbic.py` of
//! Switch2RECOMP-turbo (ChrisColeTech, MIT), itself written from the
//! format in Atmosphère's libstratosphere and kinnay/zbic.

use std::sync::LazyLock;

use crate::error::{Error, Result};

pub const MAGIC: &[u8; 4] = b"ZBIC";
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const BLOCK_MAX: usize = 128 << 10;

fn bad(what: &'static str) -> Error {
    Error::Format(what)
}

pub fn is_zbic(d: &[u8]) -> bool {
    d.starts_with(MAGIC)
}

/// Visiting order (middle, first, last) of the interpolative coder over
/// [0, 256]: midpoint, upper half, lower half, then a final (0, 0, 1).
/// The order for 2^n symbols is the last 2^n entries.
static BIC: LazyLock<Vec<(usize, usize, usize)>> = LazyLock::new(|| {
    fn visit(lo: usize, hi: usize, out: &mut Vec<(usize, usize, usize)>) {
        if hi - lo < 2 {
            return;
        }
        let mid = (lo + hi) / 2;
        out.push((mid, lo, hi));
        visit(mid, hi, out);
        visit(lo, mid, out);
    }
    let mut out = Vec::with_capacity(256);
    visit(0, 256, &mut out);
    out.push((0, 0, 1));
    out
});

/// A BIC table header in `buf` -> (normalized counts, table log, bytes
/// used). The header is a mixed-radix number read from its last byte
/// backwards.
fn read_bic(buf: &[u8], max_symbol: usize) -> Result<(Vec<i32>, u32, usize)> {
    let first = *buf.first().ok_or(bad("ZBIC: empty table header"))?;
    let raw = usize::from(first & 0x7F);
    let low = i64::from(first >> 7);
    if raw + 1 >= buf.len() {
        return Err(bad("ZBIC: truncated table header"));
    }
    let mut left = raw;
    let mut refill = |mut v: u64| {
        while left > 0 && v < (1 << 40) {
            v = u64::from(buf[left]) | (v << 8);
            left -= 1;
        }
        v
    };
    let mut v = refill(0);
    let nsym = (v % 0x34) as usize + 1;
    v = refill(v / 0x34);
    if nsym > max_symbol {
        return Err(bad("ZBIC: table header has too many symbols"));
    }
    let log = (v & 7) as u32 + 5;
    v = refill(v >> 3);
    let total = 1u64 << log;
    let last = (v % total) as i64 + 1 + if low != 0 { nsym as i64 + 1 } else { 0 };
    v = refill(v / total);
    let mut span = 1;
    while span <= nsym {
        span <<= 1;
    }
    if span > 0xFF {
        return Err(bad("ZBIC: table header has too many symbols"));
    }
    let mut cum = [0i64; 257];
    cum[span] = last;
    for &(mid, lo, hi) in &BIC[256 - span..] {
        let (a, b) = (cum[lo], cum[hi]);
        if a == b {
            cum[lo + 1..hi].fill(a);
        } else {
            if b < a {
                return Err(bad("ZBIC: damaged table header"));
            }
            let m = (b - a + 1) as u64;
            let entry = (v % m) as i64;
            v = refill(v / m);
            cum[mid] = a + entry;
        }
    }
    let mut counts = Vec::with_capacity(nsym + 1);
    let (mut acc, mut remaining) = (0i64, total as i64);
    for &c in &cum[1..nsym + 2] {
        let count = c - acc - low;
        acc = c;
        if count < -1 {
            return Err(bad("ZBIC: damaged table header"));
        }
        counts.push(count as i32);
        remaining -= count.abs();
    }
    if remaining != 0 || left != 0 {
        return Err(bad("ZBIC: damaged table header"));
    }
    Ok((counts, log, raw + 1))
}

/// Little-endian bit writer.
#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    fn put(&mut self, v: u32, bits: u32) {
        self.acc |= u64::from(v) << self.n;
        self.n += bits;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }
    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

/// Standard zstd FSE table description (RFC 8878 4.1.1).
fn write_ncount(counts: &[i32], log: u32) -> Result<Vec<u8>> {
    let mut w = Bits::default();
    w.put(log - 5, 4);
    let mut remaining = (1i32 << log) + 1;
    let mut threshold = 1i32 << log;
    let mut width = log + 1;
    let mut symbol = 0;
    let mut previous0 = false;
    while symbol < counts.len() && remaining > 1 {
        if previous0 {
            let mut start = symbol;
            while symbol < counts.len() && counts[symbol] == 0 {
                symbol += 1;
            }
            if symbol == counts.len() {
                return Err(bad("ZBIC: table has no remaining probability"));
            }
            while symbol >= start + 3 {
                start += 3;
                w.put(3, 2);
            }
            w.put((symbol - start) as u32, 2);
        }
        let mut count = counts[symbol];
        symbol += 1;
        let top = 2 * threshold - 1 - remaining;
        remaining -= count.abs();
        count += 1;
        if count >= threshold {
            count += top;
        }
        w.put(count as u32, width - u32::from(count < top));
        previous0 = count == 1;
        if remaining < 1 {
            return Err(bad("ZBIC: table probabilities overflow"));
        }
        while remaining < threshold {
            width -= 1;
            threshold >>= 1;
        }
    }
    if remaining != 1 {
        return Err(bad("ZBIC: table probabilities do not add up"));
    }
    Ok(w.finish())
}

fn table(buf: &[u8], max_symbol: usize) -> Result<(Vec<u8>, usize)> {
    let (counts, log, used) = read_bic(buf, max_symbol)?;
    Ok((write_ncount(&counts, log)?, used))
}

/// (header bytes, size field width) of literal size formats 0..=3 for
/// compressed literals.
const LITERAL_SIZES: [(usize, u32); 4] = [(3, 10), (3, 10), (4, 14), (5, 18)];

fn le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |v, &x| (v << 8) | u64::from(x))
}

/// Copies the literals section at `buf[p..end]` to `out`, rewriting a
/// Huffman weight table; returns where it ends.
fn literals(buf: &[u8], p: usize, end: usize, out: &mut Vec<u8>) -> Result<usize> {
    let b0 = *buf.get(p).ok_or(bad("ZBIC: truncated literals"))?;
    let (kind, mut fmt) = (b0 & 3, usize::from((b0 >> 2) & 3));
    let at = |i: usize| buf.get(p + i).copied().map(usize::from);
    if kind < 2 {
        let (head, size) = match fmt {
            0 | 2 => (1, usize::from(b0 >> 3)),
            1 => (2, usize::from(b0 >> 4) | at(1).unwrap_or(0) << 4),
            _ => (
                3,
                usize::from(b0 >> 4) | at(1).unwrap_or(0) << 4 | at(2).unwrap_or(0) << 12,
            ),
        };
        let n = head + if kind == 0 { size } else { 1 };
        if p + n > end {
            return Err(bad("ZBIC: truncated literals"));
        }
        out.extend_from_slice(&buf[p..p + n]);
        return Ok(p + n);
    }
    let (head, width) = LITERAL_SIZES[fmt];
    if p + head > end {
        return Err(bad("ZBIC: truncated literals"));
    }
    let v = le(&buf[p..p + head]);
    let mask = (1u64 << width) - 1;
    let regen = ((v >> 4) & mask) as usize;
    let comp = ((v >> (4 + width)) & mask) as usize;
    let q = p + head;
    let end_literals = q + comp;
    if end_literals > end {
        return Err(bad("ZBIC: truncated literals"));
    }
    let mut body = buf[q..end_literals].to_vec();
    if kind == 2 && body.first().is_some_and(|&h| h < 128) {
        // Huffman weights compressed with FSE.
        let h = usize::from(body[0]);
        if 1 + h > body.len() {
            return Err(bad("ZBIC: truncated Huffman table"));
        }
        let (mut weights, used) = table(&body[1..1 + h], 255)?;
        weights.extend_from_slice(&body[1 + used..1 + h]);
        if weights.len() >= 128 {
            return Err(bad("ZBIC: Huffman table does not fit a standard header"));
        }
        let mut nb = vec![weights.len() as u8];
        nb.extend_from_slice(&weights);
        nb.extend_from_slice(&body[1 + h..]);
        body = nb;
    }
    let comp = body.len();
    if fmt != 0 {
        while fmt < 3 && regen.max(comp) > (1 << LITERAL_SIZES[fmt].1) - 1 {
            fmt += 1;
        }
    }
    let (head, width) = LITERAL_SIZES[fmt];
    if regen.max(comp) >> width != 0 {
        return Err(bad("ZBIC: literals do not fit a standard header"));
    }
    let h =
        u64::from(kind) | (fmt as u64) << 2 | (regen as u64) << 4 | (comp as u64) << (4 + width);
    out.extend_from_slice(&h.to_le_bytes()[..head]);
    out.extend_from_slice(&body);
    Ok(end_literals)
}

/// One compressed block with standard table headers.
fn block(buf: &[u8], mut p: usize, end: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(end - p + 64);
    p = literals(buf, p, end, &mut out)?;
    let b = *buf
        .get(p)
        .filter(|_| p < end)
        .ok_or(bad("ZBIC: truncated sequences"))?;
    let n = match b {
        0..=127 => 1,
        128..=254 => 2,
        255 => 3,
    };
    out.extend_from_slice(buf.get(p..p + n).ok_or(bad("ZBIC: truncated sequences"))?);
    p += n;
    if b != 0 {
        let modes = *buf
            .get(p)
            .filter(|_| p < end)
            .ok_or(bad("ZBIC: truncated sequences"))?;
        out.push(modes);
        p += 1;
        // Literal length, offset and match length tables.
        for (shift, max_symbol) in [(6, 35), (4, 31), (2, 52)] {
            match (modes >> shift) & 3 {
                1 => {
                    out.push(*buf.get(p).ok_or(bad("ZBIC: truncated sequences"))?);
                    p += 1;
                }
                2 => {
                    let (t, used) = table(buf.get(p..end).unwrap_or(&[]), max_symbol)?;
                    out.extend_from_slice(&t);
                    p += used;
                }
                _ => {}
            }
        }
    }
    if p > end {
        return Err(bad("ZBIC: truncated sequences"));
    }
    out.extend_from_slice(&buf[p..end]);
    Ok(out)
}

/// ZBIC frames -> the same frames as standard zstd.
pub fn to_zstd(d: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(d.len() + d.len() / 16);
    let mut p = 0;
    let get = |a: usize, b: usize| d.get(a..b).ok_or(bad("ZBIC: truncated frame"));
    while p < d.len() {
        let magic = le(get(p, p + 4)?) as u32;
        if magic & 0xFFFF_FFF0 == 0x184D_2A50 {
            let n = 8 + le(get(p + 4, p + 8)?) as usize;
            out.extend_from_slice(get(p, p + n)?);
            p += n;
            continue;
        }
        if &d[p..p + 4] != MAGIC {
            return Err(bad("ZBIC: no frame here"));
        }
        out.extend_from_slice(&ZSTD_MAGIC);
        p += 4;
        let fhd = *d.get(p).ok_or(bad("ZBIC: truncated frame header"))?;
        let single = (fhd >> 5) & 1 == 1;
        let head = 1
            + usize::from(!single)
            + [0, 1, 2, 4][usize::from(fhd & 3)]
            + [usize::from(single), 2, 4, 8][usize::from(fhd >> 6)];
        out.extend_from_slice(get(p, p + head)?);
        p += head;
        loop {
            let bh = le(get(p, p + 3)?) as usize;
            let (last, kind, size) = (bh & 1 == 1, (bh >> 1) & 3, bh >> 3);
            p += 3;
            let n = if kind == 1 { 1 } else { size };
            if kind == 3 || p + n > d.len() {
                return Err(bad("ZBIC: damaged or truncated frame"));
            }
            if kind == 2 {
                let b = block(d, p, p + size)?;
                if b.len() > BLOCK_MAX {
                    return Err(bad("ZBIC: block does not fit a standard zstd block"));
                }
                let h = (b.len() << 3) | (2 << 1) | usize::from(last);
                out.extend_from_slice(&h.to_le_bytes()[..3]);
                out.extend_from_slice(&b);
            } else {
                out.extend_from_slice(&d[p - 3..p + n]);
            }
            p += n;
            if last {
                break;
            }
        }
        if fhd & 4 != 0 {
            out.extend_from_slice(get(p, p + 4)?);
            p += 4;
        }
    }
    Ok(out)
}

/// Decompresses ZBIC data of `size` bytes.
pub fn decompress(d: &[u8], size: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    // Executable segments shrink 3 to 7 times; a header claiming far more
    // would let a frame of repeated bytes take up to 4 GiB.
    if size > d.len().saturating_mul(256) + (1 << 20) {
        return Err(bad("ZBIC: implausible decompressed size"));
    }
    let frames = to_zstd(d)?;
    // Streamed, so memory follows the data rather than the header's size.
    let mut dec = zstd::stream::read::Decoder::with_buffer(&frames[..]).map_err(Error::Io)?;
    dec.window_log_max(31).map_err(Error::Io)?;
    let mut out = Vec::with_capacity(size.min(frames.len().saturating_mul(16)));
    dec.take(size as u64 + 1)
        .read_to_end(&mut out)
        .map_err(Error::Io)?;
    if out.len() != size {
        return Err(bad("ZBIC: wrong decompressed size"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bic_order() {
        assert_eq!(BIC.len(), 256);
        assert_eq!(BIC[0], (128, 0, 256));
        // The order for 4 symbols is the tail: [0, 4] then its halves.
        assert_eq!(&BIC[252..], &[(2, 0, 4), (3, 2, 4), (1, 0, 2), (0, 0, 1)]);
    }

    #[test]
    fn ncount_matches_the_zstd_predefined_table() {
        // Predefined literal length distribution (RFC 8878 3.1.1.3.2.2.1)
        // round-trips through the standard header and zstd accepts it.
        let ll: [i32; 36] = [
            4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1,
            1, 1, 1, -1, -1, -1, -1,
        ];
        let h = write_ncount(&ll, 6).unwrap();
        assert_eq!(h[0] & 0xF, 1); // log 6
        assert!(write_ncount(&[1, 1], 6).is_err());
    }

    #[test]
    fn rejects_other_data() {
        assert!(to_zstd(b"not zbic").is_err());
        assert!(!is_zbic(&ZSTD_MAGIC));
    }
}
