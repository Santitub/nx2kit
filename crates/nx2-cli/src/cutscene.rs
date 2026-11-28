//! `nx2 cutscene`: everything a real-time cutscene needs to be rebuilt
//! offline (in Blender, with `blender/nx2_blender.py`):
//!
//! ```text
//! <E>/<E>.cutscene.json   the shots, depth of field and actor clips, from
//!                         the event's timeline (Event/EventFlow/<E>.bfevfl)
//! <E>/camera.glb, .json   the camera animations (CameraAnimation/<E>.camera.bfres)
//! <E>/actors/<A>.glb      each animated actor: its model with the
//!                         animations it plays (Model/<project>.anim.bfres)
//! <E>/<E>.wav             the cutscene's sound (Sound/Resource/Stream/<E>.bwav)
//! ```
//!
//! The timeline holds `EventCamera` clips (`EventMoveCameraAnimationInstructions`:
//! the camera scene `SceneName` from frame `start` for `duration`
//! frames), `PostProcessingActor` depth of field and, for each actor,
//! `EventPlayASForTimeline` clips naming the animation (`ASName`, `AS-`
//! prefix dropped) of its anim project (`UseEventModelAnime`:
//! `Work/Model/Event/<E>/<project>/workspace...`). Cameras and actors are
//! relative to the event's root (`RootType` 1), which the game sets when
//! the event starts and is not in these files, except actors marked
//! `IsWorld`, whose `Position` and `Rotation` (degrees) are in the world
//! (`world` in the JSON).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use regex::Regex;
use serde_json::{json, Value};

use nx2_formats::gltf::Glb;
use nx2_formats::{bfevfl, fcam, fmaa, fmdl, fska};

use crate::banc;
use crate::fmt::count;
use crate::romfs::Romfs;
use crate::scene;

pub struct Options {
    pub events: Option<String>,
    pub list: bool,
    pub output: PathBuf,
    pub textures: bool,
    pub audio: bool,
}

/// Events with both a timeline and camera animations.
fn events(romfs: &Romfs) -> Vec<String> {
    let mut out: Vec<String> = romfs
        .paths()
        .into_iter()
        .filter_map(|p| {
            p.strip_prefix("CameraAnimation/")?
                .strip_suffix(".camera.bfres")
        })
        .filter(|e| romfs.contains(&format!("Event/EventFlow/{e}.bfevfl")))
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

fn f(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

fn s<'v>(v: &'v Value, k: &str) -> &'v str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// `Name[sub]` as the timeline's clips name an actor.
fn actor_key(a: &Value) -> String {
    match a.get("sub_name").and_then(Value::as_str) {
        Some(sub) => format!("{}[{sub}]", s(a, "name")),
        None => s(a, "name").to_string(),
    }
}

/// `Work/Model/Event/<E>/<project>/workspace.pp__ModelProject.gyml` -> project.
fn anim_project(reference: &str) -> Option<&str> {
    let mut parts = reference.rsplit('/');
    parts.next()?.starts_with("workspace").then_some(())?;
    parts.next().filter(|p| !p.is_empty())
}

/// A file name for an actor key.
fn file_name(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_end_matches('_')
        .to_string()
}

struct Actor {
    key: String,
    name: String,
    project: Option<String>,
    /// `IsWorld` actors: position and rotation (degrees) in the world,
    /// not relative to the event's root.
    world: Option<Value>,
    /// (animation, start, duration)
    clips: Vec<(String, f64, f64)>,
}

/// The parts of a timeline the cutscene needs.
struct Timeline {
    frames: f64,
    shots: Vec<Value>,
    dof: Vec<Value>,
    actors: Vec<Actor>,
}

fn timeline(doc: &Value) -> Result<Timeline> {
    let t = doc
        .get("timeline")
        .filter(|t| !t.is_null())
        .context("the event has no timeline")?;
    let mut actors: BTreeMap<String, Actor> = BTreeMap::new();
    for a in t
        .get("actors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let key = actor_key(a);
        let null = Value::Null;
        let params = a.get("params").unwrap_or(&null);
        let project = anim_project(s(params, "UseEventModelAnime")).map(str::to_string);
        let world = (params.get("IsWorld") == Some(&json!(true))).then(|| {
            json!({
                "position": params.get("Position").cloned().unwrap_or(json!([0.0, 0.0, 0.0])),
                "rotation_degrees": params.get("Rotation").cloned().unwrap_or(json!([0.0, 0.0, 0.0])),
            })
        });
        actors.insert(
            key.clone(),
            Actor {
                key,
                name: s(a, "name").to_string(),
                project,
                world,
                clips: Vec::new(),
            },
        );
    }
    let mut shots = Vec::new();
    let mut dof = Vec::new();
    let mut near: Vec<(f64, f64)> = Vec::new();
    for c in t
        .get("clips")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let null = Value::Null;
        let p = c.get("params").unwrap_or(&null);
        let (start, duration) = (f(c, "start"), f(c, "duration"));
        match s(c, "action") {
            "EventMoveCameraAnimationInstructions" => shots.push(json!({
                "camera": format!("{}.camera", s(p, "SceneName")),
                "start": start,
                "duration": duration,
                "root_type": p.get("RootType"),
                "first_frame": p.get("OverwriteStartFrame"),
            })),
            "EventSetNearCurrentCameraAnimation" => near.push((start, f(p, "Near"))),
            "EventSetDoFForTimeline" => dof.push(json!({
                "start": start,
                "duration": duration,
                "distance": [f(p, "StartDistance"), f(p, "EndDistance")],
                "fnumber": [f(p, "StartFNumber"), f(p, "EndFNumber")],
                "auto_focus": p.get("IsAutoFocalDist"),
            })),
            "EventPlayASForTimeline" => {
                let name = s(p, "ASName");
                let name = name.strip_prefix("AS-").unwrap_or(name);
                if let Some(a) = actors.get_mut(s(c, "actor")) {
                    a.clips.push((name.to_string(), start, duration));
                }
            }
            _ => {}
        }
    }
    for shot in &mut shots {
        let start = f(shot, "start");
        if let Some((_, n)) = near.iter().find(|(s, _)| *s == start) {
            shot["near"] = json!(n);
        }
    }
    let by_start = |a: &Value, b: &Value| f(a, "start").total_cmp(&f(b, "start"));
    shots.sort_by(by_start);
    dof.sort_by(by_start);
    Ok(Timeline {
        frames: f(t, "duration"),
        shots,
        dof,
        actors: actors
            .into_values()
            .filter(|a| !a.clips.is_empty())
            .collect(),
    })
}

/// The GLB of one actor: its model with the animations its clips play.
fn actor_glb(
    romfs: &Romfs,
    model_path: &str,
    anim_path: Option<&str>,
    clips: &[(String, f64, f64)],
    lib: &scene::TexLib,
    textures: bool,
) -> Result<(Vec<u8>, Vec<String>)> {
    let data = romfs.get(model_path).context("cannot read the model")?;
    let model = fmdl::parse(&data)?;
    if !model.has_data {
        bail!("model without geometry");
    }
    let meshes = model.meshes(fmdl::LodSelection::One(0))?;
    let (images, materials) = if textures {
        let tx = scene::textures(&model, &data, lib);
        let images = (0..tx.images.len())
            .map(|i| Ok((tx.images[i].0.clone(), tx.png(i)?)))
            .collect::<Result<Vec<_>>>()?;
        (images, tx.materials)
    } else {
        let mats = model
            .materials
            .iter()
            .map(|m| nx2_formats::gltf::MaterialDesc {
                name: m.name.clone(),
                ..Default::default()
            })
            .collect();
        (Vec::new(), mats)
    };
    let generator = format!("nx2 {}", env!("CARGO_PKG_VERSION"));
    let mut glb = Glb::new(&generator, &images, &materials);
    let skin = glb.skeleton(&model);
    let nodes = glb.meshes(&model, &meshes, skin);
    let mut missing = Vec::new();
    if let Some(anim) = anim_path.and_then(|p| romfs.get(p)) {
        let wanted: Vec<&str> = clips.iter().map(|c| c.0.as_str()).collect();
        let skeletal: Vec<_> = if fska::has_animations(&anim) {
            fska::parse(&anim)?
                .into_iter()
                .filter(|a| wanted.contains(&a.name.as_str()))
                .collect()
        } else {
            Vec::new()
        };
        for w in &wanted {
            if !skeletal.iter().any(|a| a.name == *w) && !missing.iter().any(|m| m == w) {
                missing.push(w.to_string());
            }
        }
        let (anims, _) = scene::sample(&model, &skeletal);
        glb.animations(&anims);
        if fmaa::has_material_anims(&anim) {
            let mats: Vec<_> = fmaa::parse(&anim)?
                .into_iter()
                .filter(|a| wanted.contains(&a.name.as_str()))
                .collect();
            let stem = model_path.rsplit('/').next().unwrap_or(model_path);
            let name = stem.trim_end_matches(".bfres");
            let name = name.rsplit('.').next().unwrap_or(name);
            glb.uv_animations(&scene::sample_uv(&model.materials, name, &mats));
        }
    } else {
        missing.extend(clips.iter().map(|c| c.0.clone()));
    }
    Ok((glb.finish(&nodes), missing))
}

fn build(romfs: &Romfs, event: &str, lib: &scene::TexLib, opts: &Options) -> Result<String> {
    let flow = romfs
        .get(&format!("Event/EventFlow/{event}.bfevfl"))
        .context("cannot read the event flow")?;
    let tl = timeline(&bfevfl::to_json(&flow)?)?;
    let cam = romfs
        .get(&format!("CameraAnimation/{event}.camera.bfres"))
        .context("cannot read the camera animation")?;
    let cams = fcam::parse(&cam)?;
    let marks = fcam::bookmarks(&cam);
    let dir = opts.output.join(event);
    fs::create_dir_all(dir.join("actors"))
        .with_context(|| format!("cannot create {}", dir.display()))?;
    let generator = format!("nx2 {}", env!("CARGO_PKG_VERSION"));
    fs::write(
        dir.join("camera.glb"),
        fcam::to_glb(&cams, &marks, &generator),
    )?;
    fs::write(
        dir.join("camera.json"),
        serde_json::to_string_pretty(&fcam::to_json(&cams, &marks))? + "\n",
    )?;
    let mut notes = Vec::new();
    let known: Vec<&str> = cams.iter().map(|c| c.scene.as_str()).collect();
    for shot in &tl.shots {
        let c = s(shot, "camera");
        if !known.contains(&c) {
            notes.push(format!("shot at frame {}: no camera {c}", f(shot, "start")));
        }
    }

    let index = banc::model_index(romfs);
    let actors: Vec<Value> = tl
        .actors
        .par_iter()
        .map(|a| {
            // Actors without a model of their own (`Player_Event`) are
            // named after it in their anim project: `<E>_Player_Child`.
            let model = banc::actor_model(romfs, &index, &a.name).or_else(|| {
                let p = a.project.as_deref()?;
                let base = p.strip_prefix(event)?.trim_start_matches('_');
                banc::model_by_name(&index, base)
            });
            let anim = a
                .project
                .as_ref()
                .map(|p| format!("Model/{p}.anim.bfres"))
                .filter(|p| romfs.contains(p));
            let clips: Vec<Value> = a
                .clips
                .iter()
                .map(|(n, s, d)| json!({"animation": n, "start": s, "duration": d}))
                .collect();
            let mut out = json!({
                "actor": a.key,
                "name": a.name,
                "model": model,
                "animations": anim,
                "clips": clips,
            });
            if let Some(w) = &a.world {
                out["world"] = w.clone();
            }
            let Some(model) = model else {
                out["error"] = json!("no model found for this actor");
                return out;
            };
            match actor_glb(romfs, &model, anim.as_deref(), &a.clips, lib, opts.textures) {
                Ok((glb, missing)) => {
                    let file = format!("actors/{}.glb", file_name(&a.key));
                    match fs::write(dir.join(&file), glb) {
                        Ok(()) => out["glb"] = json!(file),
                        Err(e) => out["error"] = json!(e.to_string()),
                    }
                    if !missing.is_empty() {
                        out["missing_animations"] = json!(missing);
                    }
                }
                Err(e) => out["error"] = json!(format!("{e:#}")),
            }
            out
        })
        .collect();

    let stream = format!("Sound/Resource/Stream/{event}.bwav");
    let mut audio = Value::Null;
    if opts.audio {
        if let Some(d) = romfs.get(&stream) {
            match crate::audio::convert(&format!("{event}.bwav"), &d) {
                Ok(wavs) => {
                    if let Some((_, wav)) = wavs.into_iter().next() {
                        fs::write(dir.join(format!("{event}.wav")), wav)?;
                        audio = json!(format!("{event}.wav"));
                    }
                }
                Err(e) => notes.push(format!("{stream}: {e:#}")),
            }
        }
    }
    let movie = format!("Event/Movie/{event}.webm");
    let movie = romfs.contains(&movie).then_some(movie);
    if movie.is_some() {
        notes.push("the game plays this cutscene as a pre-rendered movie".into());
    }
    let placed = actors.iter().filter(|a| a.get("glb").is_some()).count();
    let doc = json!({
        "event": event,
        "generator": generator,
        "fps": scene::FPS,
        "frames": tl.frames,
        "camera": "camera.glb",
        "shots": tl.shots,
        "dof": tl.dof,
        "actors": actors,
        "audio": audio,
        "movie": movie,
        "notes": notes,
    });
    fs::write(
        dir.join(format!("{event}.cutscene.json")),
        serde_json::to_string_pretty(&doc)? + "\n",
    )?;
    Ok(format!(
        "{event}: {} shots, {placed} of {} animated actors, {} frames -> {}",
        tl.shots.len(),
        actors.len(),
        tl.frames,
        dir.display()
    ))
}

pub fn run(romfs: &Romfs, opts: &Options) -> Result<ExitCode> {
    let all = events(romfs);
    if all.is_empty() {
        bail!(
            "no events with camera animations (CameraAnimation/*.camera.bfres) in {}",
            romfs.describe()
        );
    }
    let filter = opts
        .events
        .as_deref()
        .map(Regex::new)
        .transpose()
        .context("invalid --event pattern")?;
    let chosen: Vec<&String> = all
        .iter()
        .filter(|e| filter.as_ref().is_none_or(|r| r.is_match(e)))
        .collect();
    if opts.list || filter.is_none() {
        for e in &chosen {
            println!("{e}");
        }
        if !opts.list {
            eprintln!(
                "{} cutscenes; choose with --event REGEX (e.g. --event '^{}$')",
                count(chosen.len()),
                chosen.first().map_or("", |c| c.as_str())
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    if chosen.is_empty() {
        bail!("no cutscene matches the pattern (use --list)");
    }
    let lib = banc::tex_lib(romfs);
    let mut failed = 0;
    for e in chosen {
        match build(romfs, e, &lib, opts) {
            Ok(line) => println!("{line}"),
            Err(err) => {
                eprintln!("error: {e}: {err:#}");
                failed += 1;
            }
        }
    }
    Ok(if failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_shots_and_clips() {
        let doc = json!({"timeline": {
            "duration": 100.0,
            "actors": [
                {"name": "EventCamera", "sub_name": "0", "params": {}},
                {"name": "Npc_A", "sub_name": "0", "params": {
                    "UseEventModelAnime": "Work/Model/Event/E/E_Npc_A/workspace.pp__ModelProject.gyml"}},
                {"name": "Npc_B", "params": {"UseEventModelAnime": "使用しない",
                    "IsWorld": true, "Position": [1.0, 2.0, 3.0], "Rotation": [0.0, 90.0, 0.0]}},
            ],
            "clips": [
                {"start": 40.0, "duration": 60.0, "actor": "EventCamera[0]",
                 "action": "EventMoveCameraAnimationInstructions", "params": {"SceneName": "C02-0", "RootType": 1}},
                {"start": 0.0, "duration": 40.0, "actor": "EventCamera[0]",
                 "action": "EventMoveCameraAnimationInstructions", "params": {"SceneName": "C01-0", "RootType": 1}},
                {"start": 40.0, "duration": 60.0, "actor": "EventCamera[0]",
                 "action": "EventSetNearCurrentCameraAnimation", "params": {"Near": 0.5}},
                {"start": 0.0, "duration": 40.0, "actor": "Npc_A[0]",
                 "action": "EventPlayASForTimeline", "params": {"ASName": "AS-C01-Npc_A-A-0"}},
                {"start": 0.0, "duration": 40.0, "actor": "Npc_B",
                 "action": "EventPlayASForTimeline", "params": {"ASName": "C01-Npc_B-A-0"}},
            ],
        }});
        let t = timeline(&doc).unwrap();
        assert_eq!(t.frames, 100.0);
        let cams: Vec<&str> = t
            .shots
            .iter()
            .map(|s| s["camera"].as_str().unwrap())
            .collect();
        assert_eq!(cams, ["C01-0.camera", "C02-0.camera"]);
        assert_eq!(t.shots[1]["near"], json!(0.5));
        assert_eq!(t.actors.len(), 2);
        let a = t.actors.iter().find(|a| a.name == "Npc_A").unwrap();
        assert_eq!(a.project.as_deref(), Some("E_Npc_A"));
        assert_eq!(a.clips, [("C01-Npc_A-A-0".to_string(), 0.0, 40.0)]);
        let b = t.actors.iter().find(|a| a.name == "Npc_B").unwrap();
        assert_eq!(b.project, None);
        assert_eq!(
            b.world.as_ref().unwrap()["position"],
            json!([1.0, 2.0, 3.0])
        );
        assert!(a.world.is_none());
        assert_eq!(file_name("Npc_A[0]"), "Npc_A_0");
    }
}
