//! Writing BWAV: a DSP-ADPCM (or PCM16) encoder, new audio laid out like a
//! game file, and the bank stub that announces a stream.
//!
//! Every channel header (0x4C bytes from 0x10) holds:
//!
//! ```text
//! +0x08 total samples u32         +0x0C samples in this file u32
//! +0x30 data offset in the stream +0x34 data offset in this file
//! +0x38 u32 (1 in every game file) +0x3C loop end i32, -1 none
//! +0x40 loop start u32
//! +0x44 DSP loop context: u16 header of the frame holding the loop start,
//!       then the two decoded samples before it (i16 hist1, i16 hist2)
//! ```
//!
//! Streamed music lives in `Sound/Resource/Stream/X.bwav`; the bank that
//! plays it (`BGM_Static.bars`) keeps a copy of its header, the stub,
//! sometimes with the first samples of each channel (prefetch: flag 1 at
//! 0x0C, +0x0C = samples held, +0x34 = where they are in the stub). The
//! game reads the channel offsets, the length and the loop from the stub,
//! so a stream of another length must come with its stub rewritten: with
//! only the stream changed, the second channel is read from the old offset,
//! inside the first channel's data (what sounds like the song starting
//! twice). The stub keeps the stream's CRC32 at 0x08.

use crate::bwav::{self, Codec};
use crate::error::{Error, Result};

const CHANNEL: usize = 0x4C;
const ALIGN: usize = 0x40;

fn put16(d: &mut [u8], o: usize, v: u16) {
    d[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(d: &mut [u8], o: usize, v: u32) {
    d[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn get16(d: &[u8], o: usize) -> Result<u16> {
    d.get(o..o + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or(Error::Format("BWAV: truncated header"))
}

fn get32(d: &[u8], o: usize) -> Result<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or(Error::Format("BWAV: truncated header"))
}

/// CRC-32 (IEEE, as zlib).
pub fn crc32(d: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
            }
            *e = c;
        }
        t
    });
    !d.iter().fold(!0u32, |c, &b| {
        (c >> 8) ^ t[((c ^ b as u32) & 0xFF) as usize]
    })
}

/// Least-squares order-2 predictor of one frame, with the two samples
/// before it as history.
fn frame_predictor(x: &[f64], h1: f64, h2: f64) -> (f64, f64) {
    let (mut a, mut b) = (h1, h2);
    let (mut r11, mut r12, mut r22, mut p1, mut p2) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for &s in x {
        r11 += a * a;
        r12 += a * b;
        r22 += b * b;
        p1 += s * a;
        p2 += s * b;
        b = a;
        a = s;
    }
    let det = r11 * r22 - r12 * r12;
    let (c1, c2) = if det.abs() > 1e-6 * (r11 * r22).max(1.0) {
        ((p1 * r22 - p2 * r12) / det, (p2 * r11 - p1 * r12) / det)
    } else if r11 > 1e-9 {
        (p1 / r11, 0.0)
    } else {
        (0.0, 0.0)
    };
    (c1.clamp(-2.0, 1.999), c2.clamp(-1.0, 0.999))
}

/// Eight predictor pairs (4.11 fixed point) for a channel: (0, 0) for
/// silence and transients, plus a weighted k-means of the per-frame
/// least-squares predictors (weighted by frame energy).
pub fn dsp_coefs(pcm: &[i16]) -> [i16; 16] {
    let x: Vec<f64> = pcm.iter().map(|&s| s as f64).collect();
    let mut points: Vec<(f64, f64, f64)> = Vec::with_capacity(x.len() / 14 + 1);
    for (f, frame) in x.chunks(14).enumerate() {
        let at = f * 14;
        let h1 = if at >= 1 { x[at - 1] } else { 0.0 };
        let h2 = if at >= 2 { x[at - 2] } else { 0.0 };
        let energy: f64 = frame.iter().map(|s| s * s).sum();
        if energy < 1.0 {
            continue;
        }
        let (c1, c2) = frame_predictor(frame, h1, h2);
        points.push((c1, c2, energy.sqrt()));
    }
    let mut centers: Vec<(f64, f64)> = Vec::with_capacity(7);
    if let Some(p) = points.iter().max_by(|a, b| a.2.total_cmp(&b.2)) {
        centers.push((p.0, p.1));
    }
    // Farthest-point start (deterministic), then weighted Lloyd steps.
    while centers.len() < 7 && !points.is_empty() {
        let next = points
            .iter()
            .map(|p| {
                let d = centers
                    .iter()
                    .map(|c| (p.0 - c.0).powi(2) + (p.1 - c.1).powi(2))
                    .fold(f64::MAX, f64::min);
                (d * p.2, p)
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        match next {
            Some((d, p)) if d > 1e-12 => centers.push((p.0, p.1)),
            _ => break,
        }
    }
    for _ in 0..24 {
        let mut acc = vec![(0.0, 0.0, 0.0); centers.len()];
        for p in &points {
            let k = (0..centers.len())
                .min_by(|&i, &j| {
                    let di = (p.0 - centers[i].0).powi(2) + (p.1 - centers[i].1).powi(2);
                    let dj = (p.0 - centers[j].0).powi(2) + (p.1 - centers[j].1).powi(2);
                    di.total_cmp(&dj)
                })
                .unwrap();
            acc[k].0 += p.0 * p.2;
            acc[k].1 += p.1 * p.2;
            acc[k].2 += p.2;
        }
        for (c, a) in centers.iter_mut().zip(&acc) {
            if a.2 > 0.0 {
                *c = (a.0 / a.2, a.1 / a.2);
            }
        }
    }
    let mut out = [0i16; 16];
    for (i, c) in centers.iter().enumerate() {
        out[2 + 2 * i] = (c.0 * 2048.0).round().clamp(-32768.0, 32767.0) as i16;
        out[3 + 2 * i] = (c.1 * 2048.0).round().clamp(-32768.0, 32767.0) as i16;
    }
    out
}

/// One frame decoded as the game does; returns the squared error and the
/// final history, writing nibbles to `nib` and samples to `dec`.
#[allow(clippy::too_many_arguments)]
fn try_frame(
    x: &[i16],
    c1: i64,
    c2: i64,
    shift: u32,
    mut h1: i64,
    mut h2: i64,
    nib: &mut [u8; 14],
    dec: &mut [i16; 14],
) -> (i64, i64, i64) {
    let scale = 1i64 << shift;
    let mut err = 0i64;
    for (j, &s) in x.iter().enumerate() {
        let pred = (1024 + c1 * h1 + c2 * h2) >> 11;
        let d = s as i64 - pred;
        let n = if d >= 0 {
            (d + scale / 2) / scale
        } else {
            -((-d + scale / 2) / scale)
        }
        .clamp(-8, 7);
        let v = (n * scale + pred).clamp(-32768, 32767);
        err += (s as i64 - v).pow(2);
        nib[j] = (n & 0xF) as u8;
        dec[j] = v as i16;
        h2 = h1;
        h1 = v;
    }
    (err, h1, h2)
}

/// A frame encoding: error, header byte, nibbles, decoded samples, and the
/// history after it.
type Candidate = (i64, u8, [u8; 14], [i16; 14], i64, i64);

/// DSP-ADPCM encoding with the given coefficients: for each 14-sample
/// frame, the predictor and scale with the least error, simulating the
/// decoder exactly (history starts at zero). Returns the frames and the
/// samples the game will decode from them.
pub fn dsp_encode(pcm: &[i16], coefs: &[i16; 16]) -> (Vec<u8>, Vec<i16>) {
    let frames = pcm.len().div_ceil(14);
    let mut out = Vec::with_capacity(frames * 8);
    let mut decoded = Vec::with_capacity(frames * 14);
    let (mut h1, mut h2) = (0i64, 0i64);
    let mut padded = [0i16; 14];
    for f in 0..frames {
        let src = &pcm[f * 14..((f + 1) * 14).min(pcm.len())];
        padded[..src.len()].copy_from_slice(src);
        padded[src.len()..].fill(0);
        let x = &padded[..];
        let mut best: Option<Candidate> = None;
        for p in 0..8 {
            let (c1, c2) = (coefs[2 * p] as i64, coefs[2 * p + 1] as i64);
            // The scale the residual needs, estimated with the source as
            // history after the first sample.
            let (mut e1, mut e2, mut peak) = (h1, h2, 0i64);
            for &s in x {
                let pred = (1024 + c1 * e1 + c2 * e2) >> 11;
                peak = peak.max((s as i64 - pred).abs());
                e2 = e1;
                e1 = s as i64;
            }
            let mut need = 0u32;
            while need < 12 && (7i64 << need) + (1i64 << need) / 2 < peak {
                need += 1;
            }
            for shift in need.saturating_sub(1)..=(need + 1).min(12) {
                let (mut nib, mut dec) = ([0u8; 14], [0i16; 14]);
                let (err, n1, n2) = try_frame(x, c1, c2, shift, h1, h2, &mut nib, &mut dec);
                if best.as_ref().is_none_or(|b| err < b.0) {
                    best = Some((err, ((p as u8) << 4) | shift as u8, nib, dec, n1, n2));
                }
            }
        }
        let (_, header, nib, dec, n1, n2) = best.expect("eight predictors tried");
        out.push(header);
        for pair in nib.chunks_exact(2) {
            out.push((pair[0] << 4) | pair[1]);
        }
        decoded.extend_from_slice(&dec);
        h1 = n1;
        h2 = n2;
    }
    decoded.truncate(pcm.len());
    (out, decoded)
}

/// A decoded RIFF WAVE file.
#[derive(Debug, Clone)]
pub struct Wav {
    pub rate: u32,
    pub channels: Vec<Vec<i16>>,
    /// First loop of the `smpl` chunk, as `[start, end)`.
    pub loop_range: Option<(u32, u32)>,
}

/// Reads a WAV file: integer PCM of 8 to 32 bits or 32/64-bit float,
/// plain or WAVE_FORMAT_EXTENSIBLE, converted to PCM16.
pub fn read_wav(d: &[u8]) -> Result<Wav> {
    if d.len() < 12 || &d[..4] != b"RIFF" || &d[8..12] != b"WAVE" {
        return Err(Error::Format("not a RIFF WAVE file"));
    }
    let mut fmt = None;
    let mut data = None;
    let mut looped = None;
    let mut at = 12;
    while at + 8 <= d.len() {
        let id = &d[at..at + 4];
        let len = get32(d, at + 4)? as usize;
        let body = &d[at + 8..(at + 8).saturating_add(len).min(d.len())];
        match id {
            b"fmt " if body.len() >= 16 => fmt = Some(body),
            b"data" => data = Some(body),
            b"smpl" if body.len() >= 36 + 24 && get32(body, 28)? > 0 => {
                let (s, e) = (get32(body, 36 + 8)?, get32(body, 36 + 12)?);
                looped = Some((s, e.saturating_add(1)));
            }
            _ => {}
        }
        at += 8 + len + (len & 1);
    }
    let (fmt, data) = match (fmt, data) {
        (Some(f), Some(d)) => (f, d),
        _ => return Err(Error::Format("WAV without fmt or data chunk")),
    };
    let mut tag = get16(fmt, 0)?;
    let n = get16(fmt, 2)? as usize;
    let rate = get32(fmt, 4)?;
    let bits = get16(fmt, 14)? as usize;
    if tag == 0xFFFE && fmt.len() >= 26 {
        tag = get16(fmt, 24)?;
    }
    let float = match (tag, bits) {
        (1, 8 | 16 | 24 | 32) => false,
        (3, 32 | 64) => true,
        _ => {
            return Err(Error::Unsupported(format!(
                "WAV format {tag} with {bits} bits (use PCM or float)"
            )))
        }
    };
    if n == 0 || n > 8 || rate == 0 {
        return Err(Error::Invalid(format!(
            "WAV with {n} channels at {rate} Hz"
        )));
    }
    let size = bits / 8;
    let frames = data.len() / (size * n);
    let mut channels = vec![Vec::with_capacity(frames); n];
    for f in 0..frames {
        for (c, ch) in channels.iter_mut().enumerate() {
            let s = &data[(f * n + c) * size..][..size];
            let v = match (float, size) {
                (false, 1) => (s[0] as i16 - 128) << 8,
                (false, 2) => i16::from_le_bytes([s[0], s[1]]),
                (false, 3) => i16::from_le_bytes([s[1], s[2]]),
                (false, _) => i16::from_le_bytes([s[2], s[3]]),
                (true, 4) => {
                    let x = f32::from_le_bytes(s.try_into().unwrap()) as f64;
                    (x * 32767.0).round().clamp(-32768.0, 32767.0) as i16
                }
                (true, _) => {
                    let x = f64::from_le_bytes(s.try_into().unwrap());
                    (x * 32767.0).round().clamp(-32768.0, 32767.0) as i16
                }
            };
            ch.push(v);
        }
    }
    Ok(Wav {
        rate,
        channels,
        loop_range: looped.filter(|&(s, e)| s < e && s < frames as u32),
    })
}

/// Audio for [`build_like`].
pub struct Audio<'a> {
    pub rate: u32,
    /// One slice per channel, all of the same length.
    pub channels: Vec<&'a [i16]>,
    /// `[start, end)` in samples; `None`: no loop.
    pub loop_range: Option<(u32, u32)>,
}

/// A BWAV like `template` (version, channel layouts, the constant at
/// +0x38) with `audio` as its content: DSP-ADPCM, or PCM16 when the
/// template is PCM16. Opus templates get DSP-ADPCM, which every NintendoWare
/// player decodes. Channels are contiguous, each aligned to 0x40.
pub fn build_like(template: &[u8], audio: &Audio) -> Result<Vec<u8>> {
    let t = bwav::parse(template)?;
    let n = audio.channels.len();
    if n != t.channels.len() {
        return Err(Error::Invalid(format!(
            "{n} channels for a BWAV of {}",
            t.channels.len()
        )));
    }
    let len = audio.channels.first().map_or(0, |c| c.len());
    if len == 0 || audio.channels.iter().any(|c| c.len() != len) {
        return Err(Error::Invalid(
            "channels of different or zero length".into(),
        ));
    }
    if len > u32::MAX as usize / 2 {
        return Err(Error::Invalid("audio too long".into()));
    }
    let pcm16 = t.channels[0].codec == Codec::Pcm16;
    let (loop_start, loop_end) = match audio.loop_range {
        Some((s, e)) => {
            let e = e.min(len as u32);
            if s >= e {
                return Err(Error::Invalid(format!("loop [{s}, {e}) is empty")));
            }
            (s, e as i32)
        }
        None => (0, -1),
    };

    let mut blocks = Vec::with_capacity(n);
    for samples in &audio.channels {
        if pcm16 {
            let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            blocks.push((data, [0i16; 16], [0u8; 6]));
        } else {
            let coefs = dsp_coefs(samples);
            let (data, decoded) = dsp_encode(samples, &coefs);
            // Loop context: the frame header at the loop start and the two
            // samples the decoder holds when it gets there.
            let mut ctx = [0u8; 6];
            if loop_end >= 0 {
                let s = loop_start as usize;
                let header = data[(s / 14) * 8];
                let at = |i: usize| s.checked_sub(i).map_or(0, |k| decoded[k]);
                ctx[0] = header;
                ctx[2..4].copy_from_slice(&at(1).to_le_bytes());
                ctx[4..6].copy_from_slice(&at(2).to_le_bytes());
            }
            blocks.push((data, coefs, ctx));
        }
    }

    let header = (0x10 + n * CHANNEL).next_multiple_of(ALIGN);
    let mut offsets = Vec::with_capacity(n);
    let mut end = header;
    for (data, _, _) in &blocks {
        offsets.push(end);
        end = (end + data.len()).next_multiple_of(ALIGN);
    }
    let mut out = vec![0u8; end];
    out[..4].copy_from_slice(b"BWAV");
    out[4..6].copy_from_slice(&[0xFF, 0xFE]);
    out[6..8].copy_from_slice(&template[6..8]);
    put16(&mut out, 0x0E, n as u16);
    for (i, ((data, coefs, ctx), &off)) in blocks.iter().zip(&offsets).enumerate() {
        let b = 0x10 + i * CHANNEL;
        let tb = 0x10 + i * CHANNEL;
        put16(&mut out, b, if pcm16 { 0 } else { 1 });
        put16(&mut out, b + 2, t.channels[i].layout);
        put32(&mut out, b + 4, audio.rate);
        put32(&mut out, b + 8, len as u32);
        put32(&mut out, b + 0x0C, len as u32);
        for (k, c) in coefs.iter().enumerate() {
            out[b + 0x10 + 2 * k..b + 0x12 + 2 * k].copy_from_slice(&c.to_le_bytes());
        }
        put32(&mut out, b + 0x30, off as u32);
        put32(&mut out, b + 0x34, off as u32);
        put32(&mut out, b + 0x38, get32(template, tb + 0x38)?);
        put32(&mut out, b + 0x3C, loop_end as u32);
        put32(&mut out, b + 0x40, loop_start);
        out[b + 0x44..b + 0x4A].copy_from_slice(ctx);
        out[off..off + data.len()].copy_from_slice(data);
    }
    let crc = crc32(&out[offsets[0]..]);
    put32(&mut out, 8, crc);
    Ok(out)
}

/// One encoded Opus channel: packets with the encoder's final range after
/// each, and the samples the decoder drops at the start.
pub struct OpusChannel {
    pub packets: Vec<(Vec<u8>, u32)>,
    pub pre_skip: u16,
}

/// The Nintendo Opus stream of one channel, as the game stores it:
///
/// ```text
/// 0x80000001, size 0x18: u8 version 0, u8 channels 1, u16 frame size 0
///   (variable), u32 rate, u32 data chunk offset 0x20, u32 0, u32 0,
///   u32 pre-skip
/// 0x80000004, size: packets as [u32 BE size][u32 BE final range][packet]
/// ```
pub fn opus_stream(ch: &OpusChannel, rate: u32) -> Vec<u8> {
    let body: usize = ch.packets.iter().map(|(p, _)| 8 + p.len()).sum();
    let mut out = Vec::with_capacity(0x28 + body);
    out.extend_from_slice(&0x8000_0001u32.to_le_bytes());
    out.extend_from_slice(&0x18u32.to_le_bytes());
    out.extend_from_slice(&[0, 1, 0, 0]);
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&0x20u32.to_le_bytes());
    out.extend_from_slice(&[0; 8]);
    out.extend_from_slice(&(ch.pre_skip as u32).to_le_bytes());
    out.extend_from_slice(&0x8000_0004u32.to_le_bytes());
    out.extend_from_slice(&(body as u32).to_le_bytes());
    for (p, range) in &ch.packets {
        out.extend_from_slice(&(p.len() as u32).to_be_bytes());
        out.extend_from_slice(&range.to_be_bytes());
        out.extend_from_slice(p);
    }
    out
}

/// An Opus BWAV like `template` (version, layouts, the constant at +0x38)
/// holding `channels`, each `samples` long at `rate`. Like the game's
/// voices, the last channel is not padded.
pub fn build_opus_like(
    template: &[u8],
    rate: u32,
    samples: u32,
    loop_range: Option<(u32, u32)>,
    channels: &[OpusChannel],
) -> Result<Vec<u8>> {
    let t = bwav::parse(template)?;
    let n = channels.len();
    if n != t.channels.len() {
        return Err(Error::Invalid(format!(
            "{n} channels for a BWAV of {}",
            t.channels.len()
        )));
    }
    if samples == 0 || channels.iter().any(|c| c.packets.is_empty()) {
        return Err(Error::Invalid("no samples".into()));
    }
    let (loop_start, loop_end) = match loop_range {
        Some((s, e)) if s < e.min(samples) => (s, e.min(samples) as i32),
        Some((s, e)) => return Err(Error::Invalid(format!("loop [{s}, {e}) is empty"))),
        None => (0, -1),
    };
    let streams: Vec<Vec<u8>> = channels.iter().map(|c| opus_stream(c, rate)).collect();
    let header = (0x10 + n * CHANNEL).next_multiple_of(ALIGN);
    let mut offsets = Vec::with_capacity(n);
    let mut end = header;
    for (i, s) in streams.iter().enumerate() {
        offsets.push(end);
        end += s.len();
        if i + 1 < n {
            end = end.next_multiple_of(ALIGN);
        }
    }
    let mut out = vec![0u8; end];
    out[..4].copy_from_slice(b"BWAV");
    out[4..6].copy_from_slice(&[0xFF, 0xFE]);
    out[6..8].copy_from_slice(&template[6..8]);
    put16(&mut out, 0x0E, n as u16);
    for (i, (s, &off)) in streams.iter().zip(&offsets).enumerate() {
        let b = 0x10 + i * CHANNEL;
        put16(&mut out, b, 2);
        put16(&mut out, b + 2, t.channels[i].layout);
        put32(&mut out, b + 4, rate);
        put32(&mut out, b + 8, samples);
        put32(&mut out, b + 0x0C, samples);
        put32(&mut out, b + 0x30, off as u32);
        put32(&mut out, b + 0x34, off as u32);
        put32(&mut out, b + 0x38, get32(template, b + 0x38)?);
        put32(&mut out, b + 0x3C, loop_end as u32);
        put32(&mut out, b + 0x40, loop_start);
        out[off..off + s.len()].copy_from_slice(s);
    }
    let crc = crc32(&out[offsets[0]..]);
    put32(&mut out, 8, crc);
    Ok(out)
}

/// The bank stub of `stream`, rewritten from `stub` (the stub of the file
/// it replaces): same size and prefetch length, with the stream's CRC,
/// lengths, offsets, coefficients and loop, and its first samples as the
/// prefetch.
pub fn stub_like(stub: &[u8], stream: &[u8]) -> Result<Vec<u8>> {
    let s = bwav::parse(stream)?;
    if !bwav::is_bwav(stub) || stub.len() < 0x10 {
        return Err(Error::Format("not a BWAV stub"));
    }
    let n = get16(stub, 0x0E)? as usize;
    if n != s.channels.len() {
        return Err(Error::Invalid(format!(
            "the stub has {n} channels and the stream {}",
            s.channels.len()
        )));
    }
    if stub.len() < 0x10 + n * CHANNEL {
        return Err(Error::Format("BWAV stub: truncated header"));
    }
    if get16(stream, 0x0C)? != 0 {
        return Err(Error::Invalid(
            "the stream is itself a prefetch stub".into(),
        ));
    }
    let prefetch = get16(stub, 0x0C)? == 1;
    // The game's Opus streams have bare stubs; an Opus stream behind a
    // prefetching stub (tried: Navi's voices) aborts the game on a file
    // read out of range.
    if prefetch && s.channels.iter().any(|c| c.codec == Codec::Opus) {
        return Err(Error::Invalid(
            "an Opus stream cannot replace a prefetched (DSP) one".into(),
        ));
    }
    let mut out = stub.to_vec();
    out[8..12].copy_from_slice(&stream[8..12]);
    let per = |codec: u16, samples: usize| match codec {
        1 => samples.div_ceil(14) * 8,
        _ => samples * 2,
    };
    for (i, ch) in s.channels.iter().enumerate() {
        let b = 0x10 + i * CHANNEL;
        let old_codec = get16(stub, b)?;
        let held_before = get32(stub, b + 0x0C)?;
        let at_before = get32(stub, b + 0x34)? as usize;
        // Everything but the prefetch fields comes from the stream.
        out[b..b + CHANNEL].copy_from_slice(&stream[b..b + CHANNEL]);
        if !prefetch {
            put32(&mut out, b + 0x0C, 0);
            continue;
        }
        let new_codec = if ch.codec == Codec::DspAdpcm { 1 } else { 0 };
        let per_new = |samples: usize| per(new_codec, samples);
        let held = held_before.min(ch.samples);
        let room = per(old_codec, held_before as usize);
        let bytes = per_new(held as usize).min(room);
        let src = stream
            .get(ch.offset..ch.offset + bytes)
            .ok_or(Error::Format("BWAV: stream shorter than its prefetch"))?;
        let dst = out
            .get_mut(at_before..at_before + room)
            .ok_or(Error::Format("BWAV stub: prefetch outside the stub"))?;
        dst.fill(0);
        dst[..bytes].copy_from_slice(src);
        put32(&mut out, b + 0x0C, held);
        put32(&mut out, b + 0x34, at_before as u32);
    }
    Ok(out)
}

/// Whether a BARS bank lists a track named `name` (by the CRC32 table at
/// 0x10, without parsing the records).
pub fn bank_lists(bank: &[u8], name: &str) -> bool {
    if !crate::bars::is_bars(bank) || bank.len() < 0x10 {
        return false;
    }
    let n = get32(bank, 0x0C).unwrap_or(0) as usize;
    let want = crc32(name.as_bytes());
    (0..n).any(|i| get32(bank, 0x10 + 4 * i).is_ok_and(|c| c == want))
}

/// Rewrites, in place, the stub of track `name` in a BARS bank for the
/// new `stream`. Returns false when the bank has no stub of that name.
pub fn patch_bank(bank: &mut [u8], name: &str, stream: &[u8]) -> Result<bool> {
    let base = bank.as_ptr() as usize;
    let hit = crate::bars::parse(bank)?
        .into_iter()
        .find(|t| t.name == name)
        .and_then(|t| t.audio)
        .filter(|a| bwav::is_header_only(a))
        .map(|a| (a.as_ptr() as usize - base, a.len()));
    let Some((at, len)) = hit else {
        return Ok(false);
    };
    let stub = stub_like(&bank[at..at + len], stream)?;
    bank[at..at + len].copy_from_slice(&stub);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(len: usize, freq: f64, amp: f64) -> Vec<i16> {
        (0..len)
            .map(|i| (amp * (i as f64 * freq * std::f64::consts::TAU / 48000.0).sin()) as i16)
            .collect()
    }

    /// A minimal DSP BWAV of `n` channels with one frame each.
    fn minimal(n: usize) -> Vec<u8> {
        let head = (0x10 + n * CHANNEL).next_multiple_of(ALIGN);
        let mut d = vec![0u8; head + n * ALIGN];
        d[..4].copy_from_slice(b"BWAV");
        d[4..6].copy_from_slice(&[0xFF, 0xFE]);
        put16(&mut d, 6, 1);
        put16(&mut d, 0x0E, n as u16);
        for i in 0..n {
            let b = 0x10 + i * CHANNEL;
            put16(&mut d, b, 1);
            put16(&mut d, b + 2, i as u16);
            put32(&mut d, b + 4, 48000);
            put32(&mut d, b + 8, 14);
            put32(&mut d, b + 0x0C, 14);
            put32(&mut d, b + 0x30, (head + i * ALIGN) as u32);
            put32(&mut d, b + 0x34, (head + i * ALIGN) as u32);
            put32(&mut d, b + 0x38, 1);
            put32(&mut d, b + 0x3C, u32::MAX);
        }
        d
    }

    /// A stereo DSP stream of `samples` samples.
    fn template(samples: usize) -> Vec<u8> {
        let a = tone(samples, 440.0, 8000.0);
        build_like(
            &minimal(2),
            &Audio {
                rate: 48000,
                channels: vec![&a, &a],
                loop_range: Some((0, samples as u32)),
            },
        )
        .unwrap()
    }

    #[test]
    fn wav_round_trip_keeps_samples_and_loop() {
        let x = tone(5000, 440.0, 9000.0);
        let y: Vec<i16> = x.iter().map(|v| v / 2).collect();
        let pcm = crate::bwav::Pcm {
            rate: 32000,
            channels: vec![x.clone(), y.clone()],
            layouts: vec![0, 1],
            loop_range: Some((100, 4000)),
            padded: 0,
        };
        let w = read_wav(&crate::bwav::to_wav(&pcm)).unwrap();
        assert_eq!(w.rate, 32000);
        assert_eq!(w.channels, vec![x, y]);
        assert_eq!(w.loop_range, Some((100, 4000)));
    }

    #[test]
    fn crc_matches_zlib() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn dsp_round_trip_is_clean() {
        let x: Vec<i16> = tone(48000, 440.0, 12000.0)
            .iter()
            .zip(tone(48000, 1234.0, 3000.0))
            .map(|(a, b)| a.saturating_add(b))
            .collect();
        let coefs = dsp_coefs(&x);
        let (data, decoded) = dsp_encode(&x, &coefs);
        assert_eq!(decoded, crate::bwav::dsp_decode(&data, &coefs, x.len()));
        let signal: f64 = x.iter().map(|&s| (s as f64).powi(2)).sum();
        let noise: f64 = x
            .iter()
            .zip(&decoded)
            .map(|(&a, &b)| (a as f64 - b as f64).powi(2))
            .sum();
        let snr = 10.0 * (signal / noise).log10();
        assert!(snr > 30.0, "SNR {snr:.1} dB");
    }

    #[test]
    fn longer_audio_moves_every_channel_offset() {
        let t = template(30_000);
        let longer = tone(100_000, 220.0, 6000.0);
        let out = build_like(
            &t,
            &Audio {
                rate: 48000,
                channels: vec![&longer, &longer],
                loop_range: Some((1000, 100_000)),
            },
        )
        .unwrap();
        let p = crate::bwav::parse(&out).unwrap();
        assert_eq!(p.channels[0].codec, Codec::DspAdpcm);
        assert_eq!(p.channels[1].samples, 100_000);
        assert_eq!(p.channels[1].offset % ALIGN, 0);
        assert_eq!(
            get32(&out, 0x10 + CHANNEL + 0x30).unwrap() as usize,
            p.channels[1].offset
        );
        assert!(p.channels[1].offset >= p.channels[0].offset + 100_000usize.div_ceil(14) * 8);
        assert_eq!(p.channels[0].loop_start, 1000);
        assert_eq!(p.channels[0].loop_end, Some(100_000));
        let pcm = crate::bwav::decode(&p, |_, _| unreachable!()).unwrap();
        assert_eq!(pcm.channels[0].len(), 100_000);
        // Loop context = the decoder's state at the loop start.
        let hist1 = i16::from_le_bytes([out[0x10 + 0x46], out[0x10 + 0x47]]);
        assert_eq!(hist1, pcm.channels[0][999]);
        assert_eq!(
            out[0x10 + 0x44],
            out[p.channels[0].offset + (1000 / 14) * 8]
        );
    }

    #[test]
    fn stubs_follow_the_new_stream() {
        let old = template(30_000);
        // A bare stub and a prefetch stub of the old stream.
        let mut bare = old[..0x10 + 2 * CHANNEL].to_vec();
        bare.resize(0xC0, 0);
        for i in 0..2 {
            put32(&mut bare, 0x10 + i * CHANNEL + 0x0C, 0);
        }
        let mut pre = bare.clone();
        put16(&mut pre, 0x0C, 1);
        pre.resize(0xC0 + 2 * 512, 0);
        for i in 0..2 {
            put32(&mut pre, 0x10 + i * CHANNEL + 0x0C, 14 * 64);
            put32(&mut pre, 0x10 + i * CHANNEL + 0x34, (0xC0 + i * 512) as u32);
        }
        let x = tone(90_000, 330.0, 9000.0);
        let new = build_like(
            &old,
            &Audio {
                rate: 48000,
                channels: vec![&x, &x],
                loop_range: None,
            },
        )
        .unwrap();
        let p = crate::bwav::parse(&new).unwrap();

        let b = stub_like(&bare, &new).unwrap();
        assert_eq!(b.len(), bare.len());
        assert_eq!(b[8..12], new[8..12]);
        for (i, ch) in p.channels.iter().enumerate() {
            let c = 0x10 + i * CHANNEL;
            assert_eq!(get32(&b, c + 0x08).unwrap(), 90_000);
            assert_eq!(get32(&b, c + 0x0C).unwrap(), 0);
            assert_eq!(get32(&b, c + 0x30).unwrap() as usize, ch.offset);
            assert_eq!(get32(&b, c + 0x3C).unwrap(), u32::MAX);
        }

        let s = stub_like(&pre, &new).unwrap();
        assert_eq!(s.len(), pre.len());
        for (i, ch) in p.channels.iter().enumerate() {
            let c = 0x10 + i * CHANNEL;
            assert_eq!(get32(&s, c + 0x0C).unwrap(), 14 * 64);
            let at = get32(&s, c + 0x34).unwrap() as usize;
            assert_eq!(at, 0xC0 + i * 512);
            let src = ch.offset;
            assert_eq!(s[at..at + 512], new[src..src + 512]);
            assert_eq!(get32(&s, c + 0x30).unwrap() as usize, src);
        }
    }

    #[test]
    fn opus_stream_reads_back_like_the_games() {
        let mut tpl = minimal(1);
        put16(&mut tpl, 0x10, 2);
        let packets: Vec<(Vec<u8>, u32)> = (0..3u8)
            .map(|i| (vec![0xF8, i, i + 1, 0x55], 0x0100_0000 * (i as u32 + 1)))
            .collect();
        let ch = OpusChannel {
            packets: packets.clone(),
            pre_skip: 120,
        };
        let out = build_opus_like(&tpl, 48000, 2000, None, &[ch]).unwrap();
        let b = bwav::parse(&out).unwrap();
        assert_eq!(b.channels[0].codec, Codec::Opus);
        assert_eq!(b.channels[0].samples, 2000);
        assert_eq!(get32(&out, 8).unwrap(), crc32(&out[0x80..]));
        // Frames: [u32 BE size][u32 BE final range][packet].
        let mut at = 0x80 + 0x28;
        for (p, r) in &packets {
            assert_eq!(
                u32::from_be_bytes(out[at..at + 4].try_into().unwrap()) as usize,
                p.len()
            );
            assert_eq!(
                u32::from_be_bytes(out[at + 4..at + 8].try_into().unwrap()),
                *r
            );
            assert_eq!(&out[at + 8..at + 8 + p.len()], &p[..]);
            at += 8 + p.len();
        }
        assert_eq!(at, out.len());
        let ogg = bwav::opus_to_ogg(&out, &b.channels[0]).unwrap();
        assert!(ogg.starts_with(b"OggS"));
    }
}
