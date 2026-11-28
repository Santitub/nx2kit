//! Where the zstd dictionaries of `.zs` files come from: the game's own
//! `Pack/ZsDic.pack.zs` (inside an opened package, or in an extracted
//! romfs tree next to the inputs), `--zsdic`, `$NX2_ZSDIC`, and a cache of
//! every dictionary seen before (`~/.cache/nx2/zsdic`, or `$NX2_CACHE`).

use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use nx2_core::extract;
use nx2_core::nup::Nup;
use nx2_core::ReadAt;
use nx2_formats::zs;

const PACK: &str = "Pack/ZsDic.pack.zs";

fn cache_dir() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("NX2_CACHE") {
        return Some(PathBuf::from(p).join("zsdic"));
    }
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("nx2").join("zsdic"))
}

/// `zs.zsdic` -> `zs`; a cache file `<id>-<hash>[.<name>].zsdic` ->
/// its name, if it has one.
fn dictionary_name(file: &str) -> Option<String> {
    let n = file.rsplit('/').next().unwrap_or(file);
    let n = n.strip_suffix(".zsdic").unwrap_or(n);
    let cached = n.len() >= 25
        && n.as_bytes()[8] == b'-'
        && n[..8]
            .bytes()
            .chain(n[9..25].bytes())
            .all(|c| c.is_ascii_hexdigit());
    if cached {
        return n.get(26..).filter(|s| !s.is_empty()).map(str::to_string);
    }
    (!n.is_empty()).then(|| n.to_string())
}

/// Registers a dictionary (with its pack member name, if known) and
/// keeps a copy in the cache as `<id>-<hash>[.<name>].zsdic`.
fn add(dict: Vec<u8>, name: Option<&str>) {
    let Some(id) = zs::dictionary_id_of(&dict) else {
        return;
    };
    let name = name.and_then(dictionary_name);
    if let Some(n) = &name {
        zs::name_dictionary(n, id);
    }
    if let Some(dir) = cache_dir() {
        let hash = hex::encode(&Sha256::digest(&dict)[..8]);
        let suffix = name.as_deref().map(|n| format!(".{n}")).unwrap_or_default();
        let path = dir.join(format!("{id:08x}-{hash}{suffix}.zsdic"));
        if !path.exists() && fs::create_dir_all(&dir).is_ok() {
            let tmp = path.with_extension("tmp");
            if fs::write(&tmp, &dict).is_ok() {
                let _ = fs::rename(&tmp, &path);
            }
        }
    }
    zs::register(dict);
}

fn add_pack(data: &[u8]) -> bool {
    let plain;
    let sarc = if zs::is_frame(data) {
        match zs::decompress(data) {
            Ok(p) => {
                plain = p;
                &plain[..]
            }
            Err(_) => return false,
        }
    } else {
        data
    };
    let Ok(entries) = nx2_formats::sarc::entries(sarc) else {
        return false;
    };
    let mut any = false;
    for e in entries {
        if zs::dictionary_id_of(e.data).is_some() {
            add(e.data.to_vec(), Some(&e.name));
            any = true;
        }
    }
    any
}

/// A `.zsdic`, a `ZsDic.pack[.zs]`, or a directory holding either.
fn add_path(p: &Path) -> bool {
    if p.is_dir() {
        let Ok(rd) = fs::read_dir(p) else {
            return false;
        };
        let mut any = false;
        for e in rd.flatten() {
            let f = e.path();
            if f.is_file() {
                any |= add_path(&f);
            }
        }
        return any;
    }
    let Ok(data) = fs::read(p) else {
        return false;
    };
    if zs::dictionary_id_of(&data).is_some() {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
        add(data, name.as_deref());
        true
    } else {
        add_pack(&data)
    }
}

/// Loads the cache, `$NX2_ZSDIC` and the `--zsdic` paths.
pub fn init(explicit: &[PathBuf]) {
    if let Some(dir) = cache_dir() {
        if let Ok(rd) = fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "zsdic") {
                    if let Ok(d) = fs::read(&p) {
                        if let Some(id) = zs::register(d) {
                            let file = p.file_name().unwrap_or_default().to_string_lossy();
                            if let Some(n) = dictionary_name(&file) {
                                zs::name_dictionary(&n, id);
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(env) = std::env::var_os("NX2_ZSDIC") {
        for p in std::env::split_paths(&env) {
            add_path(&p);
        }
    }
    for p in explicit {
        if !add_path(p) {
            eprintln!("warning: {}: no zstd dictionaries found", p.display());
        }
    }
}

/// The `Pack/ZsDic.pack.zs` of every package of an opened dump.
pub fn from_nup<S: ReadAt>(nup: &Nup<S>) {
    for pkg in &nup.packages {
        for w in nup.walk(pkg) {
            if w.path == PACK {
                if let Ok(data) = extract::read_file(nup, &nup.files[w.file]) {
                    add_pack(&data);
                }
            }
        }
    }
}

/// The dictionaries of an extracted romfs tree that contains one of the
/// inputs (`Pack/ZsDic.pack.zs`, or its unpacked `ZsDic.pack.d/`).
pub fn near(paths: &[PathBuf]) {
    let mut seen = std::collections::HashSet::new();
    for p in paths {
        let abs = fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        for dir in abs.ancestors() {
            if !seen.insert(dir.to_path_buf()) {
                break;
            }
            let found = ["", "romfs"].iter().any(|sub| {
                let pack = dir.join(sub).join("Pack");
                [
                    pack.join("ZsDic.pack.zs"),
                    pack.join("ZsDic.pack"),
                    pack.join("ZsDic.pack.d"),
                ]
                .iter()
                .any(|c| c.exists() && add_path(c))
            });
            if found {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::dictionary_name;

    #[test]
    fn names_from_pack_members_and_cache_files() {
        assert_eq!(
            dictionary_name("bcett.byml.zsdic").as_deref(),
            Some("bcett.byml")
        );
        assert_eq!(
            dictionary_name("00000003-34dd4564285d28ce.bcett.byml.zsdic").as_deref(),
            Some("bcett.byml")
        );
        assert_eq!(dictionary_name("00000001-341f8de994c33deb.zsdic"), None);
    }
}
