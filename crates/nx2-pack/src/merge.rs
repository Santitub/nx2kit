//! Several built mods as one: what `nx2 merge` does.
//!
//! A mod is a romfs tree of game files, as `nx2 pack` writes it or as it
//! is installed in an emulator. Mods are given in load order: when two of
//! them change the same thing differently, the later one wins and the
//! clash is reported.
//!
//! - A file only one mod has is copied as it is.
//! - A file several mods have is merged against the game's version
//!   (three-way): SARC archives member by member (nested archives too),
//!   BYML node by node (maps by key, actor lists by their `Hash`, other
//!   lists by index when their length is kept), MSBT message by message.
//!   Other files cannot be combined: the last mod's copy is taken.
//! - The resource size tables are rebuilt once from the game's: every
//!   entry any mod raised keeps its largest value, and every file of the
//!   result that grew (merged ones included) gets its entry raised like
//!   `nx2 pack` does. The game loads a single table, so one mod's table
//!   alone would undo the others' entries.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use nx2_formats::byml::{self, Value};
use nx2_formats::{msbt, restbl, sarc, zs};

use crate::{alignment, needs_page, plain, raise, safe_path, Game, Original, Size};

/// One mod: stored path (as in its romfs) -> stored bytes.
pub struct Mod {
    pub name: String,
    pub files: BTreeMap<String, Vec<u8>>,
}

/// Reads a mod folder (`DIR/romfs` or `DIR` itself as the romfs).
pub fn read_mod(dir: &Path) -> Result<Mod> {
    let root = if dir.join("romfs").is_dir() {
        dir.join("romfs")
    } else {
        dir.to_path_buf()
    };
    let mut files = BTreeMap::new();
    fn walk(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) -> Result<()> {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .with_context(|| format!("cannot read {}", dir.display()))?
            .collect::<std::io::Result<_>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let rel = format!("{prefix}{name}");
            if e.file_type()?.is_dir() {
                walk(&e.path(), &format!("{rel}/"), out)?;
            } else {
                let data = fs::read(e.path()).with_context(|| format!("cannot read {}", rel))?;
                out.insert(rel, data);
            }
        }
        Ok(())
    }
    walk(&root, "", &mut files)?;
    if files.is_empty() {
        anyhow::bail!("{}: no files", root.display());
    }
    let name = dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    Ok(Mod { name, files })
}

/// How a file of the result was obtained.
#[derive(Debug, Clone, PartialEq)]
pub enum How {
    /// Only this mod has it.
    Single(usize),
    /// Several mods have it and agree (or only one differs from the game).
    Same(usize),
    /// Combined from several mods.
    Merged,
    /// Could not be combined: this mod's copy wins.
    Last(usize),
    /// A resource size table rebuilt from the game's.
    Table,
}

/// One file of the result.
#[derive(Debug, Clone)]
pub struct FileReport {
    /// Path without `.zs`.
    pub path: String,
    /// Indices of the mods that have it.
    pub mods: Vec<usize>,
    pub how: How,
    /// What clashed (the later mod won each).
    pub conflicts: Vec<String>,
}

/// The result of [`merge`].
#[derive(Default)]
pub struct Merged {
    /// Files to write under `romfs/` (stored name, stored bytes).
    pub files: Vec<(String, Vec<u8>)>,
    pub report: Vec<FileReport>,
    pub notes: Vec<String>,
}

fn is_table(path: &str) -> bool {
    path.starts_with("System/Resource/ResourceSizeTable.") && path.ends_with(".rsizetable")
}

fn plain_path(stored: &str) -> &str {
    stored.strip_suffix(".zs").unwrap_or(stored)
}

/// One mod's version of a file: (mod index, mod name, bytes).
type Version<'a> = (usize, &'a str, &'a [u8]);

/// Merges `mods` (in load order) against `game`.
pub fn merge(mods: &[Mod], game: &dyn Game, level: i32) -> Result<Merged> {
    let mut by_path: BTreeMap<String, Vec<Version>> = BTreeMap::new();
    for (i, m) in mods.iter().enumerate() {
        for (stored, data) in &m.files {
            safe_path(stored)?;
            by_path
                .entry(plain_path(stored).to_string())
                .or_default()
                .push((i, stored.as_str(), data.as_slice()));
        }
    }
    let mut out = Merged::default();
    let mut sizes: Vec<Size> = Vec::new();
    let mut tables: BTreeMap<String, Vec<(usize, Vec<u8>)>> = BTreeMap::new();
    for (path, versions) in &by_path {
        let ids: Vec<usize> = versions.iter().map(|v| v.0).collect();
        if is_table(path) {
            for (i, _, raw) in versions {
                let data = Original::from_raw(raw.to_vec())
                    .with_context(|| format!("{}: {path}", mods[*i].name))?
                    .data;
                tables.entry(path.clone()).or_default().push((*i, data));
            }
            continue;
        }
        let orig = match game.get_raw(path) {
            Some(raw) => Some(Original::from_raw(raw).with_context(|| path.clone())?),
            None => None,
        };
        if let [(i, stored, raw)] = versions[..] {
            let len = Original::from_raw(raw.to_vec())
                .map(|o| o.data.len() as u64)
                .unwrap_or(raw.len() as u64);
            sizes.push((
                path.clone(),
                len,
                orig.as_ref().map(|o| o.data.len() as u64),
                false,
            ));
            out.files.push((stored.to_string(), raw.to_vec()));
            out.report.push(FileReport {
                path: path.clone(),
                mods: ids,
                how: How::Single(i),
                conflicts: Vec::new(),
            });
            continue;
        }
        let mut plain_versions = Vec::new();
        let mut dict = None;
        for (i, _, raw) in versions {
            let o = Original::from_raw(raw.to_vec())
                .with_context(|| format!("{}: {path}", mods[*i].name))?;
            dict = dict.or(o.dict);
            plain_versions.push((*i, o.data));
        }
        let dict = orig.as_ref().map_or(dict, |o| o.dict);
        let mut cx = Cx {
            conflicts: Vec::new(),
            sizes: &mut sizes,
            level,
        };
        let (data, how) = merge_file(
            &mut cx,
            path,
            orig.as_ref().map(|o| o.data.as_slice()),
            &plain_versions,
            0,
        )?;
        let conflicts = cx.conflicts;
        sizes.push((
            path.clone(),
            data.len() as u64,
            orig.as_ref().map(|o| o.data.len() as u64),
            false,
        ));
        let stored = match dict {
            Some(id) => (format!("{path}.zs"), zs::compress(&data, id, level)?),
            None => (path.clone(), data),
        };
        out.files.push(stored);
        out.report.push(FileReport {
            path: path.clone(),
            mods: ids,
            how,
            conflicts,
        });
    }
    // The tables: the game's, with what every mod raised, then raised for
    // the files of the result.
    let game_tables: Vec<String> = game.paths().into_iter().filter(|p| is_table(p)).collect();
    for t in game_tables {
        let o = Original::from_raw(game.get_raw(&t).context("cannot read the size table")?)?;
        let base = restbl::parse(&o.data).with_context(|| t.clone())?;
        let mut table = base.clone();
        let mut edits = 0;
        let ids: Vec<usize> = tables
            .get(&t)
            .map_or(Vec::new(), |v| v.iter().map(|x| x.0).collect());
        for (i, data) in tables.get(&t).map_or(&[][..], |v| v.as_slice()) {
            let m = restbl::parse(data).with_context(|| format!("{}: {t}", mods[*i].name))?;
            edits += keep_largest(&mut table, &base, &m);
        }
        edits += raise(&mut table, Some(&base), &sizes)?;
        if edits == 0 && ids.is_empty() {
            continue;
        }
        let data = table.write();
        out.files.push(match o.dict {
            Some(id) => (format!("{t}.zs"), zs::compress(&data, id, level)?),
            None => (t.clone(), data),
        });
        out.report.push(FileReport {
            path: t.clone(),
            mods: ids,
            how: How::Table,
            conflicts: Vec::new(),
        });
    }
    for t in tables.keys() {
        if !game.contains(t) {
            out.notes
                .push(format!("{t}: the game has no such table; dropped"));
        }
    }
    Ok(out)
}

/// Entries of `m` that differ from `base` go into `table`, the largest
/// value winning. Returns how many changed.
fn keep_largest(table: &mut restbl::Restbl, base: &restbl::Restbl, m: &restbl::Restbl) -> usize {
    let mut edits = 0;
    let old: HashMap<u32, u32> = base.hashes.iter().copied().collect();
    let now: HashMap<u32, u32> = table.hashes.iter().copied().collect();
    for &(h, s) in &m.hashes {
        if old.get(&h) == Some(&s) {
            continue;
        }
        if now.get(&h).is_none_or(|&v| s > v) {
            match table.hashes.binary_search_by_key(&h, |e| e.0) {
                Ok(i) => table.hashes[i].1 = s,
                Err(i) => table.hashes.insert(i, (h, s)),
            }
            edits += 1;
        }
    }
    for (n, s) in &m.names {
        if base.names.iter().any(|(bn, bs)| bn == n && bs == s) {
            continue;
        }
        match table.names.iter_mut().find(|(tn, _)| tn == n) {
            Some(e) if *s > e.1 => {
                e.1 = *s;
                edits += 1;
            }
            Some(_) => {}
            None => {
                table.names.push((n.clone(), *s));
                table.names.sort();
                edits += 1;
            }
        }
    }
    edits
}

struct Cx<'a> {
    conflicts: Vec<String>,
    sizes: &'a mut Vec<Size>,
    level: i32,
}

/// Merges the plain `versions` of one file against `base`.
fn merge_file(
    cx: &mut Cx,
    path: &str,
    base: Option<&[u8]>,
    versions: &[(usize, Vec<u8>)],
    depth: usize,
) -> Result<(Vec<u8>, How)> {
    let changed: Vec<&(usize, Vec<u8>)> = versions
        .iter()
        .filter(|v| base != Some(v.1.as_slice()))
        .collect();
    let Some(last) = changed.last() else {
        return Ok((versions[0].1.clone(), How::Same(versions[0].0)));
    };
    if changed.iter().all(|v| v.1 == last.1) {
        return Ok((last.1.clone(), How::Same(last.0)));
    }
    let all = |f: fn(&[u8]) -> bool| changed.iter().all(|v| f(&v.1)) && base.is_none_or(f);
    if depth < 6 && all(sarc::is_sarc) {
        return Ok((merge_sarc(cx, path, base, &changed, depth)?, How::Merged));
    }
    if let Some(b) = base {
        if all(byml::is_byml) {
            return Ok((merge_byml(cx, path, b, &changed)?, How::Merged));
        }
        if all(msbt::is_msbt) {
            return Ok((merge_msbt(cx, path, b, &changed)?, How::Merged));
        }
    }
    cx.conflicts.push(format!("{path}: whole file"));
    Ok((last.1.clone(), How::Last(last.0)))
}

fn merge_sarc(
    cx: &mut Cx,
    path: &str,
    base: Option<&[u8]>,
    versions: &[&(usize, Vec<u8>)],
    depth: usize,
) -> Result<Vec<u8>> {
    // Member plain name -> (stored name, stored bytes), in order.
    type Members = Vec<(String, (String, Vec<u8>))>;
    let read = |d: &[u8]| -> Result<(Members, usize)> {
        let e = sarc::entries(d)?;
        let align = alignment(d, &e);
        Ok((
            e.iter()
                .map(|e| {
                    (
                        plain(&e.name).to_string(),
                        (e.name.to_string(), e.data.to_vec()),
                    )
                })
                .collect(),
            align,
        ))
    };
    let (base_members, mut align) = match base {
        Some(b) => read(b).with_context(|| path.to_string())?,
        None => (Vec::new(), 0),
    };
    let base_map: HashMap<&str, &(String, Vec<u8>)> =
        base_members.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let mut mod_members = Vec::new();
    for (i, d) in versions {
        let (m, a) = read(d).with_context(|| path.to_string())?;
        align = align.max(if base.is_none() { a } else { 0 });
        mod_members.push((*i, m));
    }
    if align == 0 {
        align = 8;
    }
    let mut order: Vec<String> = base_members.iter().map(|m| m.0.clone()).collect();
    let mut seen: HashSet<String> = order.iter().cloned().collect();
    for (_, m) in &mod_members {
        for (k, _) in m {
            if seen.insert(k.clone()) {
                order.push(k.clone());
            }
        }
    }
    let mut result: Vec<(String, Vec<u8>)> = Vec::new();
    for name in &order {
        let b = base_map.get(name.as_str()).copied();
        let cands: Vec<(usize, &(String, Vec<u8>))> = mod_members
            .iter()
            .filter_map(|(i, m)| m.iter().find(|x| &x.0 == name).map(|x| (*i, &x.1)))
            .filter(|(_, v)| b.is_none_or(|b| b.1 != v.1))
            .collect();
        let member = format!("{path}/{name}");
        let pick = match cands.as_slice() {
            [] => b.cloned(),
            [(_, v)] => Some((*v).clone()),
            _ if cands.iter().all(|c| c.1 .1 == cands[0].1 .1) => Some(cands[0].1.clone()),
            _ => {
                let bo = match b {
                    Some(b) => Some(Original::from_raw(b.1.clone())?),
                    None => None,
                };
                let mut plain_v = Vec::new();
                let mut dict = None;
                for (i, v) in &cands {
                    let o = Original::from_raw(v.1.clone())?;
                    dict = dict.or(o.dict);
                    plain_v.push((*i, o.data));
                }
                let dict = bo.as_ref().map_or(dict, |o| o.dict);
                let (data, _) = merge_file(
                    cx,
                    &member,
                    bo.as_ref().map(|o| o.data.as_slice()),
                    &plain_v,
                    depth + 1,
                )?;
                cx.sizes.push((
                    name.clone(),
                    data.len() as u64,
                    bo.as_ref().map(|o| o.data.len() as u64),
                    true,
                ));
                let stored_name = b.map_or_else(|| cands[0].1 .0.clone(), |b| b.0.clone());
                Some(match dict {
                    Some(id) => (stored_name, zs::compress(&data, id, cx.level)?),
                    None => (stored_name, data),
                })
            }
        };
        if let Some(m) = pick {
            result.push(m);
        }
    }
    if result.iter().any(|(_, d)| needs_page(d)) {
        align = align.max(0x1000);
    }
    let list: Vec<(&str, &[u8])> = result
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    Ok(sarc::write(&list, align))
}

fn merge_byml(
    cx: &mut Cx,
    path: &str,
    base: &[u8],
    versions: &[&(usize, Vec<u8>)],
) -> Result<Vec<u8>> {
    let mut doc = byml::parse(base).with_context(|| path.to_string())?;
    let mut acc: Option<Value> = None;
    for (_, d) in versions {
        let v = byml::parse(d).with_context(|| path.to_string())?.root;
        acc = Some(match acc {
            None => v,
            Some(x) => merge3(&doc.root, x, &v, path, &mut cx.conflicts),
        });
    }
    doc.root = acc.expect("at least two versions");
    Ok(byml::write(&doc)?)
}

/// Keys that identify the maps of a list (Banc actors).
const IDENTITY: &[&str] = &["Hash", "InstanceId", "InstanceID"];

/// The identity key shared by every map of the lists, if any, unique in
/// each list.
fn identity(lists: &[&[Value]]) -> Option<&'static str> {
    IDENTITY.iter().copied().find(|k| {
        lists.iter().all(|l| {
            let mut seen = HashSet::new();
            l.iter().all(|v| match v {
                Value::Map(m) => m
                    .iter()
                    .find(|(n, _)| n == k)
                    .is_some_and(|(_, id)| seen.insert(format!("{id:?}"))),
                _ => false,
            })
        })
    })
}

fn id_of(v: &Value, key: &str) -> String {
    match v {
        Value::Map(m) => m
            .iter()
            .find(|(n, _)| n == key)
            .map(|(_, id)| match id {
                Value::UInt64(x) | Value::UInt(x) => x.to_string(),
                Value::Int(x) | Value::Int64(x) => x.to_string(),
                Value::String(s) => s.clone(),
                other => format!("{other:?}"),
            })
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Three-way merge of a BYML value: `x` (what earlier mods made) and `y`
/// (the next mod) against the game's `b`. On a clash `y` wins.
fn merge3(b: &Value, x: Value, y: &Value, at: &str, c: &mut Vec<String>) -> Value {
    if &x == y || y == b {
        return x;
    }
    if &x == b {
        return y.clone();
    }
    match (b, x, y) {
        (Value::Map(bm), Value::Map(xm), Value::Map(ym)) => {
            Value::Map(keyed(bm, xm, ym, at, c, |k| format!("{at}/{k}")))
        }
        (Value::Hash32(bm), Value::Hash32(xm), Value::Hash32(ym)) => {
            Value::Hash32(keyed(bm, xm, ym, at, c, |k| format!("{at}/{k:08x}")))
        }
        (Value::Hash64(bm), Value::Hash64(xm), Value::Hash64(ym)) => {
            Value::Hash64(keyed(bm, xm, ym, at, c, |k| format!("{at}/{k:016x}")))
        }
        (Value::Array(ba), Value::Array(xa), Value::Array(ya)) => {
            if let Some(key) = identity(&[ba, &xa, ya]) {
                let tag = |l: &[Value]| -> Vec<(String, Value)> {
                    l.iter().map(|v| (id_of(v, key), v.clone())).collect()
                };
                let merged = keyed(&tag(ba), tag(&xa), &tag(ya), at, c, |k| {
                    format!("{at}[{key}={k}]")
                });
                Value::Array(merged.into_iter().map(|e| e.1).collect())
            } else if ba.len() == xa.len() && xa.len() == ya.len() {
                Value::Array(
                    xa.into_iter()
                        .enumerate()
                        .map(|(i, xv)| merge3(&ba[i], xv, &ya[i], &format!("{at}[{i}]"), c))
                        .collect(),
                )
            } else {
                c.push(format!("{at}: list"));
                y.clone()
            }
        }
        _ => {
            c.push(at.to_string());
            y.clone()
        }
    }
}

/// Three-way merge of keyed entries, keeping `x`'s order and appending
/// what `y` adds.
fn keyed<K: Clone + Eq + std::hash::Hash>(
    b: &[(K, Value)],
    x: Vec<(K, Value)>,
    y: &[(K, Value)],
    _at: &str,
    c: &mut Vec<String>,
    name: impl Fn(&K) -> String,
) -> Vec<(K, Value)> {
    let bi: HashMap<&K, &Value> = b.iter().map(|(k, v)| (k, v)).collect();
    let yi: HashMap<&K, &Value> = y.iter().map(|(k, v)| (k, v)).collect();
    let xk: HashSet<K> = x.iter().map(|e| e.0.clone()).collect();
    let mut out = Vec::with_capacity(x.len());
    for (k, xv) in x {
        match (bi.get(&k), yi.get(&k)) {
            (Some(bv), Some(yv)) => {
                let v = merge3(bv, xv, yv, &name(&k), c);
                out.push((k, v));
            }
            (None, Some(yv)) => {
                if &xv != *yv {
                    c.push(name(&k));
                    out.push((k, (*yv).clone()));
                } else {
                    out.push((k, xv));
                }
            }
            // `y` removed it: gone unless `x` changed it.
            (Some(bv), None) => {
                if &xv != *bv {
                    c.push(name(&k));
                    out.push((k, xv));
                }
            }
            (None, None) => out.push((k, xv)),
        }
    }
    for (k, yv) in y {
        if xk.contains(k) {
            continue;
        }
        match bi.get(k) {
            // `x` removed it: gone unless `y` changed it.
            Some(bv) if *bv == yv => {}
            Some(_) => {
                c.push(name(k));
                out.push((k.clone(), yv.clone()));
            }
            None => out.push((k.clone(), yv.clone())),
        }
    }
    out
}

fn merge_msbt(
    cx: &mut Cx,
    path: &str,
    base: &[u8],
    versions: &[&(usize, Vec<u8>)],
) -> Result<Vec<u8>> {
    let old: HashMap<String, String> = msbt::parse(base)
        .with_context(|| path.to_string())?
        .into_iter()
        .map(|m| (m.label, m.text))
        .collect();
    let mut changes: BTreeMap<String, String> = BTreeMap::new();
    for (_, d) in versions {
        for m in msbt::parse(d).with_context(|| path.to_string())? {
            if old.get(&m.label) == Some(&m.text) {
                continue;
            }
            let label = if old.contains_key(&m.label) {
                m.label
            } else {
                format!("+{}", m.label)
            };
            if let Some(prev) = changes.get(&label) {
                if prev != &m.text {
                    cx.conflicts.push(format!("{path}: {label}"));
                }
            }
            changes.insert(label, m.text);
        }
    }
    msbt::rewrite(base, &changes).with_context(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(e: &[(&str, Value)]) -> Value {
        Value::Map(e.iter().map(|(k, v)| (k.to_string(), v.clone())).collect())
    }
    fn actor(h: u64, x: i64) -> Value {
        map(&[("Hash", Value::UInt64(h)), ("X", Value::Int(x))])
    }

    #[test]
    fn byml_merges_actors_by_hash_and_keys() {
        let b = map(&[
            ("Actors", Value::Array(vec![actor(1, 0), actor(2, 0)])),
            ("A", Value::Int(0)),
        ]);
        // Mod 1 moves actor 1 and adds actor 3; mod 2 moves actor 2,
        // removes nothing, changes A.
        let x = map(&[
            (
                "Actors",
                Value::Array(vec![actor(1, 5), actor(2, 0), actor(3, 0)]),
            ),
            ("A", Value::Int(0)),
        ]);
        let y = map(&[
            ("Actors", Value::Array(vec![actor(1, 0), actor(2, 7)])),
            ("A", Value::Int(1)),
        ]);
        let mut c = Vec::new();
        let m = merge3(&b, x, &y, "f", &mut c);
        assert!(c.is_empty(), "{c:?}");
        assert_eq!(
            m,
            map(&[
                (
                    "Actors",
                    Value::Array(vec![actor(1, 5), actor(2, 7), actor(3, 0)])
                ),
                ("A", Value::Int(1)),
            ])
        );
    }

    #[test]
    fn byml_clash_goes_to_the_later_mod() {
        let b = map(&[("A", Value::Int(0))]);
        let x = map(&[("A", Value::Int(1))]);
        let y = map(&[("A", Value::Int(2))]);
        let mut c = Vec::new();
        assert_eq!(merge3(&b, x, &y, "f", &mut c), y);
        assert_eq!(c, ["f/A"]);
    }

    #[test]
    fn sarc_members_from_both_mods() {
        let base = sarc::write(&[("a", b"1"), ("b", b"2")], 8);
        let m1 = sarc::write(&[("a", b"X"), ("b", b"2")], 8);
        let m2 = sarc::write(&[("a", b"1"), ("b", b"Y"), ("c", b"Z")], 8);
        let mut sizes = Vec::new();
        let mut cx = Cx {
            conflicts: Vec::new(),
            sizes: &mut sizes,
            level: 3,
        };
        let (d, how) = merge_file(&mut cx, "p.sarc", Some(&base), &[(0, m1), (1, m2)], 0).unwrap();
        assert_eq!(how, How::Merged);
        assert!(cx.conflicts.is_empty());
        let got: Vec<(String, Vec<u8>)> = sarc::entries(&d)
            .unwrap()
            .iter()
            .map(|e| (e.name.to_string(), e.data.to_vec()))
            .collect();
        assert_eq!(
            got,
            [
                ("a".into(), b"X".to_vec()),
                ("b".into(), b"Y".to_vec()),
                ("c".into(), b"Z".to_vec())
            ]
        );
    }

    #[test]
    fn msbt_messages_from_both_mods() {
        let base = msbt::build(&[("A", b"one"), ("B", b"two")]);
        let m1 = msbt::build(&[("A", b"uno"), ("B", b"two")]);
        let m2 = msbt::build(&[("A", b"one"), ("B", b"dos")]);
        let mut sizes = Vec::new();
        let mut cx = Cx {
            conflicts: Vec::new(),
            sizes: &mut sizes,
            level: 3,
        };
        let (d, _) = merge_file(&mut cx, "t.msbt", Some(&base), &[(0, m1), (1, m2)], 0).unwrap();
        let texts: Vec<(String, String)> = msbt::parse(&d)
            .unwrap()
            .into_iter()
            .map(|m| (m.label, m.text))
            .collect();
        assert_eq!(
            texts,
            [("A".into(), "uno".into()), ("B".into(), "dos".into())]
        );
    }
}
