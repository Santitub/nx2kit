//! nx2 in the browser. The page (in a Web Worker) hands over the package
//! as a function that reads byte ranges of the user's file
//! (`FileReaderSync` on `File.slice`), so nothing is uploaded and the
//! package is never loaded whole. Exposed to JavaScript:
//!
//! - [`open`]: the package (its size) -> a summary; loads its zstd
//!   dictionaries.
//! - [`paths`]: romfs paths (plain: no `.zs`) under a prefix.
//! - [`dump`]: one file converted as `nx2 dump` writes it (BYML -> YAML,
//!   BFEVFL -> JSON, archives -> `<name>.d/` members), as a [bundle].
//! - [`texts`]: the messages of an MSBT or a SARC of MSBTs, as JSON.
//! - [`pack`]: a mod tree ([bundle]) -> the game files of `nx2 pack
//!   --game`, size tables included.
//!
//! A bundle is a list of files in one buffer: for each, the name length
//! (u32 LE), the UTF-8 name, the data length (u32 LE) and the data.

use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use wasm_bindgen::prelude::*;

use nx2_core::extract;
use nx2_core::nup::{Nup, Section};
use nx2_core::ReadAt;
use nx2_formats::{bfevfl, byml, msbt, sarc, zs};

#[wasm_bindgen]
extern "C" {
    /// Fills `buf` with the package bytes at `offset` (set by the page on
    /// the worker's global scope).
    #[wasm_bindgen(catch, js_name = nx2ReadAt)]
    fn js_read_at(offset: f64, buf: &mut [u8]) -> Result<(), JsValue>;
}

/// The package, read through the page.
struct PageFile {
    len: u64,
}

impl ReadAt for PageFile {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> nx2_core::Result<()> {
        if offset + buf.len() as u64 > self.len {
            return Err(nx2_core::Error::ShortRead {
                offset,
                wanted: buf.len(),
                got: 0,
            });
        }
        js_read_at(offset as f64, buf)
            .map_err(|e| nx2_core::Error::Other(format!("read failed: {e:?}")))
    }

    fn describe(&self) -> String {
        "package".into()
    }
}

struct Opened {
    nup: Nup<PageFile>,
    /// Plain romfs path -> file index (later packages win: update over base).
    files: HashMap<String, usize>,
    /// The paths of the last package (the update, when there is one).
    last: std::collections::HashSet<String>,
}

static OPENED: Mutex<Option<Opened>> = Mutex::new(None);

fn plain(p: &str) -> &str {
    p.strip_suffix(".zs").unwrap_or(p)
}

fn err(e: anyhow::Error) -> JsError {
    JsError::new(&format!("{e:#}"))
}

fn with<T>(f: impl FnOnce(&Opened) -> Result<T>) -> Result<T, JsError> {
    let guard = OPENED.lock().unwrap_or_else(|e| e.into_inner());
    let o = guard
        .as_ref()
        .ok_or_else(|| JsError::new("no package open"))?;
    f(o).map_err(err)
}

impl Opened {
    fn raw(&self, path: &str) -> Option<Vec<u8>> {
        let i = *self.files.get(plain(path))?;
        extract::read_file(&self.nup, &self.nup.files[i]).ok()
    }

    fn get(&self, path: &str) -> Result<Vec<u8>> {
        let raw = self
            .raw(path)
            .with_context(|| format!("{path}: not in the game"))?;
        Ok(if zs::is_frame(&raw) {
            zs::decompress(&raw).with_context(|| path.to_string())?
        } else {
            raw
        })
    }
}

impl nx2_pack::Game for Opened {
    fn contains(&self, path: &str) -> bool {
        self.files.contains_key(plain(path))
    }
    fn get_raw(&self, path: &str) -> Option<Vec<u8>> {
        self.raw(path)
    }
    fn paths(&self) -> Vec<String> {
        let mut v: Vec<String> = self.files.keys().cloned().collect();
        v.sort_unstable();
        v
    }
}

/// Opens the package of `len` bytes; a one-line summary.
#[wasm_bindgen]
pub fn open(len: f64) -> Result<String, JsError> {
    let nup = Nup::open(PageFile { len: len as u64 }).map_err(|e| err(e.into()))?;
    let mut files = HashMap::new();
    let mut last = std::collections::HashSet::new();
    for (i, pkg) in nup.packages.iter().enumerate() {
        for w in nup.walk(pkg) {
            if w.section == Section::Romfs {
                files.insert(plain(&w.path).to_string(), w.file);
                if i + 1 == nup.packages.len() {
                    last.insert(plain(&w.path).to_string());
                }
            }
        }
    }
    let o = Opened { nup, files, last };
    let dic = o
        .raw("Pack/ZsDic.pack")
        .context("the package has no Pack/ZsDic.pack.zs")
        .map_err(err)?;
    let ids = zs::register_pack(&dic).map_err(|e| err(e.into()))?;
    let names: Vec<String> = o.nup.packages.iter().map(|p| p.display_name()).collect();
    let summary = format!(
        "{} ({} romfs files, {} zstd dictionaries)",
        names.join(" + "),
        o.files.len(),
        ids.len()
    );
    *OPENED.lock().unwrap_or_else(|e| e.into_inner()) = Some(o);
    Ok(summary)
}

/// The plain romfs paths starting with `prefix`, sorted, one per line;
/// with `last_only`, only those of the last package (as `nx2 dump -p`).
#[wasm_bindgen]
pub fn paths(prefix: &str, last_only: bool) -> Result<String, JsError> {
    with(|o| {
        let mut v: Vec<&str> = o
            .files
            .keys()
            .filter(|p| p.starts_with(prefix) && (!last_only || o.last.contains(*p)))
            .map(String::as_str)
            .collect();
        v.sort_unstable();
        Ok(v.join("\n"))
    })
}

/// The file at `path`, decompressed.
#[wasm_bindgen]
pub fn read(path: &str) -> Result<Vec<u8>, JsError> {
    with(|o| o.get(path))
}

/// `path` converted as `nx2 dump` writes it (a bundle).
#[wasm_bindgen]
pub fn dump(path: &str) -> Result<Vec<u8>, JsError> {
    with(|o| {
        let data = o.get(path)?;
        let mut out = Vec::new();
        convert(plain(path), data, 0, &mut out).with_context(|| path.to_string())?;
        Ok(bundle(&out))
    })
}

const BYML_EXTS: &[&str] = &["byml", "bgyml", "byaml"];

fn ext(name: &str) -> &str {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.rsplit_once('.').map_or("", |(_, e)| e)
}

/// BYML -> `X.yml`, BFEVFL -> `X.json`, SARC -> `X.d/<members>`, the rest
/// as it is.
pub fn convert(
    name: &str,
    data: Vec<u8>,
    depth: usize,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Result<()> {
    let e = ext(name);
    if BYML_EXTS.contains(&e) && byml::is_byml(&data) {
        out.push((
            format!("{name}.yml"),
            byml::to_yaml(&byml::parse(&data)?).into_bytes(),
        ));
    } else if e == "bfevfl" && bfevfl::is_bfevfl(&data) {
        let doc = bfevfl::to_json(&data)?;
        let stem = &name[..name.len() - ".bfevfl".len()];
        out.push((
            format!("{stem}.json"),
            (serde_json::to_string_pretty(&doc)? + "\n").into_bytes(),
        ));
    } else if sarc::is_sarc(&data) && depth < 6 {
        for m in sarc::entries(&data)? {
            let (n, d) = if zs::is_frame(m.data) {
                (
                    plain(m.name.trim_start_matches('/')).to_string(),
                    zs::decompress(m.data)?,
                )
            } else {
                (m.name.trim_start_matches('/').to_string(), m.data.to_vec())
            };
            convert(&format!("{name}.d/{n}"), d, depth + 1, out)?;
        }
    } else {
        out.push((name.to_string(), data));
    }
    Ok(())
}

/// `{"file": {"label": "text"}}` of an MSBT or a SARC of MSBTs, as
/// `nx2 text` writes it.
#[wasm_bindgen]
pub fn texts(path: &str) -> Result<String, JsError> {
    with(|o| {
        let data = o.get(path)?;
        let mut files = serde_json::Map::new();
        let mut add = |file: String, d: &[u8]| -> Result<()> {
            let mut labels = serde_json::Map::new();
            for m in msbt::parse(d)? {
                labels.insert(m.label, m.text.into());
            }
            files.insert(file, labels.into());
            Ok(())
        };
        if msbt::is_msbt(&data) {
            add(plain(path).trim_end_matches(".msbt").to_string(), &data)?;
        } else if sarc::is_sarc(&data) {
            for e in sarc::entries(&data)? {
                if msbt::is_msbt(e.data) {
                    let n = e.name.strip_suffix(".msbt").unwrap_or(&e.name).to_string();
                    add(n, e.data)?;
                }
            }
        } else {
            bail!("{path}: not an MSBT or a SARC of MSBTs");
        }
        Ok(serde_json::to_string(&files)?)
    })
}

/// What [`pack`] made.
#[wasm_bindgen]
pub struct Packed {
    files: Vec<u8>,
    log: String,
    failed: usize,
}

#[wasm_bindgen]
impl Packed {
    /// The files under `romfs/`, as a bundle.
    #[wasm_bindgen(getter)]
    pub fn files(&self) -> Vec<u8> {
        self.files.clone()
    }
    #[wasm_bindgen(getter)]
    pub fn log(&self) -> String {
        self.log.clone()
    }
    #[wasm_bindgen(getter)]
    pub fn failed(&self) -> usize {
        self.failed
    }
}

/// `nx2 pack --game` of a mod tree (a bundle of paths relative to its
/// romfs) at zstd `level`.
#[wasm_bindgen]
pub fn pack(tree: &[u8], level: i32) -> Result<Packed, JsError> {
    let files = unbundle(tree).map_err(err)?;
    with(|o| {
        let tree = nx2_pack::tree(files);
        if tree.is_empty() {
            bail!("the mod has no files");
        }
        let mut p = nx2_pack::pack(&tree, Some(o), &nx2_pack::NoMedia, level);
        let mut log = String::new();
        for (t, e) in &p.failed {
            log += &format!("error: {t}: {e:#}\n");
        }
        let mut out = std::mem::take(&mut p.files);
        if !out.is_empty() {
            for (name, data, edits) in nx2_pack::update_tables(o, &p.sizes, level, &mut p.notes)? {
                log += &format!("  {}: {edits} entries\n", plain(&name));
                out.push((name, data));
            }
        }
        for n in &p.notes {
            log += &format!("note: {n}\n");
        }
        let bytes: usize = out.iter().map(|f| f.1.len()).sum();
        log += &format!("Packed {} files ({bytes} bytes)\n", out.len());
        Ok(Packed {
            files: bundle(&out),
            log,
            failed: p.failed.len(),
        })
    })
}

pub fn bundle(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(files.iter().map(|f| f.0.len() + f.1.len() + 8).sum());
    for (n, d) in files {
        out.extend_from_slice(&(n.len() as u32).to_le_bytes());
        out.extend_from_slice(n.as_bytes());
        out.extend_from_slice(&(d.len() as u32).to_le_bytes());
        out.extend_from_slice(d);
    }
    out
}

pub fn unbundle(mut b: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    let take = |b: &mut &[u8]| -> Result<Vec<u8>> {
        if b.len() < 4 {
            bail!("truncated bundle");
        }
        let n = u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
        if b.len() < 4 + n {
            bail!("truncated bundle");
        }
        let v = b[4..4 + n].to_vec();
        *b = &b[4 + n..];
        Ok(v)
    };
    while !b.is_empty() {
        let name = String::from_utf8(take(&mut b)?).context("bundle name not UTF-8")?;
        let data = take(&mut b)?;
        out.push((name, data));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_round_trip() {
        let files = vec![
            ("a/b.yml".to_string(), b"x: 1".to_vec()),
            ("c".into(), vec![]),
        ];
        assert_eq!(unbundle(&bundle(&files)).unwrap(), files);
        assert!(unbundle(&[1, 0, 0]).is_err());
    }
}
