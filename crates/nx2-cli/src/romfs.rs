//! A romfs to look files up by path: the merged romfs of a package (later
//! packages win: update over base, add-ons last) or extracted directories
//! (later ones win). `.zs` files are found by their plain name and come
//! back decompressed.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use nx2_core::extract;
use nx2_core::nup::Section;
use nx2_core::open::Opened;
use nx2_formats::zs;

pub enum Romfs<'a> {
    Package {
        opened: &'a Opened,
        /// Plain path (no `romfs/`, no `.zs`) -> file index.
        files: HashMap<String, usize>,
    },
    Dirs {
        roots: Vec<PathBuf>,
        /// Plain path -> real file, later roots win.
        files: HashMap<String, PathBuf>,
    },
}

fn plain(path: &str) -> &str {
    path.strip_suffix(".zs").unwrap_or(path)
}

fn decode(data: Vec<u8>) -> Option<Vec<u8>> {
    if zs::is_frame(&data) {
        zs::decompress(&data).ok()
    } else {
        Some(data)
    }
}

impl<'a> Romfs<'a> {
    pub fn package(opened: &'a Opened) -> Romfs<'a> {
        let nup = &opened.nup;
        let mut files = HashMap::new();
        for pkg in &nup.packages {
            for w in nup.walk(pkg) {
                if w.section == Section::Romfs {
                    files.insert(plain(&w.path).to_string(), w.file);
                }
            }
        }
        Romfs::Package { opened, files }
    }

    /// Extracted romfs trees. A directory that holds a `romfs/` folder is
    /// taken as its parent.
    pub fn dirs(roots: &[PathBuf]) -> anyhow::Result<Romfs<'static>> {
        let mut files = HashMap::new();
        let mut real = Vec::new();
        for r in roots {
            let r = if r.join("romfs").is_dir() {
                r.join("romfs")
            } else {
                r.clone()
            };
            let mut found = Vec::new();
            crate::unpack::collect(&r, &mut found)?;
            for f in found {
                if let Ok(rel) = f.strip_prefix(&r) {
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    files.insert(plain(&rel).to_string(), f.clone());
                }
            }
            real.push(r);
        }
        Ok(Romfs::Dirs { roots: real, files })
    }

    /// Plain paths of every file.
    pub fn paths(&self) -> Vec<&str> {
        let mut v: Vec<&str> = match self {
            Romfs::Package { files, .. } => files.keys().map(|s| s.as_str()).collect(),
            Romfs::Dirs { files, .. } => files.keys().map(|s| s.as_str()).collect(),
        };
        v.sort_unstable();
        v
    }

    pub fn contains(&self, path: &str) -> bool {
        match self {
            Romfs::Package { files, .. } => files.contains_key(plain(path)),
            Romfs::Dirs { files, .. } => files.contains_key(plain(path)),
        }
    }

    /// The file at `path` (with or without `.zs`), decompressed.
    pub fn get(&self, path: &str) -> Option<Vec<u8>> {
        let path = plain(path);
        match self {
            Romfs::Package { opened, files } => {
                let f = &opened.nup.files[*files.get(path)?];
                decode(extract::read_file(&opened.nup, f).ok()?)
            }
            Romfs::Dirs { files, .. } => decode(fs::read(files.get(path)?).ok()?),
        }
    }

    /// The file at `path` as stored (a zstd frame for `.zs` files).
    pub fn get_raw(&self, path: &str) -> Option<Vec<u8>> {
        let path = plain(path);
        match self {
            Romfs::Package { opened, files } => {
                let f = &opened.nup.files[*files.get(path)?];
                extract::read_file(&opened.nup, f).ok()
            }
            Romfs::Dirs { files, .. } => fs::read(files.get(path)?).ok(),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Romfs::Package { opened, .. } => opened.nup.source().describe(),
            Romfs::Dirs { roots, .. } => roots
                .iter()
                .map(|r| r.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

/// Whether `p` is a directory input (as opposed to a package or a link).
pub fn is_dir_input(p: &str) -> bool {
    Path::new(p).is_dir()
}
