//! Writing BARS sound banks: rebuilding a bank with tracks replaced or
//! added, or building one from scratch.
//!
//! Layout (version 0x0102, as every bank of Ocarina of Time):
//!
//! ```text
//! +0x00 "BARS", u32 file size, FF FE, u16 version, u32 track count
//! +0x10 u32 CRC32 of each track name, sorted
//!       {u32 AMTA offset, u32 BWAV offset} per track, in that order
//!       u32 count, then the sorted CRC32s of the tracks that loop
//!       AMTA records, back to back (each a multiple of 4 bytes)
//!       BWAVs, each aligned to 0x40, in track order; tracks with the same
//!       audio share one copy. The file ends with the last BWAV
//! ```
//!
//! AMTA (version 5): `+0x08` size, `+0x24` name offset (from that field),
//! `+0x28` CRC32 of the name, `+0x2C` flags (1: a stream in
//! `Sound/Resource/Stream`, 2: samples in the bank, 4: loops), and, in the
//! 0x14 bytes before the name, the loudness of the audio as four floats:
//! sample peak, the highest RMS over 300 ms, the highest momentary
//! loudness and the integrated loudness (ITU-R BS.1770, LUFS; -96 for
//! silence).

use crate::bars;
use crate::bwav;
use crate::error::{Error, Result};

/// One track: its AMTA record and its audio (a whole BWAV, or the stub of
/// a stream).
#[derive(Debug, Clone, PartialEq)]
pub struct BankTrack {
    pub name: String,
    pub amta: Vec<u8>,
    pub audio: Vec<u8>,
}

/// A whole bank.
#[derive(Debug, Clone, PartialEq)]
pub struct Bank {
    pub version: u16,
    pub tracks: Vec<BankTrack>,
    /// Bytes after the size the header declares (a few banks have one).
    pub trailer: Vec<u8>,
}

/// The bank version Ocarina of Time uses.
pub const VERSION: u16 = 0x0102;
const ALIGN: usize = 0x40;

fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or(Error::Format("BARS: truncated"))
}

fn put32(d: &mut [u8], o: usize, v: u32) {
    d[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

/// CRC-32 (IEEE) of a track name.
pub fn name_crc(name: &str) -> u32 {
    crate::bwav_write::crc32(name.as_bytes())
}

/// Reads a bank into owned tracks (in file order).
pub fn read(d: &[u8]) -> Result<Bank> {
    let tracks = bars::parse(d)?;
    let n = tracks.len();
    let table = 0x10 + 4 * n;
    let version = u16::from_le_bytes([d[10], d[11]]);
    let declared = (u32_at(d, 4)? as usize).min(d.len());
    let start = d.as_ptr() as usize;
    let mut out = Vec::with_capacity(n);
    for (i, t) in tracks.into_iter().enumerate() {
        let a = u32_at(d, table + 8 * i)? as usize;
        let size = u32_at(d, a + 8)? as usize;
        let amta = d
            .get(a..a + size)
            .ok_or(Error::Format("BARS: AMTA out of range"))?
            .to_vec();
        let audio = t
            .audio
            .ok_or(Error::Format("BARS: a track without audio"))?;
        // The block runs to the next one (its padding included), the last
        // one to the declared size.
        let from = audio.as_ptr() as usize - start;
        let audio = &audio[..audio.len().min(declared.saturating_sub(from))];
        out.push(BankTrack {
            name: t.name,
            amta,
            audio: audio.to_vec(),
        });
    }
    Ok(Bank {
        version,
        tracks: out,
        trailer: d[declared..].to_vec(),
    })
}

/// The AMTA flags of a track (`+0x2C`).
pub fn flags(amta: &[u8]) -> u32 {
    u32_at(amta, 0x2C).unwrap_or(0)
}

/// Writes `bank`: tracks sorted by the CRC32 of their names (as their
/// AMTA records hold it), identical audio stored once.
pub fn write(bank: &Bank) -> Result<Vec<u8>> {
    let mut tracks: Vec<(u32, &BankTrack)> = bank
        .tracks
        .iter()
        .map(|t| Ok((u32_at(&t.amta, 0x28)?, t)))
        .collect::<Result<_>>()?;
    tracks.sort_by_key(|t| t.0);
    if tracks.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(Error::Invalid(
            "two tracks with the same name (or CRC32)".into(),
        ));
    }
    let n = tracks.len();
    let loops: Vec<u32> = tracks
        .iter()
        .filter(|t| flags(&t.1.amta) & 4 != 0)
        .map(|t| t.0)
        .collect();
    let mut out = Vec::new();
    out.extend_from_slice(b"BARS\0\0\0\0\xFF\xFE");
    out.extend_from_slice(&bank.version.to_le_bytes());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    for (crc, _) in &tracks {
        out.extend_from_slice(&crc.to_le_bytes());
    }
    let table = out.len();
    out.resize(table + 8 * n, 0);
    out.extend_from_slice(&(loops.len() as u32).to_le_bytes());
    for c in &loops {
        out.extend_from_slice(&c.to_le_bytes());
    }
    for (i, (_, t)) in tracks.iter().enumerate() {
        if t.amta.len() % 4 != 0 || !t.amta.starts_with(b"AMTA") {
            return Err(Error::Invalid(format!("{}: bad AMTA record", t.name)));
        }
        let at = out.len() as u32;
        put32(&mut out, table + 8 * i, at);
        out.extend_from_slice(&t.amta);
    }
    let mut placed: Vec<(&[u8], u32)> = Vec::new();
    for (i, (_, t)) in tracks.iter().enumerate() {
        let at = match placed.iter().find(|p| p.0 == t.audio.as_slice()) {
            Some(p) => p.1,
            None => {
                out.resize(out.len().next_multiple_of(ALIGN), 0);
                let at = out.len() as u32;
                out.extend_from_slice(&t.audio);
                placed.push((&t.audio, at));
                at
            }
        };
        put32(&mut out, table + 8 * i + 4, at);
    }
    let len = out.len() as u32;
    put32(&mut out, 4, len);
    out.extend_from_slice(&bank.trailer);
    Ok(out)
}

/// The offset of the name in an AMTA record.
fn name_at(amta: &[u8]) -> Result<usize> {
    let at = 0x24 + u32_at(amta, 0x24)? as usize;
    if at < 0x40 || at > amta.len() {
        return Err(Error::Format("AMTA: bad name offset"));
    }
    Ok(at)
}

/// An AMTA record like `template` for a track `name` holding `audio` (a
/// whole BWAV): name, CRC, size, flags (in the bank, loop as the audio)
/// and loudness set; everything else kept.
pub fn amta_like(template: &[u8], name: &str, audio: &[u8]) -> Result<Vec<u8>> {
    let at = name_at(template)?;
    let mut a = template[..at].to_vec();
    a.extend_from_slice(name.as_bytes());
    a.push(0);
    a.resize(a.len().next_multiple_of(4), 0);
    let size = a.len() as u32;
    put32(&mut a, 8, size);
    put32(&mut a, 0x28, name_crc(name));
    let (pcm, rate, looped) = decode(audio)?;
    let f = flags(template) & !7 | 2 | if looped { 4 } else { 0 };
    put32(&mut a, 0x2C, f);
    let l = loudness(&pcm, rate);
    for (k, v) in l.iter().enumerate() {
        a[at - 0x14 + 4 * k..at - 0x10 + 4 * k].copy_from_slice(&v.to_le_bytes());
    }
    Ok(a)
}

/// The fixed part of a sound-effect AMTA record (version 5) up to its
/// name, as the game's banks have it; [`amta_like`] fills in the rest.
const AMTA_TEMPLATE: [u8; 0x4C] = {
    let mut a = [0u8; 0x4C];
    let head: [u8; 8] = *b"AMTA\xFF\xFE\x00\x05";
    let mut i = 0;
    while i < 8 {
        a[i] = head[i];
        i += 1;
    }
    a[0x10] = 0x34; // offset of the info block, from +0x10
    a[0x24] = 0x28; // name offset, from +0x24
    a[0x2C] = 0x02; // flags: samples in the bank
    a[0x30] = 0x01;
    a[0x31] = 0x01;
    a[0x33] = 0x04;
    a[0x34] = 0x4F;
    a
};

/// A new AMTA record for a track of a bank built from scratch.
pub fn amta_new(name: &str, audio: &[u8]) -> Result<Vec<u8>> {
    amta_like(&AMTA_TEMPLATE, name, audio)
}

/// A header-only BWAV for `channels` of DSP-ADPCM at `rate`, to encode
/// new tracks with [`crate::bwav_write::build_like`] when the bank has
/// none to copy.
pub fn bwav_template(channels: usize, rate: u32) -> Result<Vec<u8>> {
    if channels == 0 || channels > 8 {
        return Err(Error::Invalid(format!("{channels} channels")));
    }
    // One silent frame per channel, so that the file reads as a BWAV.
    let header = (0x10 + channels * 0x4C).next_multiple_of(ALIGN);
    let mut d = vec![0u8; header + channels * ALIGN];
    d[..8].copy_from_slice(b"BWAV\xFF\xFE\x01\x00");
    d[0x0E..0x10].copy_from_slice(&(channels as u16).to_le_bytes());
    for i in 0..channels {
        let b = 0x10 + i * 0x4C;
        d[b..b + 2].copy_from_slice(&1u16.to_le_bytes());
        let layout: u16 = if channels == 1 { 2 } else { i as u16 };
        d[b + 2..b + 4].copy_from_slice(&layout.to_le_bytes());
        put32(&mut d, b + 4, rate);
        put32(&mut d, b + 8, 14);
        put32(&mut d, b + 0x0C, 14);
        put32(&mut d, b + 0x30, (header + i * ALIGN) as u32);
        put32(&mut d, b + 0x34, (header + i * ALIGN) as u32);
        put32(&mut d, b + 0x38, 1);
        put32(&mut d, b + 0x3C, u32::MAX);
    }
    Ok(d)
}

/// The channels of a whole BWAV as floats, its rate and whether it loops.
fn decode(audio: &[u8]) -> Result<(Vec<Vec<f32>>, u32, bool)> {
    let b = bwav::parse(audio)?;
    let rate = b.channels.first().map_or(48_000, |c| c.rate);
    let looped = b.channels.first().is_some_and(|c| c.loop_end.is_some());
    let pcm = bwav::decode(&b, |_, _| {
        Err(Error::Invalid(
            "loudness of an Opus track is not computed".into(),
        ))
    })?
    .channels
    .into_iter()
    .map(|c| c.into_iter().map(|s| s as f32 / 32768.0).collect())
    .collect();
    Ok((pcm, rate, looped))
}

/// One biquad section.
fn biquad(x: &[f32], b: [f64; 3], a: [f64; 3]) -> Vec<f64> {
    let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
    x.iter()
        .map(|&v| {
            let v = v as f64;
            let o = b[0] * v + b[1] * x1 + b[2] * x2 - a[1] * y1 - a[2] * y2;
            (x2, x1, y2, y1) = (x1, v, y1, o);
            o
        })
        .collect()
}

/// Mean square of each window of `win` seconds every 100 ms, from the
/// start until a window starts past the end (zero padded), summed over
/// channels.
fn windows(chans: &[Vec<f64>], rate: u32, win: f64) -> Vec<f64> {
    let len = chans.first().map_or(0, Vec::len);
    let w = ((win * rate as f64) as usize).max(1);
    let step = ((0.1 * rate as f64) as usize).max(1);
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        let s: f64 = chans
            .iter()
            .map(|c| {
                c[i.min(len)..(i + w).min(len)]
                    .iter()
                    .map(|v| v * v)
                    .sum::<f64>()
            })
            .sum();
        out.push(s / w as f64);
        i += step;
        if i >= len {
            break;
        }
    }
    out
}

/// Peak, highest 300 ms RMS, highest momentary and integrated loudness
/// (BS.1770, K-weighting for 48 kHz), as the game's AMTA records hold
/// them.
pub fn loudness(pcm: &[Vec<f32>], rate: u32) -> [f32; 4] {
    let n = pcm.len().max(1) as f64;
    let peak = pcm.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
    let plain: Vec<Vec<f64>> = pcm
        .iter()
        .map(|c| c.iter().map(|&v| v as f64).collect())
        .collect();
    let rms = (windows(&plain, rate, 0.3).into_iter().fold(0f64, f64::max) / n).sqrt();
    let k: Vec<Vec<f64>> = pcm
        .iter()
        .map(|c| {
            let s1: Vec<f32> = biquad(
                c,
                [1.53512485958697, -2.69169618940638, 1.19839281085285],
                [1.0, -1.69065929318241, 0.73248077421585],
            )
            .into_iter()
            .map(|v| v as f32)
            .collect();
            biquad(
                &s1,
                [1.0, -2.0, 1.0],
                [1.0, -1.99004745483398, 0.99007225036621],
            )
        })
        .collect();
    let blocks = windows(&k, rate, 0.4);
    let lufs = |m: f64| {
        if m > 0.0 {
            -0.691 + 10.0 * m.log10()
        } else {
            -96.0
        }
    };
    let momentary = blocks.iter().map(|&m| lufs(m)).fold(-96f64, f64::max);
    let gated: Vec<f64> = blocks
        .iter()
        .copied()
        .filter(|&m| lufs(m) > -70.0)
        .collect();
    let integrated = if gated.is_empty() {
        -96.0
    } else {
        let rel = lufs(gated.iter().sum::<f64>() / gated.len() as f64) - 10.0;
        let g2: Vec<f64> = gated.into_iter().filter(|&m| lufs(m) > rel).collect();
        lufs(g2.iter().sum::<f64>() / g2.len().max(1) as f64)
    };
    [peak, rms as f32, momentary as f32, integrated as f32]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bwav_write::{build_like, Audio};

    fn track(name: &str, tone: i16) -> BankTrack {
        let pcm: Vec<i16> = (0..4800)
            .map(|i| if i % 50 < 25 { tone } else { -tone })
            .collect();
        let t = bwav_template(1, 48_000).unwrap();
        let audio = build_like(
            &t,
            &Audio {
                rate: 48_000,
                channels: vec![&pcm],
                loop_range: None,
            },
        )
        .unwrap();
        BankTrack {
            name: name.into(),
            amta: amta_new(name, &audio).unwrap(),
            audio,
        }
    }

    #[test]
    fn bank_from_scratch_reads_back() {
        let bank = Bank {
            version: VERSION,
            tracks: vec![track("SE_B", 8000), track("SE_A", 4000)],
            trailer: Vec::new(),
        };
        let d = write(&bank).unwrap();
        let back = read(&d).unwrap();
        let mut want = bank.tracks.clone();
        want.sort_by_key(|t| name_crc(&t.name));
        assert_eq!(back.trailer, Vec::<u8>::new());
        assert_eq!(back.tracks, want);
        assert_eq!(write(&back).unwrap(), d);
        assert_eq!(
            u32::from_le_bytes(d[4..8].try_into().unwrap()) as usize,
            d.len()
        );
        // Loudness of a square wave: peak and RMS of its amplitude.
        let a = &back.tracks.iter().find(|t| t.name == "SE_B").unwrap().amta;
        let peak = f32::from_le_bytes(a[0x38..0x3C].try_into().unwrap());
        assert!((peak - 8000.0 / 32768.0).abs() < 0.02, "{peak}");
        assert_eq!(flags(a), 2);
    }

    #[test]
    fn shared_audio_is_stored_once() {
        let a = track("SE_A", 4000);
        let mut b = a.clone();
        b.name = "SE_B".into();
        b.amta = amta_like(&a.amta, "SE_B", &a.audio).unwrap();
        let d = write(&Bank {
            version: VERSION,
            tracks: vec![a.clone(), b],
            trailer: Vec::new(),
        })
        .unwrap();
        let t = bars::parse(&d).unwrap();
        assert_eq!(t.len(), 2);
        assert!(d.len() < 2 * a.audio.len());
    }
}

/// Every bank under `NX2_BARS_DIR` (plain `.bars` files) must come back
/// byte-identical from [`read`] and [`write`].
#[cfg(test)]
#[test]
#[ignore = "needs NX2_BARS_DIR with the game's banks"]
fn game_banks_round_trip() {
    fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "bars") {
                out.push(p);
            }
        }
    }
    let dir = std::env::var("NX2_BARS_DIR").expect("NX2_BARS_DIR");
    let mut files = Vec::new();
    walk(std::path::Path::new(&dir), &mut files);
    let mut bad = Vec::new();
    for f in &files {
        let d = std::fs::read(f).unwrap();
        match read(&d).and_then(|b| write(&b)) {
            Ok(w) if w == d => {}
            Ok(w) => {
                let at = w
                    .iter()
                    .zip(&d)
                    .position(|(a, b)| a != b)
                    .unwrap_or(w.len().min(d.len()));
                bad.push(format!(
                    "{}: differs at {at:#x} ({} vs {})",
                    f.display(),
                    w.len(),
                    d.len()
                ))
            }
            Err(e) => bad.push(format!("{}: {e}", f.display())),
        }
    }
    assert!(
        bad.is_empty(),
        "{} of {}:\n{}",
        bad.len(),
        files.len(),
        bad[..bad.len().min(10)].join("\n")
    );
    eprintln!("{} banks round-trip", files.len());
}
