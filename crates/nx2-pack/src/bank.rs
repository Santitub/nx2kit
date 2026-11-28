//! `X.bars.d/` in a mod: the tracks of a sound bank.
//!
//! ```text
//! T.wav (or .flac, .ogg..., or T.bwav.wav)  track T encoded again like
//!                                           the game's, in the bank
//! +T.wav                                    a new track T
//! T.bwav / +T.bwav                          a BWAV taken as it is
//! ```
//!
//! Tracks not in the folder are kept. A new track copies the format and
//! the AMTA record of the first track whose audio lives in the bank
//! (DSP-ADPCM at 48 kHz, in a bank built from scratch: mono or stereo as
//! the WAV). Tracks that play a stream (`Sound/Resource/Stream/T.bwav`)
//! keep only a header in the bank: their audio is replaced through that
//! file, whose stubs `nx2 pack` rewrites.

use anyhow::{bail, Context, Result};

use nx2_formats::bars_write::{self, Bank, BankTrack};
use nx2_formats::{bwav, bwav_write};

use crate::{ext, Ctx, Data, Node, Original, Tree, AUDIO_INPUTS};

/// What a member of the folder asks for.
struct Wanted<'t> {
    track: String,
    new: bool,
    src: &'t Data,
    /// A BWAV to take as it is, rather than audio to encode.
    raw: bool,
}

fn wanted<'t>(rel: &str, node: &'t Node) -> Result<Option<Wanted<'t>>> {
    let Node::File(src) = node else {
        bail!("{rel}/: a bank holds no folders");
    };
    let e = ext(rel).to_ascii_lowercase();
    let (stem, raw) = if e == "bwav" {
        (&rel[..rel.len() - 5], true)
    } else if AUDIO_INPUTS.contains(&e.as_str()) {
        let s = &rel[..rel.len() - e.len() - 1];
        (s.strip_suffix(".bwav").unwrap_or(s), false)
    } else {
        return Ok(None);
    };
    if stem.contains('/') {
        bail!("{rel}: a bank holds no folders");
    }
    let (track, new) = match stem.strip_prefix('+') {
        Some(t) => (t.to_string(), true),
        None => (stem.to_string(), false),
    };
    if track.is_empty() {
        bail!("{rel}: no track name");
    }
    Ok(Some(Wanted {
        track,
        new,
        src,
        raw,
    }))
}

/// Whether a track's audio lives in the bank (rather than a stream).
fn in_bank(t: &BankTrack) -> bool {
    bwav::parse(&t.audio).is_ok()
        && !bwav::is_header_only(&t.audio)
        && bars_write::flags(&t.amta) & 1 == 0
}

/// The channels of a WAV file, when `d` is one.
fn wav_channels(d: &[u8]) -> Option<usize> {
    bwav_write::read_wav(d).ok().map(|w| w.channels.len())
}

pub(crate) fn bank(
    ctx: &mut Ctx,
    tree: &Tree,
    name: &str,
    orig: Option<&Original>,
) -> Result<Vec<u8>> {
    let mut bank = match orig {
        Some(o) => bars_write::read(&o.data).with_context(|| format!("{name}: the game's bank"))?,
        None => Bank {
            version: bars_write::VERSION,
            tracks: Vec::new(),
            trailer: Vec::new(),
        },
    };
    let mut changed = 0;
    for (rel, node) in tree {
        let Some(w) = wanted(rel, node)? else {
            ctx.out.notes.push(format!(
                "{name}.d/{rel}: skipped, not audio (T.wav or T.bwav)"
            ));
            continue;
        };
        let at = bank.tracks.iter().position(|t| {
            t.name == w.track
                || format!("{}_{:08x}", t.name, bars_write::name_crc(&t.name)) == w.track
        });
        let label = format!("{name}/{}", w.track);
        let track = match (at, w.new, orig.is_some()) {
            (Some(i), false, _) => {
                let t = &bank.tracks[i];
                if !w.raw && !in_bank(t) {
                    bail!(
                        "{label}: this track plays the stream Sound/Resource/Stream/{0}.bwav; \
                         replace that file (as {0}.bwav.wav) instead",
                        t.name
                    );
                }
                let audio = if w.raw {
                    w.src.read()?
                } else {
                    let (a, notes) = ctx
                        .media
                        .audio(w.src, &t.audio)
                        .with_context(|| label.clone())?;
                    ctx.out
                        .notes
                        .extend(notes.into_iter().map(|n| format!("{label}: {n}")));
                    a
                };
                let amta = if in_bank_audio(&audio) {
                    bars_write::amta_like(&t.amta, &t.name, &audio)
                        .with_context(|| label.clone())?
                } else {
                    t.amta.clone()
                };
                Some((
                    i,
                    BankTrack {
                        name: t.name.clone(),
                        amta,
                        audio,
                    },
                ))
            }
            (Some(_), true, _) => bail!("{label}: the bank already has this track (drop the +)"),
            (None, false, true) => bail!(
                "{label}: no such track in the bank (name it +{} to add it)",
                w.track
            ),
            (None, _, _) => None,
        };
        let track = match track {
            Some((i, t)) => {
                bank.tracks[i] = t;
                changed += 1;
                continue;
            }
            None => {
                let template = bank.tracks.iter().find(|t| in_bank(t)).cloned();
                let audio = if w.raw {
                    w.src.read()?
                } else {
                    let fmt = match &template {
                        Some(t) => t.audio.clone(),
                        None => {
                            let ch = wav_channels(&w.src.read()?).unwrap_or(2).min(2);
                            bars_write::bwav_template(ch, 48_000)?
                        }
                    };
                    let (a, notes) = ctx
                        .media
                        .audio(w.src, &fmt)
                        .with_context(|| label.clone())?;
                    ctx.out
                        .notes
                        .extend(notes.into_iter().map(|n| format!("{label}: {n}")));
                    a
                };
                let amta = match &template {
                    Some(t) => bars_write::amta_like(&t.amta, &w.track, &audio),
                    None => bars_write::amta_new(&w.track, &audio),
                }
                .with_context(|| label.clone())?;
                ctx.out.notes.push(format!("{label}: new track"));
                BankTrack {
                    name: w.track,
                    amta,
                    audio,
                }
            }
        };
        bank.tracks.push(track);
        changed += 1;
    }
    if changed == 0 && orig.is_some() {
        ctx.out.notes.push(format!("{name}: no track changed"));
    }
    if bank.tracks.is_empty() {
        bail!("{name}: a bank needs at least one track");
    }
    Ok(bars_write::write(&bank)?)
}

/// Whether a BWAV holds its whole audio (not a stream's stub).
fn in_bank_audio(d: &[u8]) -> bool {
    bwav::parse(d).is_ok() && !bwav::is_header_only(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameLookup, NoMedia, Packed};
    use nx2_formats::bwav_write::{build_like, Audio};

    fn bwav(tone: i16) -> Vec<u8> {
        let pcm: Vec<i16> = (0..9600)
            .map(|i| if i % 40 < 20 { tone } else { -tone })
            .collect();
        build_like(
            &bars_write::bwav_template(1, 48_000).unwrap(),
            &Audio {
                rate: 48_000,
                channels: vec![&pcm],
                loop_range: None,
            },
        )
        .unwrap()
    }

    fn ctx(media: &NoMedia) -> Ctx<'_> {
        Ctx {
            level: 3,
            game: GameLookup(None),
            media,
            out: Packed::default(),
        }
    }

    #[test]
    fn bank_from_scratch_then_edited() {
        let media = NoMedia;
        let mut c = ctx(&media);
        let mut tree = Tree::new();
        tree.insert("+SE_A.bwav".into(), Node::File(Data::Bytes(bwav(1000))));
        tree.insert("+SE_B.bwav".into(), Node::File(Data::Bytes(bwav(2000))));
        let d = bank(&mut c, &tree, "New.bars", None).unwrap();
        let b = bars_write::read(&d).unwrap();
        assert_eq!(b.tracks.len(), 2);
        assert!(b.tracks.iter().all(|t| bars_write::flags(&t.amta) == 2));

        // Replacing SE_A in that bank keeps SE_B; adding an existing
        // track, or replacing a missing one, fails.
        let orig = Original {
            data: d,
            dict: None,
        };
        let mut tree = Tree::new();
        tree.insert("SE_A.bwav".into(), Node::File(Data::Bytes(bwav(3000))));
        let d2 = bank(&mut c, &tree, "New.bars", Some(&orig)).unwrap();
        let b2 = bars_write::read(&d2).unwrap();
        let a = b2.tracks.iter().find(|t| t.name == "SE_A").unwrap();
        assert_eq!(a.audio, bwav(3000));
        assert!(b2.tracks.iter().any(|t| t.name == "SE_B"));
        let mut bad = Tree::new();
        bad.insert("+SE_B.bwav".into(), Node::File(Data::Bytes(bwav(1))));
        assert!(bank(&mut c, &bad, "New.bars", Some(&orig)).is_err());
        let mut bad = Tree::new();
        bad.insert("SE_C.bwav".into(), Node::File(Data::Bytes(bwav(1))));
        assert!(bank(&mut c, &bad, "New.bars", Some(&orig)).is_err());
    }
}
