//! Synthetic NUP files for tests: packages with exefs/romfs trees, raw or
//! zstd extents and a valid TOC hash. Not a general writer (no metadata
//! blocks, no volumes).

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use crate::nup::{Section, NO_DIR};

pub struct File {
    pub section: Section,
    /// `/`-separated path inside the section.
    pub path: String,
    pub data: Vec<u8>,
    /// Store the extent zstd-compressed.
    pub zstd: bool,
}

pub struct Package {
    pub title_id: u64,
    /// 0 base, 1 update, 2 add-on.
    pub kind: u8,
    pub version: u32,
    pub files: Vec<File>,
}

impl Package {
    pub fn new(title_id: u64, kind: u8) -> Self {
        Package {
            title_id,
            kind,
            version: 0,
            files: Vec::new(),
        }
    }

    pub fn romfs(mut self, path: &str, data: &[u8]) -> Self {
        self.files.push(File {
            section: Section::Romfs,
            path: path.into(),
            data: data.to_vec(),
            zstd: false,
        });
        self
    }

    pub fn romfs_zstd(mut self, path: &str, data: &[u8]) -> Self {
        self.files.push(File {
            section: Section::Romfs,
            path: path.into(),
            data: data.to_vec(),
            zstd: true,
        });
        self
    }

    pub fn exefs(mut self, path: &str, data: &[u8]) -> Self {
        self.files.push(File {
            section: Section::Exefs,
            path: path.into(),
            data: data.to_vec(),
            zstd: false,
        });
        self
    }
}

#[derive(Default)]
struct Node {
    dirs: BTreeMap<String, Node>,
    files: Vec<(String, usize)>,
}

struct Toc {
    dirs: Vec<(String, u32, u32)>,
    children: Vec<u32>,
}

/// Directory ids in preorder; returns the id of `node`.
fn number(node: &Node, name: &str, names: &mut Vec<String>) -> u32 {
    let id = names.len() as u32;
    names.push(name.to_string());
    for (n, sub) in &node.dirs {
        number(sub, n, names);
    }
    id
}

/// Writes the child blocks of `node` (whose id is `id`), with `next`
/// the id of its first subdirectory.
fn link(node: &Node, id: u32, dir_count: u32, toc: &mut Toc) {
    let first = toc.children.len() as u32;
    let mut next = id + 1;
    let mut subs = Vec::new();
    for sub in node.dirs.values() {
        toc.children.push(next);
        subs.push((next, sub));
        next += count_dirs(sub);
    }
    for (_, f) in &node.files {
        toc.children.push(dir_count + *f as u32);
    }
    toc.dirs[id as usize].1 = first;
    toc.dirs[id as usize].2 = toc.children.len() as u32 - first;
    for (sid, sub) in subs {
        link(sub, sid, dir_count, toc);
    }
}

fn count_dirs(n: &Node) -> u32 {
    1 + n.dirs.values().map(count_dirs).sum::<u32>()
}

/// A complete NUP file.
pub fn build(packages: &[Package]) -> Vec<u8> {
    // Trees: one per package section, files numbered globally.
    let mut files: Vec<(&File, String)> = Vec::new();
    let mut roots: Vec<[Option<Node>; 2]> = Vec::new();
    for p in packages {
        let mut sections: [Option<Node>; 2] = [None, None];
        for f in &p.files {
            let slot = match f.section {
                Section::Exefs => 0,
                Section::Romfs => 1,
            };
            let mut node = sections[slot].get_or_insert_with(Node::default);
            let parts: Vec<&str> = f.path.split('/').collect();
            for d in &parts[..parts.len() - 1] {
                node = node.dirs.entry(d.to_string()).or_default();
            }
            let name = parts[parts.len() - 1].to_string();
            node.files.push((name.clone(), files.len()));
            files.push((f, name));
        }
        roots.push(sections);
    }
    let mut names = Vec::new();
    let mut section_ids: Vec<[u32; 2]> = Vec::new();
    for sections in &roots {
        let mut ids = [NO_DIR; 2];
        for (i, s) in sections.iter().enumerate() {
            if let Some(n) = s {
                ids[i] = number(n, "", &mut names);
            }
        }
        section_ids.push(ids);
    }
    let dir_count = names.len() as u32;
    let mut toc = Toc {
        dirs: names.iter().map(|n| (n.clone(), 0, 0)).collect(),
        children: Vec::new(),
    };
    for (sections, ids) in roots.iter().zip(&section_ids) {
        for (s, id) in sections.iter().zip(ids) {
            if let Some(n) = s {
                link(n, *id, dir_count, &mut toc);
            }
        }
    }

    // String pool.
    let mut pool = Vec::new();
    let mut intern = |s: &str| -> (u32, u32) {
        let o = pool.len() as u32;
        pool.extend_from_slice(s.as_bytes());
        (o, s.len() as u32)
    };
    let dir_names: Vec<(u32, u32)> = toc.dirs.iter().map(|d| intern(&d.0)).collect();
    let file_names: Vec<(u32, u32)> = files.iter().map(|f| intern(&f.1)).collect();

    // Extents, placed after the TOC.
    let extents: Vec<(Vec<u8>, u8)> = files
        .iter()
        .map(|(f, _)| {
            if f.zstd {
                (zstd::bulk::compress(&f.data, 3).unwrap(), 1)
            } else {
                (f.data.clone(), 0)
            }
        })
        .collect();
    let pool_offset = 0x30
        + 0x40 * packages.len()
        + 0x18 * toc.dirs.len()
        + 0x50 * files.len()
        + 4 * toc.children.len();
    let toc_size = pool_offset + pool.len();
    let toc_offset = 0x80u64;
    let blob = (toc_offset as usize + toc_size + 15) & !15;
    let mut offsets = Vec::new();
    let mut at = blob;
    for (e, _) in &extents {
        offsets.push(at as u64);
        at = (at + e.len() + 15) & !15;
    }

    let mut t = Vec::with_capacity(toc_size);
    t.extend_from_slice(&0x0143_4F54u32.to_le_bytes());
    t.extend_from_slice(&(packages.len() as u32).to_le_bytes());
    t.extend_from_slice(&(toc.dirs.len() as u64).to_le_bytes());
    t.extend_from_slice(&(files.len() as u64).to_le_bytes());
    t.extend_from_slice(&(pool_offset as u64).to_le_bytes());
    t.extend_from_slice(&(pool.len() as u64).to_le_bytes());
    t.resize(0x30, 0);
    for (p, ids) in packages.iter().zip(&section_ids) {
        let start = t.len();
        t.extend_from_slice(&p.title_id.to_le_bytes());
        t.extend_from_slice(&NO_DIR.to_le_bytes());
        t.extend_from_slice(&ids[0].to_le_bytes());
        t.extend_from_slice(&ids[1].to_le_bytes());
        t.extend_from_slice(&p.version.to_le_bytes());
        t.push(p.kind);
        t.resize(start + 0x40, 0);
    }
    for (d, (o, l)) in toc.dirs.iter().zip(&dir_names) {
        let start = t.len();
        for v in [*o, *l, d.1, d.2] {
            t.extend_from_slice(&v.to_le_bytes());
        }
        t.resize(start + 0x18, 0);
    }
    for (i, ((f, _), (o, l))) in files.iter().zip(&file_names).enumerate() {
        let start = t.len();
        t.extend_from_slice(&o.to_le_bytes());
        t.extend_from_slice(&l.to_le_bytes());
        t.extend_from_slice(&(f.data.len() as u64).to_le_bytes());
        t.extend_from_slice(&offsets[i].to_le_bytes());
        t.extend_from_slice(&(extents[i].0.len() as u64).to_le_bytes());
        t.extend_from_slice(&Sha256::digest(&f.data));
        t.push(extents[i].1);
        t.resize(start + 0x50, 0);
    }
    for c in &toc.children {
        t.extend_from_slice(&c.to_le_bytes());
    }
    t.extend_from_slice(&pool);

    let mut out = Vec::with_capacity(at);
    out.extend_from_slice(b"NUP\x01");
    out.extend_from_slice(&0x80u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&toc_offset.to_le_bytes());
    out.extend_from_slice(&(t.len() as u64).to_le_bytes());
    out.extend_from_slice(&Sha256::digest(&t));
    out.extend_from_slice(&(blob as u64).to_le_bytes());
    out.extend_from_slice(&(at as u64).to_le_bytes());
    out.extend_from_slice(&(packages.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.resize(0x80, 0);
    out.extend_from_slice(&t);
    for (i, (e, _)) in extents.iter().enumerate() {
        out.resize(offsets[i] as usize, 0);
        out.extend_from_slice(e);
    }
    out.resize(at, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract;
    use crate::nup::Nup;

    fn sample() -> Vec<u8> {
        build(&[
            Package::new(0x0100_0000_0000_1000, 0)
                .exefs("main", b"\x7fNSO")
                .romfs("Pack/A.pack", b"base A")
                .romfs("Tex/B.bntx", b"texture")
                .romfs_zstd("Sound/C.bwav", &b"pcm".repeat(1000)),
            Package::new(0x0100_0000_0000_1800, 1).romfs("Pack/A.pack", b"update A"),
        ])
    }

    #[test]
    fn opens_and_walks() {
        let nup = Nup::open(sample()).unwrap();
        assert_eq!(nup.packages.len(), 2);
        let paths: Vec<String> = nup
            .walk(&nup.packages[0])
            .iter()
            .map(|w| format!("{}/{}", w.section.as_str(), w.path))
            .collect();
        assert_eq!(
            paths,
            [
                "exefs/main",
                "romfs/Pack/A.pack",
                "romfs/Sound/C.bwav",
                "romfs/Tex/B.bntx"
            ]
        );
        let upd = nup.walk(&nup.packages[1]);
        assert_eq!(upd.len(), 1);
        assert_eq!(
            extract::read_file(&nup, &nup.files[upd[0].file]).unwrap(),
            b"update A"
        );
    }

    #[test]
    fn reads_zstd_extents_and_checks_hashes() {
        let nup = Nup::open(sample()).unwrap();
        let w = nup
            .walk(&nup.packages[0])
            .into_iter()
            .find(|w| w.path.ends_with("C.bwav"))
            .unwrap();
        let f = &nup.files[w.file];
        assert!(f.extent_size < f.size);
        let mut out = Vec::new();
        let (len, sha) = extract::stream_file(&nup, f, &mut out).unwrap();
        assert_eq!(len, 3000);
        assert_eq!(sha, f.sha256);
        assert_eq!(out, b"pcm".repeat(1000));
        assert_eq!(extract::read_head(&nup, f, 6).unwrap(), b"pcmpcm");
    }

    #[test]
    fn rejects_a_corrupt_toc() {
        let mut d = sample();
        d[0x90] ^= 0xFF;
        assert!(Nup::open(d).is_err());
    }

    #[test]
    fn plan_selects_by_directory() {
        let nup = Nup::open(sample()).unwrap();
        let opts = extract::PlanOptions::default();
        let all = extract::plan(&nup, &opts);
        assert_eq!(all.jobs.len(), 5);
    }
}
