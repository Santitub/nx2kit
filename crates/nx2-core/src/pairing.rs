//! Matching cutscenes with their audio streams.
//!
//! Switch 2 cutscenes are silent videos; the music for each one is a
//! separate BWAV stream. The rules below were validated on Ocarina of Time
//! (26 of 26 cutscenes):
//!
//! 1. **Exact**: same name, durations within 1 s.
//! 2. **Loose**: same name, within 3.5 s (videos with a silent tail).
//! 3. **Adjacent**: no stream with the same name; a stream of the same
//!    scene (`Dm_Scene_0040` for `Dm_Scene_0045`) that is not the exact
//!    match of another video, within 5 s, nearest number first.
//!
//! Each stream is assigned to at most one video.

use std::collections::{HashMap, HashSet};

pub const EXACT: f64 = 1.0;
pub const LOOSE: f64 = 3.5;
pub const ADJACENT: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Exact,
    Loose,
    Adjacent,
}

impl Rule {
    pub fn as_str(self) -> &'static str {
        match self {
            Rule::Exact => "exact",
            Rule::Loose => "loose",
            Rule::Adjacent => "adjacent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Match {
    /// Index into the audio list.
    pub audio: usize,
    pub rule: Rule,
    /// Audio duration minus video duration, in seconds.
    pub delta: f64,
}

/// `Dm_HrlCastle_0045` -> (`Dm_HrlCastle`, Some(45)). A `BGM_` prefix is
/// ignored so `BGM_Dm_X_0000` groups with `Dm_X`.
pub fn scene_number(stem: &str) -> (&str, Option<u32>) {
    if let Some((scene, num)) = stem.rsplit_once('_') {
        if (2..=4).contains(&num.len()) && num.bytes().all(|b| b.is_ascii_digit()) {
            return (
                scene.strip_prefix("BGM_").unwrap_or(scene),
                num.parse().ok(),
            );
        }
    }
    (stem, None)
}

/// Pairs each video (stem, duration) with an audio stem. `audio_duration`
/// is asked lazily, only for candidates, so callers can read headers on
/// demand; `None` drops the candidate.
pub fn pair(
    videos: &[(&str, f64)],
    audio: &[&str],
    mut audio_duration: impl FnMut(usize) -> Option<f64>,
) -> Vec<Option<Match>> {
    let mut cache: HashMap<usize, Option<f64>> = HashMap::new();
    let mut duration = |i: usize| *cache.entry(i).or_insert_with(|| audio_duration(i));

    let mut by_stem: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_scene: HashMap<&str, Vec<(usize, u32)>> = HashMap::new();
    for (i, stem) in audio.iter().enumerate() {
        by_stem
            .entry(stem.to_ascii_lowercase())
            .or_default()
            .push(i);
        if let (scene, Some(n)) = scene_number(stem) {
            by_scene.entry(scene).or_default().push((i, n));
        }
    }
    let video_stems: HashSet<String> = videos.iter().map(|(s, _)| s.to_ascii_lowercase()).collect();

    let mut out = vec![None; videos.len()];
    let mut claimed = HashSet::new();
    for (limit, rule) in [(EXACT, Rule::Exact), (LOOSE, Rule::Loose)] {
        for (v, &(stem, vdur)) in videos.iter().enumerate() {
            if out[v].is_some() {
                continue;
            }
            let best = by_stem
                .get(&stem.to_ascii_lowercase())
                .into_iter()
                .flatten()
                .filter(|a| !claimed.contains(*a))
                .filter_map(|&a| duration(a).map(|d| (a, d - vdur)))
                .filter(|(_, delta)| delta.abs() <= limit)
                .min_by(|x, y| x.1.abs().total_cmp(&y.1.abs()));
            if let Some((a, delta)) = best {
                claimed.insert(a);
                out[v] = Some(Match {
                    audio: a,
                    rule,
                    delta,
                });
            }
        }
    }
    for (v, &(stem, vdur)) in videos.iter().enumerate() {
        if out[v].is_some() {
            continue;
        }
        let (scene, Some(num)) = scene_number(stem) else {
            continue;
        };
        let best = by_scene
            .get(scene)
            .into_iter()
            .flatten()
            .filter(|(a, _)| {
                !claimed.contains(a) && !video_stems.contains(&audio[*a].to_ascii_lowercase())
            })
            .filter_map(|&(a, n)| duration(a).map(|d| (a, n, d - vdur)))
            .filter(|(_, _, delta)| delta.abs() <= ADJACENT)
            .min_by(|x, y| {
                (x.1.abs_diff(num), x.2.abs())
                    .partial_cmp(&(y.1.abs_diff(num), y.2.abs()))
                    .unwrap()
            });
        if let Some((a, _, delta)) = best {
            claimed.insert(a);
            out[v] = Some(Match {
                audio: a,
                rule: Rule::Adjacent,
                delta,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_numbers() {
        assert_eq!(
            scene_number("Dm_HrlCastle_0045"),
            ("Dm_HrlCastle", Some(45))
        );
        assert_eq!(
            scene_number("BGM_Dm_GanonCastle_0000"),
            ("Dm_GanonCastle", Some(0))
        );
        assert_eq!(scene_number("Dm_Title"), ("Dm_Title", None));
        assert_eq!(scene_number("Dm_X_0160_C05"), ("Dm_X_0160_C05", None));
    }

    #[test]
    fn rules_in_order() {
        let videos = [
            ("Dm_A_0010", 30.0),
            ("Dm_A_0045", 20.0),
            ("Dm_B_0001", 10.0),
            ("Dm_C_0001", 5.0),
        ];
        let audio = [
            "Dm_A_0010",
            "Dm_A_0040",
            "Dm_B_0001",
            "Dm_A_0050",
            "Dm_C_0001",
        ];
        let durs = [30.4, 21.0, 13.0, 20.5, 50.0];
        let m = pair(&videos, &audio, |i| Some(durs[i]));
        assert_eq!(m[0].unwrap().rule, Rule::Exact);
        assert_eq!(m[0].unwrap().audio, 0);
        // 0040 and 0050 are both 5 away; 0050 is closer in duration.
        assert_eq!(m[1].unwrap().audio, 3);
        assert_eq!(m[1].unwrap().rule, Rule::Adjacent);
        assert_eq!(m[2].unwrap().rule, Rule::Loose);
        assert!(m[3].is_none());
    }
}
