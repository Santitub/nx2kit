//! BWAV (NintendoWare audio) to PCM16 and WAV.
//!
//! Header: `BWAV`, BOM, version, CRC32, prefetch flag (u16 @0x0C), channel
//! count (u16 @0x0E), then 0x4C bytes per channel from 0x10:
//!
//! ```text
//! +0x00 codec u16 (0 PCM16, 1 DSP-ADPCM, 2 Opus)   +0x02 layout u16
//! +0x04 sample rate u32                              +0x0C sample count u32
//! +0x10 DSP coefficients, 16 x i16                   +0x34 data offset u32
//! +0x3C loop end i32 (-1: no loop)                   +0x40 loop start u32
//! ```
//!
//! PCM and DSP channels are either contiguous or interleaved in blocks of
//! `offset[1] - offset[0]` bytes. Each Opus channel points to its own
//! Nintendo Opus stream, which is rewrapped as Ogg Opus; decoding it is
//! left to the caller (see [`decode`]).

use crate::bytes::{Endian, Reader};
use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Pcm16,
    DspAdpcm,
    Opus,
}

#[derive(Debug, Clone)]
pub struct Channel {
    pub codec: Codec,
    /// 0 L, 1 R, 2 C, 3 LFE, 4 Ls, 5 Rs.
    pub layout: u16,
    pub rate: u32,
    pub samples: u32,
    pub coefs: [i16; 16],
    pub offset: usize,
    pub loop_start: u32,
    pub loop_end: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Bwav<'a> {
    pub data: &'a [u8],
    pub channels: Vec<Channel>,
    interleave: usize,
}

pub fn is_bwav(data: &[u8]) -> bool {
    data.starts_with(b"BWAV")
}

/// A stub without playable samples: the prefetch copy (flag @0x0C) or bare
/// header that sound banks (BARS) keep for tracks streamed from a separate
/// `.bwav`.
pub fn is_header_only(data: &[u8]) -> bool {
    is_bwav(data)
        && data.len() >= 0x48
        && (u16::from_le_bytes([data[0x0C], data[0x0D]]) == 1
            || u32::from_le_bytes(data[0x44..0x48].try_into().unwrap()) as usize >= data.len())
}

pub fn parse(data: &[u8]) -> Result<Bwav<'_>> {
    if !is_bwav(data) || data.len() < 0x5C {
        return Err(Error::Format("not a BWAV file"));
    }
    let endian = if data[4..6] == [0xFF, 0xFE] {
        Endian::Little
    } else {
        Endian::Big
    };
    let r = Reader::new(data, endian);
    let count = r.u16(0x0E)? as usize;
    if !(1..=8).contains(&count) {
        return Err(Error::Invalid(format!("{count} channels")));
    }
    let mut channels = Vec::with_capacity(count);
    for i in 0..count {
        let b = 0x10 + i * 0x4C;
        let codec = match r.u16(b)? {
            0 => Codec::Pcm16,
            1 => Codec::DspAdpcm,
            2 => Codec::Opus,
            c => return Err(Error::Unsupported(format!("BWAV codec {c}"))),
        };
        let mut coefs = [0i16; 16];
        for (k, c) in coefs.iter_mut().enumerate() {
            *c = r.i16(b + 0x10 + 2 * k)?;
        }
        let rate = r.u32(b + 0x04)?;
        let samples = r.u32(b + 0x0C)?;
        let offset = r.u32(b + 0x34)? as usize;
        if rate == 0 || rate > 192_000 || samples == 0 || offset < 0x10 || offset >= data.len() {
            return Err(Error::Invalid(format!("channel {i} header")));
        }
        let loop_end = r.i32(b + 0x3C)?;
        channels.push(Channel {
            codec,
            layout: r.u16(b + 0x02)?,
            rate,
            samples,
            coefs,
            offset,
            loop_start: r.u32(b + 0x40)?,
            loop_end: (loop_end >= 0).then_some(loop_end as u32),
        });
    }
    if channels.iter().any(|c| c.codec != channels[0].codec) {
        return Err(Error::Unsupported("channels with different codecs".into()));
    }
    let interleave = if count > 1 && channels[0].codec != Codec::Opus {
        channels[1].offset.saturating_sub(channels[0].offset)
    } else {
        0
    };
    Ok(Bwav {
        data,
        channels,
        interleave,
    })
}

/// Bytes needed to read every channel header.
pub const HEADER_LEN: usize = 0x10 + 8 * 0x4C;

/// Duration in seconds of the longest channel, from the header alone.
pub fn duration(head: &[u8]) -> Option<f64> {
    if !is_bwav(head) || head.len() < 0x10 {
        return None;
    }
    let count = u16::from_le_bytes([head[0x0E], head[0x0F]]) as usize;
    if !(1..=8).contains(&count) {
        return None;
    }
    (0..count)
        .map(|i| {
            let b = 0x10 + i * 0x4C;
            let rate = u32::from_le_bytes(head.get(b + 4..b + 8)?.try_into().ok()?);
            let samples = u32::from_le_bytes(head.get(b + 0x0C..b + 0x10)?.try_into().ok()?);
            (rate > 0 && rate <= 192_000 && samples > 0).then(|| samples as f64 / rate as f64)
        })
        .try_fold(0.0f64, |m, d| d.map(|d| m.max(d)))
}

impl Pcm {
    /// Keeps `[start, start + duration)` seconds.
    pub fn trim(&mut self, start: f64, duration: Option<f64>) {
        let first = ((start * self.rate as f64).round() as usize).min(self.frames());
        let end = duration.map_or(self.frames(), |d| {
            (first + (d * self.rate as f64).round() as usize).min(self.frames())
        });
        for c in &mut self.channels {
            c.truncate(end);
            c.drain(..first);
        }
        self.loop_range = None;
    }

    pub fn frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }
}

impl Channel {
    fn data_len(&self) -> usize {
        match self.codec {
            Codec::DspAdpcm => (self.samples as usize).div_ceil(14) * 8,
            _ => self.samples as usize * 2,
        }
    }
}

impl Bwav<'_> {
    /// The encoded bytes of channel `i`, de-interleaved; zero-padded at EOF.
    fn channel_data(&self, i: usize) -> Vec<u8> {
        let ch = &self.channels[i];
        let len = ch.data_len();
        let n = self.channels.len();
        let il = self.interleave;
        let first = self.channels[0].offset;
        let uniform = self
            .channels
            .iter()
            .enumerate()
            .all(|(j, c)| c.offset.abs_diff(first + j * il) <= 8);
        let mut out = Vec::with_capacity(len);
        if n == 1 || il == 0 || !uniform || il >= len {
            let end = (ch.offset + len).min(self.data.len());
            out.extend_from_slice(&self.data[ch.offset..end]);
        } else {
            let mut pos = first + i * il;
            while out.len() < len {
                let end = (pos + il).min(self.data.len());
                let start = pos.min(end);
                out.extend_from_slice(&self.data[start..end]);
                out.resize(out.len() + il - (end - start), 0);
                pos += il * n;
            }
        }
        out.resize(len, 0);
        out
    }
}

/// DSP-ADPCM: 8-byte frames of 14 samples, history starting at zero.
pub fn dsp_decode(data: &[u8], coefs: &[i16; 16], samples: usize) -> Vec<i16> {
    let mut out = Vec::with_capacity(samples.min(data.len() / 8 * 14));
    let (mut h1, mut h2) = (0i32, 0i32);
    'frames: for frame in data.chunks_exact(8) {
        let scale = 1i32 << (frame[0] & 0x0F);
        let ci = ((frame[0] >> 4) & 0x0F).min(7) as usize;
        let (c1, c2) = (coefs[ci * 2] as i32, coefs[ci * 2 + 1] as i32);
        for &byte in &frame[1..] {
            for nibble in [byte >> 4, byte & 0x0F] {
                let n = if nibble >= 8 {
                    nibble as i32 - 16
                } else {
                    nibble as i32
                };
                let s = ((((n * scale) << 11) as i64
                    + 1024
                    + c1 as i64 * h1 as i64
                    + c2 as i64 * h2 as i64)
                    >> 11)
                    .clamp(-32768, 32767) as i32;
                out.push(s as i16);
                h2 = h1;
                h1 = s;
                if out.len() >= samples {
                    break 'frames;
                }
            }
        }
    }
    out
}

/// Samples (at 48 kHz) in an Opus packet, from its TOC byte (RFC 6716 3.1).
pub fn opus_packet_samples(packet: &[u8]) -> u64 {
    let Some(&toc) = packet.first() else { return 0 };
    let config = toc >> 3;
    let frame = match config {
        0..=11 => [480, 960, 1920, 2880][(config & 3) as usize],
        12..=15 => [480, 960][(config & 1) as usize],
        _ => [120, 240, 480, 960][(config & 3) as usize],
    };
    let frames = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => packet.get(1).map_or(0, |b| (b & 0x3F) as u64),
    };
    frame * frames
}

fn ogg_crc(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = (i as u32) << 24;
            for _ in 0..8 {
                c = if c & 0x8000_0000 != 0 {
                    (c << 1) ^ 0x04C1_1DB7
                } else {
                    c << 1
                };
            }
            *e = c;
        }
        t
    });
    data.iter().fold(0, |crc, &b| {
        (crc << 8) ^ t[((crc >> 24) as u8 ^ b) as usize]
    })
}

fn ogg_page(out: &mut Vec<u8>, packet: &[u8], seq: u32, granule: u64, flags: u8) {
    let start = out.len();
    let mut lacing = vec![255u8; packet.len() / 255];
    lacing.push((packet.len() % 255) as u8);
    out.extend_from_slice(b"OggS");
    out.push(0);
    out.push(flags);
    out.extend_from_slice(&granule.to_le_bytes());
    out.extend_from_slice(&0x4F4F_5453u32.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.push(lacing.len() as u8);
    out.extend_from_slice(&lacing);
    out.extend_from_slice(packet);
    let crc = ogg_crc(&out[start..]);
    out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());
}

/// Rewraps the Nintendo Opus stream of an Opus channel as mono Ogg Opus.
/// Packets longer than 255 * 255 bytes do not occur in practice.
pub fn opus_to_ogg(data: &[u8], ch: &Channel) -> Result<Vec<u8>> {
    let r = Reader::new(data, Endian::Little);
    let base = ch.offset;
    if r.u32(base)? != 0x8000_0001 {
        return Err(Error::Format("Opus channel without its 0x80000001 header"));
    }
    let rate = r.u32(base + 0x0C)?;
    let pre_skip = r.u16(base + 0x1C)?;
    let chunk = base + r.u32(base + 0x10)? as usize;
    if r.u32(chunk)? != 0x8000_0004 {
        return Err(Error::Format(
            "Opus channel without its 0x80000004 data chunk",
        ));
    }
    let end = (chunk + 8 + r.u32(chunk + 4)? as usize).min(data.len());

    let mut head = b"OpusHead".to_vec();
    head.extend_from_slice(&[1, 1]);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&rate.to_le_bytes());
    head.extend_from_slice(&[0, 0, 0]);
    let mut out = Vec::with_capacity(end - chunk + 4096);
    ogg_page(&mut out, &head, 0, 0, 0x02);
    ogg_page(&mut out, b"OpusTags\0\0\0\0\0\0\0\0", 1, 0, 0);

    // Frames: [u32 BE size][u32 final range][packet].
    let mut packets = Vec::new();
    let mut pos = chunk + 8;
    while pos + 8 <= end {
        let size = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        if size == 0 || pos + 8 + size > end {
            break;
        }
        packets.push(&data[pos + 8..pos + 8 + size]);
        pos += 8 + size;
    }
    let Some(last) = packets.len().checked_sub(1) else {
        return Err(Error::Format("Opus channel without packets"));
    };
    // The last granule position trims the stream to its exact length; it
    // is always counted at 48 kHz (RFC 7845).
    let total = pre_skip as u64 + (ch.samples as u64 * 48_000).div_ceil(rate.max(1) as u64);
    let mut granule = 0;
    for (i, p) in packets.iter().enumerate() {
        granule += opus_packet_samples(p);
        let (g, flags) = if i == last {
            (total, 0x04)
        } else {
            (granule, 0)
        };
        ogg_page(&mut out, p, i as u32 + 2, g, flags);
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct Pcm {
    pub rate: u32,
    /// One vector per channel, all of the same length.
    pub channels: Vec<Vec<i16>>,
    pub layouts: Vec<u16>,
    pub loop_range: Option<(u32, u32)>,
    /// Samples added as silence because a channel ended early.
    pub padded: u32,
}

/// Decodes all channels. `opus` turns one Ogg Opus stream into mono PCM16
/// at the given rate (for example with ffmpeg); it is only called for Opus
/// files.
pub fn decode(
    file: &Bwav<'_>,
    mut opus: impl FnMut(&[u8], u32) -> Result<Vec<i16>>,
) -> Result<Pcm> {
    let mut channels = Vec::with_capacity(file.channels.len());
    let mut padded = 0;
    for (i, ch) in file.channels.iter().enumerate() {
        let n = ch.samples as usize;
        // A channel's samples come from the file's bytes, zero-padded only
        // at its very end: a header that declares far more would decode to
        // gigabytes of silence. The game's files never declare more than
        // the file holds.
        if ch.codec != Codec::Opus && ch.data_len() > file.data.len() + 0x10000 {
            return Err(Error::Invalid(format!(
                "channel {i} declares {n} samples, more than the file holds"
            )));
        }
        let (mut pcm, tolerance) = match ch.codec {
            Codec::Pcm16 => (
                file.channel_data(i)
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]))
                    .collect(),
                16,
            ),
            Codec::DspAdpcm => (dsp_decode(&file.channel_data(i), &ch.coefs, n), 16),
            Codec::Opus => (opus(&opus_to_ogg(file.data, ch)?, ch.rate)?, 960),
        };
        if pcm.len() + tolerance < n {
            return Err(Error::Invalid(format!(
                "channel {i} has {} of {n} samples",
                pcm.len()
            )));
        }
        padded = padded.max(n.saturating_sub(pcm.len()) as u32);
        pcm.resize(n, 0);
        channels.push(pcm);
    }
    let len = channels.iter().map(Vec::len).min().unwrap_or(0);
    channels.iter_mut().for_each(|c| c.truncate(len));
    let first = &file.channels[0];
    Ok(Pcm {
        rate: first.rate,
        channels,
        layouts: file.channels.iter().map(|c| c.layout).collect(),
        loop_range: first.loop_end.map(|e| (first.loop_start, e)),
        padded,
    })
}

/// RIFF WAVE, PCM16. More than two channels use WAVE_FORMAT_EXTENSIBLE
/// with a mask from the channel layouts; a loop adds a `smpl` chunk.
pub fn to_wav(pcm: &Pcm) -> Vec<u8> {
    let n = pcm.channels.len() as u16;
    let frames = pcm.channels.first().map_or(0, Vec::len);
    let block = n * 2;
    let mut fmt = Vec::with_capacity(40);
    fmt.extend_from_slice(&(if n > 2 { 0xFFFEu16 } else { 1 }).to_le_bytes());
    fmt.extend_from_slice(&n.to_le_bytes());
    fmt.extend_from_slice(&pcm.rate.to_le_bytes());
    fmt.extend_from_slice(&(pcm.rate * block as u32).to_le_bytes());
    fmt.extend_from_slice(&block.to_le_bytes());
    fmt.extend_from_slice(&16u16.to_le_bytes());
    if n > 2 {
        let mask = pcm.layouts.iter().fold(0u32, |m, &l| m | 1 << l);
        fmt.extend_from_slice(&22u16.to_le_bytes());
        fmt.extend_from_slice(&16u16.to_le_bytes());
        fmt.extend_from_slice(&mask.to_le_bytes());
        // KSDATAFORMAT_SUBTYPE_PCM
        fmt.extend_from_slice(&[
            1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
        ]);
    }
    let data_len = frames * block as usize;
    let mut out = Vec::with_capacity(data_len + 128);
    out.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
    out.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    out.extend_from_slice(&fmt);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for i in 0..frames {
        for c in &pcm.channels {
            out.extend_from_slice(&c[i].to_le_bytes());
        }
    }
    if let Some((start, end)) = pcm.loop_range {
        let end = end.min(frames as u32);
        let mut smpl = Vec::with_capacity(60);
        for v in [
            0,
            0,
            1_000_000_000 / pcm.rate,
            0,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            start,
            end.saturating_sub(1).max(start),
            0,
            0,
        ] {
            smpl.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(b"smpl");
        out.extend_from_slice(&(smpl.len() as u32).to_le_bytes());
        out.extend_from_slice(&smpl);
    }
    let riff = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&riff.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_matches_reference_formula() {
        // One frame: scale 1 << 2, coefficient pair 1 (c1 = 2048, c2 = 0),
        // so every sample is h1 + 4 * nibble.
        let mut coefs = [0i16; 16];
        coefs[2] = 2048;
        let frame = [0x12, 0x10, 0xF0, 0, 0, 0, 0, 0];
        let out = dsp_decode(&frame, &coefs, 14);
        assert_eq!(&out[..4], &[4, 4, 0, 0]);
        assert_eq!(out.len(), 14);
    }

    #[test]
    fn opus_durations_follow_rfc_6716() {
        assert_eq!(opus_packet_samples(&[31 << 3]), 960); // CELT FB 20 ms
        assert_eq!(opus_packet_samples(&[28 << 3]), 120); // CELT FB 2.5 ms
        assert_eq!(opus_packet_samples(&[3 << 3]), 2880); // SILK NB 60 ms
        assert_eq!(opus_packet_samples(&[(31 << 3) | 1]), 1920);
        assert_eq!(opus_packet_samples(&[(31 << 3) | 3, 5]), 4800);
    }

    #[test]
    fn ogg_crc_known_value() {
        // CRC of an empty Ogg page header with zeroed CRC field, checked
        // against libogg.
        assert_eq!(ogg_crc(b""), 0);
        assert_eq!(ogg_crc(b"OggS"), 0x5FB0A94F);
    }
}
