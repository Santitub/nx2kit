//! A mod tree back to game files, in memory (the core of `nx2 pack`,
//! shared with the web version).
//!
//! The tree is a romfs tree as `nx2 dump` writes it, keeping only the
//! files that were edited:
//!
//! ```text
//! <name>.yml / .yaml   -> BYML (`X.bgyml.yml` -> `X.bgyml`; with the
//!                         game, `X.yml` finds `X.bgyml` / `X.byml`)
//! <name>.d/            -> SARC `<name>`; with the game, members not in
//!                         the folder are kept from the original archive
//! X.bwav.wav           -> `X.bwav` encoded from the audio ([`Media`])
//! X.bars.d/            -> sound bank `X.bars` from its tracks (`bank`:
//!                         `T.wav`, `+T.wav` new, `T.bwav` as it is)
//! X.msbt.json          -> `X.msbt` with the messages in the JSON changed
//!                         (`{"label": "text"}`); a `X.sarc.json` of a
//!                         whole text archive changes its MSBTs. With the
//!                         game, `X.json` finds `X.msbt` / `X.sarc`
//! X.bfevfl.json        -> `X.bfevfl` written from the JSON of `nx2 dump`
//!                         (with the game, `X.json` finds `X.bfevfl`)
//! X.webm.mp4           -> `X.webm` encoded from a video ([`Media`])
//! X.bntx.png           -> `X.bntx` encoded from the image ([`Media`])
//! anything else        -> copied (a `.zs` file is taken decompressed)
//! .png .glb .wav ...   -> skipped (conversions that do not go back)
//! ```
//!
//! With the game, each file is compressed like the original (same zstd
//! dictionary, or not at all) and [`update_tables`] raises the resource
//! size table entries of every file that grew.

mod bank;
pub mod merge;
pub mod text;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use nx2_formats::{bfevfl, byml, restbl, sarc, zs};

/// Conversions of `nx2 dump` with no way back.
const DERIVED: &[&str] = &[
    "png", "glb", "gltf", "obj", "mtl", "wav", "mp4", "json", "exr", "dot", "csv", "ttf", "otf",
];

/// Top-level types the game stores uncompressed (Ocarina of Time census).
const UNCOMPRESSED: &[&str] = &[
    "bgyml", "ainb", "bwav", "extm", "hght", "mate", "bphcl", "webm", "tscb", "mc", "txt",
];

/// Types that never have a resource size table entry.
const NO_RESTBL: &[&str] = &["bwav", "webm", "mc"];

const BYML_EXTS: &[&str] = &["byml", "bgyml", "byaml"];

/// Extensions accepted as `X.bwav.<ext>`.
pub const AUDIO_INPUTS: &[&str] = &["wav", "flac", "ogg", "mp3", "opus", "m4a"];

/// Extensions accepted as `X.webm.<ext>`.
pub const VIDEO_INPUTS: &[&str] = &["mp4", "mkv", "mov", "webm", "avi", "m4v"];

fn ext(name: &str) -> &str {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.rsplit_once('.').map_or("", |(_, e)| e)
}

fn plain(name: &str) -> &str {
    name.strip_suffix(".zs").unwrap_or(name)
}

/// The contents of a mod file: in memory, or on disk (read when needed).
pub enum Data {
    Bytes(Vec<u8>),
    Path(PathBuf),
}

impl Data {
    pub fn read(&self) -> Result<Vec<u8>> {
        match self {
            Data::Bytes(b) => Ok(b.clone()),
            Data::Path(p) => fs::read(p).with_context(|| format!("cannot read {}", p.display())),
        }
    }

    fn text(&self) -> Result<String> {
        String::from_utf8(self.read()?).map_err(|_| anyhow::anyhow!("{}: not UTF-8", self.name()))
    }

    pub fn name(&self) -> String {
        match self {
            Data::Bytes(_) => "(memory)".into(),
            Data::Path(p) => p.display().to_string(),
        }
    }
}

pub enum Node {
    File(Data),
    /// A `<name>.d/` folder: the members of archive `<name>`.
    Archive(Tree),
}

/// Files by path relative to the tree root.
pub type Tree = BTreeMap<String, Node>;

fn ignored(name: &str) -> bool {
    name.starts_with('.') || name == "manifest.json" || name == "report.json"
}

/// The tree of a directory; `<name>.d/` directories are archives, other
/// directories are walked.
pub fn walk(dir: &Path) -> Result<Tree> {
    let mut out = Tree::new();
    walk_into(dir, "", &mut out)?;
    Ok(out)
}

fn walk_into(dir: &Path, prefix: &str, out: &mut Tree) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if ignored(&name) {
            continue;
        }
        let rel = format!("{prefix}{name}");
        let path = e.path();
        if path.is_dir() {
            match rel.strip_suffix(".d") {
                Some(a) if !a.is_empty() => {
                    out.insert(a.to_string(), Node::Archive(walk(&path)?));
                }
                _ => walk_into(&path, &format!("{rel}/"), out)?,
            }
        } else {
            out.insert(rel, Node::File(Data::Path(path)));
        }
    }
    Ok(())
}

/// The tree of a list of files (`a/b.pack.d/c.yml` -> archive `a/b.pack`
/// holding `c.yml`), as [`walk`] reads a directory.
pub fn tree<I: IntoIterator<Item = (String, Vec<u8>)>>(files: I) -> Tree {
    let mut out = Tree::new();
    for (path, data) in files {
        insert(&mut out, "", &path, data);
    }
    out
}

fn insert(out: &mut Tree, prefix: &str, path: &str, data: Vec<u8>) {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.iter().any(|p| ignored(p)) {
        return;
    }
    for (i, dir) in parts[..parts.len() - 1].iter().enumerate() {
        if let Some(a) = dir.strip_suffix(".d").filter(|a| !a.is_empty()) {
            let name = format!("{prefix}{}{a}", dir_prefix(&parts[..i]));
            let inner = match out
                .entry(name)
                .or_insert_with(|| Node::Archive(Tree::new()))
            {
                Node::Archive(t) => t,
                Node::File(_) => return,
            };
            insert(inner, "", &parts[i + 1..].join("/"), data);
            return;
        }
    }
    out.insert(
        format!("{prefix}{}", parts.join("/")),
        Node::File(Data::Bytes(data)),
    );
}

fn dir_prefix(dirs: &[&str]) -> String {
    dirs.iter().map(|d| format!("{d}/")).collect()
}

/// The game a mod is packed against (its romfs: plain paths, no `.zs`).
pub trait Game {
    fn contains(&self, path: &str) -> bool;
    /// The file as stored (a zstd frame for `.zs` files).
    fn get_raw(&self, path: &str) -> Option<Vec<u8>>;
    fn paths(&self) -> Vec<String>;
}

/// Conversions that need more than this crate (encoders, ffmpeg).
pub trait Media {
    /// `X.bwav` from an audio file, like the game's `original`; notes.
    fn audio(&self, src: &Data, original: &[u8]) -> Result<(Vec<u8>, Vec<String>)>;
    /// `X.bntx` from a PNG, like the game's `original`; a note.
    fn texture(&self, png: &[u8], original: &[u8]) -> Result<(Vec<u8>, String)>;
    /// `X.webm` from a video file, like the game's `original`; notes.
    fn video(&self, _src: &Data, _original: &[u8]) -> Result<(Vec<u8>, Vec<String>)> {
        bail!("video encoding is not available here")
    }
}

/// No audio or texture encoders.
pub struct NoMedia;

impl Media for NoMedia {
    fn audio(&self, _: &Data, _: &[u8]) -> Result<(Vec<u8>, Vec<String>)> {
        bail!("audio encoding is not available here")
    }
    fn texture(&self, _: &[u8], _: &[u8]) -> Result<(Vec<u8>, String)> {
        bail!("texture encoding is not available here")
    }
}

/// The original of a file: decompressed bytes and the zstd dictionary
/// it was stored with (`None`: uncompressed).
pub struct Original {
    pub data: Vec<u8>,
    pub dict: Option<u32>,
}

impl Original {
    pub fn from_raw(raw: Vec<u8>) -> Result<Original> {
        Ok(match zs::dictionary_id(&raw) {
            Some(id) => Original {
                data: zs::decompress(&raw)?,
                dict: Some(id),
            },
            None => Original {
                data: raw,
                dict: None,
            },
        })
    }
}

/// Where originals come from: the game romfs, or the members of an
/// original archive.
trait Lookup {
    fn exists(&self, path: &str) -> bool;
    fn original(&self, path: &str) -> Result<Option<Original>>;
}

struct GameLookup<'a>(Option<&'a dyn Game>);

impl Lookup for GameLookup<'_> {
    fn exists(&self, path: &str) -> bool {
        self.0.is_some_and(|r| r.contains(path))
    }
    fn original(&self, path: &str) -> Result<Option<Original>> {
        match self.0.and_then(|r| r.get_raw(path)) {
            Some(raw) => Original::from_raw(raw).map(Some),
            None => Ok(None),
        }
    }
}

/// Members of an original SARC (plain name -> stored bytes).
struct Members(BTreeMap<String, (String, Vec<u8>)>);

impl Lookup for Members {
    fn exists(&self, path: &str) -> bool {
        self.0.contains_key(path)
    }
    fn original(&self, path: &str) -> Result<Option<Original>> {
        match self.0.get(path) {
            Some((_, raw)) => Original::from_raw(raw.clone()).map(Some),
            None => Ok(None),
        }
    }
}

/// What a mod file becomes.
enum Plan<'t> {
    Byml(&'t Data, String),
    Archive(&'t Tree, String),
    Copy(&'t Data, String),
    Audio(&'t Data, String),
    Text(&'t Data, String),
    Event(&'t Data, String),
    Texture(&'t Data, String),
    Video(&'t Data, String),
    Skip(&'static str),
}

impl Plan<'_> {
    fn target(&self) -> Option<&str> {
        match self {
            Plan::Skip(_) => None,
            Plan::Byml(_, t)
            | Plan::Archive(_, t)
            | Plan::Copy(_, t)
            | Plan::Audio(_, t)
            | Plan::Text(_, t)
            | Plan::Event(_, t)
            | Plan::Texture(_, t)
            | Plan::Video(_, t) => Some(t),
        }
    }
}

fn plan<'t>(rel: &str, src: &'t Node, look: &dyn Lookup) -> Plan<'t> {
    let path = match src {
        Node::Archive(t) => return Plan::Archive(t, plain(rel).to_string()),
        Node::File(p) => p,
    };
    let e = ext(rel).to_ascii_lowercase();
    if e == "yml" || e == "yaml" {
        let stem = &rel[..rel.len() - e.len() - 1];
        if BYML_EXTS.contains(&ext(stem)) {
            return Plan::Byml(path, stem.to_string());
        }
        return match BYML_EXTS
            .iter()
            .map(|x| format!("{stem}.{x}"))
            .find(|c| look.exists(c))
        {
            Some(t) => Plan::Byml(path, t),
            None => Plan::Skip(
                "YAML without a BYML extension: name it X.bgyml.yml or X.byml.yml, or pass --game",
            ),
        };
    }
    if e == "json" {
        let stem = &rel[..rel.len() - 5];
        let se = ext(stem).to_ascii_lowercase();
        if se == "msbt" || se == "sarc" {
            return Plan::Text(path, stem.to_string());
        }
        if se == "bfevfl" {
            return Plan::Event(path, stem.to_string());
        }
        if let Some(t) = ["msbt", "sarc"]
            .iter()
            .map(|x| format!("{stem}.{x}"))
            .find(|c| look.exists(c))
        {
            return Plan::Text(path, t);
        }
        let t = format!("{stem}.bfevfl");
        if look.exists(&t) {
            return Plan::Event(path, t);
        }
    }
    if e == "png" {
        let stem = &rel[..rel.len() - 4];
        if ext(stem).eq_ignore_ascii_case("bntx") {
            return Plan::Texture(path, stem.to_string());
        }
        if look.exists(&format!("{stem}.bntx")) {
            return Plan::Skip("to replace the game's X.bntx with it, name it X.bntx.png");
        }
    }
    if AUDIO_INPUTS.contains(&e.as_str()) {
        let stem = &rel[..rel.len() - e.len() - 1];
        if ext(stem).eq_ignore_ascii_case("bwav") {
            return Plan::Audio(path, stem.to_string());
        }
        if look.exists(&format!("{stem}.bwav")) {
            return Plan::Skip("to replace the game's X.bwav with it, name it X.bwav.wav");
        }
    }
    if VIDEO_INPUTS.contains(&e.as_str()) {
        let stem = &rel[..rel.len() - e.len() - 1];
        if ext(stem).eq_ignore_ascii_case("webm") {
            return Plan::Video(path, stem.to_string());
        }
    }
    let target = plain(rel).to_string();
    if DERIVED.contains(&e.as_str()) && !look.exists(&target) {
        return Plan::Skip("a converted file (edit the original format instead)");
    }
    Plan::Copy(path, target)
}

/// A file size the tables must know: path, new size, original size, and
/// whether it is a member of an archive (the game's size tables also list
/// those: a grown member needs its entry raised, or the game overflows the
/// buffer it reserves for it).
pub type Size = (String, u64, Option<u64>, bool);

/// The result of [`pack`].
#[derive(Default)]
pub struct Packed {
    /// Files to write under `romfs/` (stored name, stored bytes).
    pub files: Vec<(String, Vec<u8>)>,
    /// Top-level files that failed (target, error).
    pub failed: Vec<(String, anyhow::Error)>,
    pub notes: Vec<String>,
    pub sizes: Vec<Size>,
    /// Streams encoded from audio (target path, BWAV), whose bank stubs
    /// must follow.
    pub streams: Vec<(String, Vec<u8>)>,
    /// Banks the mod itself writes (path, plain bytes), so their stubs are
    /// patched on top of the mod's version.
    pub banks: BTreeMap<String, Vec<u8>>,
}

struct Ctx<'a> {
    level: i32,
    game: GameLookup<'a>,
    media: &'a dyn Media,
    out: Packed,
}

/// Packs `tree` (against `game`, if given) at zstd `level`.
pub fn pack(tree: &Tree, game: Option<&dyn Game>, media: &dyn Media, level: i32) -> Packed {
    let mut ctx = Ctx {
        level,
        game: GameLookup(game),
        media,
        out: Packed::default(),
    };
    for (rel, src) in tree {
        let p = plan(rel, src, &ctx.game);
        let Some(target) = p.target().map(str::to_string) else {
            if let Plan::Skip(why) = p {
                ctx.out.notes.push(format!("{rel}: skipped, {why}"));
            }
            continue;
        };
        let result = (|| -> Result<(String, Vec<u8>)> {
            let orig = ctx.game.original(&target)?;
            let data = build(&mut ctx, &p, orig.as_ref(), 0)?;
            let dict = match &orig {
                Some(o) => o.dict,
                None if UNCOMPRESSED.contains(&ext(&target)) => None,
                None => Some(zs::dictionary_for(&target).context(
                    "no zstd dictionaries known: pass --game or --zsdic with the game's ZsDic.pack.zs",
                )?),
            };
            let old = orig.as_ref().map(|o| o.data.len() as u64);
            if orig.is_some_and(|o| o.data == data) {
                ctx.out.notes.push(format!("{target}: same as the game"));
            }
            ctx.out
                .sizes
                .push((target.clone(), data.len() as u64, old, false));
            if ext(&target) == "bars" {
                ctx.out.banks.insert(target.clone(), data.clone());
            }
            Ok(match dict {
                Some(id) => (format!("{target}.zs"), zs::compress(&data, id, ctx.level)?),
                None => (target.clone(), data),
            })
        })();
        match result.and_then(|(name, data)| {
            safe_path(&name)?;
            Ok((name, data))
        }) {
            Ok(f) => ctx.out.files.push(f),
            Err(e) => ctx.out.failed.push((target, e)),
        }
    }
    ctx.out
}

/// A relative path that stays inside the mod folder (see `unpack::safe_rel_path`).
pub fn safe_path(rel: &str) -> Result<()> {
    if !nx2_formats::unpack::safe_rel_path(rel) {
        bail!("{rel}: unsafe path");
    }
    Ok(())
}

/// Builds the plain bytes of one planned file.
fn build(ctx: &mut Ctx, p: &Plan, orig: Option<&Original>, depth: usize) -> Result<Vec<u8>> {
    Ok(match p {
        Plan::Byml(src, _) => {
            let text = src.text()?;
            let mut doc = byml::from_yaml(&text).with_context(|| src.name())?;
            if !text.starts_with("# BYML v") {
                if let Some(o) = orig.and_then(|o| byml::parse(&o.data).ok()) {
                    doc.version = o.version;
                    doc.endian = o.endian;
                }
            }
            byml::write(&doc).with_context(|| src.name())?
        }
        Plan::Archive(tree, name) if ext(name) == "bars" => bank::bank(ctx, tree, name, orig)?,
        Plan::Archive(tree, name) => archive(ctx, tree, name, orig, depth)?,
        Plan::Copy(src, _) => {
            let d = src.read()?;
            if zs::is_frame(&d) {
                zs::decompress(&d).with_context(|| src.name())?
            } else {
                d
            }
        }
        Plan::Audio(src, target) => {
            let Some(o) = orig else {
                bail!("no game file to take the format from (pass --game; the name must match the game's)");
            };
            let (data, notes) = ctx.media.audio(src, &o.data)?;
            for n in notes {
                ctx.out.notes.push(format!("{target}: {n}"));
            }
            ctx.out.streams.push((target.clone(), data.clone()));
            data
        }
        Plan::Video(src, target) => {
            let Some(o) = orig else {
                bail!("no game file to take the format from (pass --game; the name must match the game's)");
            };
            let (data, notes) = ctx.media.video(src, &o.data)?;
            for n in notes {
                ctx.out.notes.push(format!("{target}: {n}"));
            }
            // The game plays a cutscene's sound from a separate stream.
            let stem = target.rsplit('/').next().unwrap_or(target);
            let stream = format!(
                "Sound/Resource/Stream/{}.bwav",
                stem.trim_end_matches(".webm")
            );
            if ctx.game.exists(&stream) {
                ctx.out.notes.push(format!(
                    "{target}: its sound is {stream} (replace it with {stream}.wav)"
                ));
            }
            data
        }
        Plan::Text(src, target) => {
            let Some(o) = orig else {
                bail!("no game file to change (pass --game; the name must match the game's)");
            };
            text::apply(&o.data, target, &src.text()?).with_context(|| src.name())?
        }
        Plan::Event(src, _) => {
            let doc: serde_json::Value =
                serde_json::from_str(&src.text()?).with_context(|| src.name())?;
            bfevfl::from_json(&doc).with_context(|| src.name())?
        }
        Plan::Texture(src, target) => {
            let Some(o) = orig else {
                bail!("no game file to take the format from (pass --game; the name must match the game's)");
            };
            let (data, note) = ctx
                .media
                .texture(&src.read()?, &o.data)
                .with_context(|| src.name())?;
            ctx.out.notes.push(format!("{target}: {note}"));
            data
        }
        Plan::Skip(_) => unreachable!(),
    })
}

/// Common alignment of the members of a SARC (the largest power of two,
/// up to 0x2000, that every member offset is a multiple of).
pub fn alignment(data: &[u8], members: &[sarc::Entry]) -> usize {
    let base = data.as_ptr() as usize;
    members
        .iter()
        .filter(|e| !e.data.is_empty())
        .map(|e| {
            let off = e.data.as_ptr() as usize - base;
            1usize << off.trailing_zeros().min(13)
        })
        .min()
        .unwrap_or(8)
}

fn archive(
    ctx: &mut Ctx,
    tree: &Tree,
    name: &str,
    orig: Option<&Original>,
    depth: usize,
) -> Result<Vec<u8>> {
    if depth > 6 {
        bail!("{name}: archives nested too deep");
    }
    let mut members = Members(BTreeMap::new());
    let mut align = 8;
    if let Some(o) = orig.filter(|o| sarc::is_sarc(&o.data)) {
        let entries = sarc::entries(&o.data)?;
        align = alignment(&o.data, &entries);
        for e in entries {
            members.0.insert(
                plain(&e.name).to_string(),
                (e.name.to_string(), e.data.to_vec()),
            );
        }
    }
    let mut replaced = 0;
    for (rel, src) in tree {
        let p = plan(rel, src, &members);
        let Some(target) = p.target().map(str::to_string) else {
            // Converted members (PNG, GLB, JSON...) are expected in a
            // dumped archive: the originals stay.
            if let Plan::Skip(why) = p {
                if !DERIVED.contains(&ext(rel)) {
                    ctx.out
                        .notes
                        .push(format!("{name}.d/{rel}: skipped, {why}"));
                }
            }
            continue;
        };
        let o = members.original(&target)?;
        let data =
            build(ctx, &p, o.as_ref(), depth + 1).with_context(|| format!("{name}/{target}"))?;
        if o.as_ref().is_some_and(|o| o.data == data) {
            continue;
        }
        ctx.out.sizes.push((
            target.clone(),
            data.len() as u64,
            o.as_ref().map(|o| o.data.len() as u64),
            true,
        ));
        let (stored_name, stored) = match o.as_ref().and_then(|o| o.dict) {
            Some(id) => (format!("{target}.zs"), zs::compress(&data, id, ctx.level)?),
            None => (
                members
                    .0
                    .get(&target)
                    .map_or(target.clone(), |m| m.0.clone()),
                data,
            ),
        };
        members.0.insert(target, (stored_name, stored));
        replaced += 1;
    }
    if orig.is_none() {
        ctx.out.notes.push(format!(
            "{name}: no original archive (pass --game to keep the members not in the folder); \
             built from the folder alone ({} members)",
            members.0.len()
        ));
    }
    if replaced == 0 && orig.is_some() {
        ctx.out
            .notes
            .push(format!("{name}: no member differs from the game"));
    }
    if members.0.values().any(|(_, d)| needs_page(d)) {
        align = align.max(0x1000);
    }
    let list: Vec<(&str, &[u8])> = members
        .0
        .values()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    Ok(sarc::write(&list, align))
}

/// Shader, model and texture containers are page aligned in archives.
fn needs_page(d: &[u8]) -> bool {
    [b"BAHS", b"FRES", b"BNTX"]
        .iter()
        .any(|m| d.starts_with(*m))
}

/// Every resource size table of the game with its entries raised for
/// `sizes`: (stored name, stored bytes, entries changed), only the tables
/// that changed. `notes` gets a line if the game has none.
pub fn update_tables(
    game: &dyn Game,
    sizes: &[Size],
    level: i32,
    notes: &mut Vec<String>,
) -> Result<Vec<(String, Vec<u8>, usize)>> {
    let tables: Vec<String> = game
        .paths()
        .into_iter()
        .filter(|p| {
            p.starts_with("System/Resource/ResourceSizeTable.") && p.ends_with(".rsizetable")
        })
        .collect();
    if tables.is_empty() {
        notes.push("the game has no resource size table: nothing to update".into());
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for t in tables {
        let o = Original::from_raw(game.get_raw(&t).context("cannot read the size table")?)?;
        let mut table = restbl::parse(&o.data).with_context(|| t.clone())?;
        let edits = raise(&mut table, None, sizes)?;
        if edits == 0 {
            continue;
        }
        let data = table.write();
        let (name, bytes) = match o.dict {
            Some(id) => (format!("{t}.zs"), zs::compress(&data, id, level)?),
            None => (t.clone(), data),
        };
        out.push((name, bytes, edits));
    }
    Ok(out)
}

/// Sets the entries of `table` for `sizes`, estimated from the game's
/// entries (`base`, or `table` itself when it is still the game's). With
/// `base`, an entry is never lowered: a merge keeps what other mods need.
/// Returns how many changed.
fn raise(
    table: &mut restbl::Restbl,
    base: Option<&restbl::Restbl>,
    sizes: &[Size],
) -> Result<usize> {
    let mut edits = 0;
    for (path, new, old, member) in sizes {
        if NO_RESTBL.contains(&ext(path)) {
            continue;
        }
        let game_entry = match base {
            Some(b) => b.get(path),
            None => table.get(path),
        };
        match (table.get(path), old) {
            (Some(entry), Some(old)) => {
                let mut v = restbl::estimate(path, *new, Some((game_entry.unwrap_or(entry), *old)));
                if base.is_some() {
                    v = v.max(entry);
                }
                if v != entry {
                    table.set(path, v);
                    edits += 1;
                }
            }
            (Some(entry), None) => {
                let v = restbl::estimate(path, *new, None).max(entry);
                if v != entry {
                    table.set(path, v);
                    edits += 1;
                }
            }
            // Members the game does not list need no entry.
            (None, _) if *member => {}
            (None, _) => {
                table.add_new(path, restbl::estimate(path, *new, None))?;
                edits += 1;
            }
        }
    }
    Ok(edits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_groups_archives_like_walk() {
        let t = tree([
            ("Pack/A.pack.d/Actor/x.bgyml.yml".to_string(), b"a".to_vec()),
            ("Pack/A.pack.d/B.sarc.d/y.txt".to_string(), b"b".to_vec()),
            ("Banc/z.byml.yml".to_string(), b"c".to_vec()),
            ("manifest.json".to_string(), b"{}".to_vec()),
            (".hidden/q".to_string(), b"q".to_vec()),
        ]);
        assert_eq!(t.len(), 2);
        let Some(Node::Archive(a)) = t.get("Pack/A.pack") else {
            panic!("no archive")
        };
        assert!(matches!(a.get("Actor/x.bgyml.yml"), Some(Node::File(_))));
        assert!(matches!(a.get("B.sarc"), Some(Node::Archive(b)) if b.contains_key("y.txt")));
        assert!(matches!(t.get("Banc/z.byml.yml"), Some(Node::File(_))));
    }
}
