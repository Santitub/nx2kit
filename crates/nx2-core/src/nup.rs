//! The NUP container ("NX Package", magic `NUP\x01`).
//!
//! Layout (after Lichii/Eglantine's `nup_container`, GPL-3):
//!
//! * superblock (0x80): sizes, TOC location and SHA-256, blob offset,
//!   package count;
//! * TOC (`TOC\x01`): packages (0x40 each), directories (0x18), files (0x50,
//!   each with the SHA-256 of its decoded content), a `u32` child array and a
//!   string pool;
//! * extents: raw or zstd, 16-byte aligned;
//! * per-package metadata blocks of TLVs (NPDM, icon, names, versions).
//!
//! Nothing is encrypted. The TOC hash is verified on open.

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::source::ReadAt;

pub const MAGIC: &[u8; 4] = b"NUP\x01";
const SUPERBLOCK_SIZE: usize = 0x80;
const TOC_MAGIC: u32 = 0x0143_4F54; // "TOC\x01"
const TOC_HEADER: usize = 0x30;
const PACKAGE_REC: usize = 0x40;
const DIR_REC: usize = 0x18;
const FILE_REC: usize = 0x50;
pub const NO_DIR: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageKind {
    Base,
    Update,
    Addon,
    Unknown,
}

impl PackageKind {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Base,
            1 => Self::Update,
            2 => Self::Addon,
            _ => Self::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Update => "update",
            Self::Addon => "addon",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    Raw,
    Zstd,
    Unknown(u8),
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PackageMeta {
    pub title: String,
    pub publisher: String,
    pub display_version: String,
    pub dump_source: String,
    pub localized_titles: Vec<String>,
    pub npdm_size: u32,
    pub icon_size: u32,
    pub localized_icons: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Package {
    pub index: usize,
    pub title_id: u64,
    pub kind: PackageKind,
    pub version: u32,
    pub standalone_update: bool,
    #[serde(skip)]
    pub root_dir: u32,
    #[serde(skip)]
    pub exefs_dir: u32,
    #[serde(skip)]
    pub romfs_dir: u32,
    pub meta_offset: u64,
    pub meta_size: u32,
    pub meta: PackageMeta,
}

impl Package {
    pub fn title_id_hex(&self) -> String {
        format!("{:016X}", self.title_id)
    }

    /// `major.minor.micro` as encoded in the package version field.
    pub fn version_string(&self) -> String {
        let v = self.version;
        if v == 0 {
            return String::new();
        }
        format!("{}.{}.{}", v >> 16, (v >> 8) & 0xff, v & 0xff)
    }

    /// Display name: the title from metadata, falling back to the title ID.
    pub fn display_name(&self) -> String {
        if self.meta.title.is_empty() {
            self.title_id_hex()
        } else {
            self.meta.title.clone()
        }
    }

    pub fn sections(&self) -> impl Iterator<Item = (Section, u32)> {
        [
            (Section::Exefs, self.exefs_dir),
            (Section::Romfs, self.romfs_dir),
        ]
        .into_iter()
        .filter(|(_, d)| *d != NO_DIR)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Section {
    Exefs,
    Romfs,
}

impl Section {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exefs => "exefs",
            Self::Romfs => "romfs",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Dir {
    pub name: String,
    pub first_child: u32,
    pub child_count: u32,
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    pub size: u64,
    pub extent_offset: u64,
    pub extent_size: u64,
    pub sha256: [u8; 32],
    pub codec: Codec,
}

/// A file reached by walking a package section.
#[derive(Debug, Clone)]
pub struct WalkEntry {
    pub package: usize,
    pub section: Section,
    /// Path inside the section, `/`-separated, without a leading slash.
    pub path: String,
    pub file: usize,
}

pub struct Nup<S> {
    src: S,
    pub header_version: u16,
    pub toc_offset: u64,
    pub toc_size: u64,
    pub blob_offset: u64,
    pub file_size: u64,
    pub packages: Vec<Package>,
    pub dirs: Vec<Dir>,
    pub files: Vec<FileEntry>,
    children: Vec<u32>,
}

impl<S: ReadAt> Nup<S> {
    pub fn open(src: S) -> Result<Self> {
        let sb = src.read_vec(0, SUPERBLOCK_SIZE)?;
        let mut r = Le::new(&sb);
        if r.bytes(4)? != MAGIC {
            return Err(Error::InvalidNup("bad magic (expected NUP\\x01)".into()));
        }
        let header_size = r.u16()?;
        let header_version = r.u16()?;
        let toc_offset = r.u64()?;
        let toc_size = r.u64()?;
        let toc_sha: [u8; 32] = r.bytes(32)?.try_into().unwrap();
        let blob_offset = r.u64()?;
        let file_size = r.u64()?;
        let package_count = r.u32()? as usize;
        let flags = r.u32()?;
        if (header_size as usize) < SUPERBLOCK_SIZE || flags != 0 {
            return Err(Error::InvalidNup(format!(
                "unsupported superblock (size {header_size:#x}, flags {flags:#x})"
            )));
        }
        if toc_size > 1 << 31 {
            return Err(Error::InvalidNup(format!(
                "implausible TOC size {toc_size}"
            )));
        }

        let toc = src.read_vec(toc_offset, toc_size as usize)?;
        if Sha256::digest(&toc).as_slice() != toc_sha {
            return Err(Error::InvalidNup(
                "TOC SHA-256 mismatch (corrupt download or wrong offset)".into(),
            ));
        }

        let mut r = Le::new(&toc);
        let magic = r.u32()?;
        let toc_packages = r.u32()? as usize;
        let dir_count = r.u64()? as usize;
        let file_count = r.u64()? as usize;
        let pool_offset = r.u64()? as usize;
        let _pool_size = r.u64()?;
        if magic != TOC_MAGIC || toc_packages != package_count {
            return Err(Error::InvalidNup("bad TOC header".into()));
        }
        let children_offset = TOC_HEADER
            .checked_add(package_count * PACKAGE_REC)
            .and_then(|v| v.checked_add(dir_count.checked_mul(DIR_REC)?))
            .and_then(|v| v.checked_add(file_count.checked_mul(FILE_REC)?))
            .filter(|&v| v <= pool_offset && pool_offset <= toc.len())
            .ok_or_else(|| Error::InvalidNup("TOC tables overlap or exceed the TOC".into()))?;
        let pool = &toc[pool_offset..];
        let string = |off: u32, len: u32| -> Result<String> {
            let (o, l) = (off as usize, len as usize);
            pool.get(o..o + l)
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .ok_or_else(|| Error::InvalidNup(format!("string {o:#x}+{l} outside the pool")))
        };

        let mut r = Le::at(&toc, TOC_HEADER);
        let mut packages = Vec::with_capacity(package_count);
        for index in 0..package_count {
            let title_id = r.u64()?;
            let root_dir = r.u32()?;
            let exefs_dir = r.u32()?;
            let romfs_dir = r.u32()?;
            let version = r.u32()?;
            let kind = PackageKind::from_u8(r.u8()?);
            let pflags = r.u8()?;
            r.skip(2 + 4)?;
            let meta_offset = r.u64()?;
            let meta_size = r.u32()?;
            r.skip(PACKAGE_REC - 0x2c)?;
            packages.push(Package {
                index,
                title_id,
                kind,
                version,
                standalone_update: pflags & 1 != 0,
                root_dir,
                exefs_dir,
                romfs_dir,
                meta_offset,
                meta_size,
                meta: PackageMeta::default(),
            });
        }

        let mut dirs = Vec::with_capacity(dir_count);
        for _ in 0..dir_count {
            let name_off = r.u32()?;
            let name_len = r.u32()?;
            let first_child = r.u32()?;
            let child_count = r.u32()?;
            r.skip(8)?;
            dirs.push(Dir {
                name: string(name_off, name_len)?,
                first_child,
                child_count,
            });
        }

        let mut files = Vec::with_capacity(file_count);
        for _ in 0..file_count {
            let name_off = r.u32()?;
            let name_len = r.u32()?;
            let size = r.u64()?;
            let extent_offset = r.u64()?;
            let extent_size = r.u64()?;
            let sha256: [u8; 32] = r.bytes(32)?.try_into().unwrap();
            let codec = match r.u8()? {
                0 => Codec::Raw,
                1 => Codec::Zstd,
                c => Codec::Unknown(c),
            };
            r.skip(FILE_REC - 0x41)?;
            files.push(FileEntry {
                name: string(name_off, name_len)?,
                size,
                extent_offset,
                extent_size,
                sha256,
                codec,
            });
        }

        let children = toc[children_offset..pool_offset]
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();

        let mut nup = Self {
            src,
            header_version,
            toc_offset,
            toc_size,
            blob_offset,
            file_size,
            packages,
            dirs,
            files,
            children,
        };
        for i in 0..nup.packages.len() {
            let meta = nup
                .read_meta(&nup.packages[i])
                .map(|b| parse_meta(&b))
                .unwrap_or_default();
            nup.packages[i].meta = meta;
        }
        Ok(nup)
    }

    pub fn source(&self) -> &S {
        &self.src
    }

    /// Raw metadata block of a package (empty when it has none).
    pub fn read_meta(&self, pkg: &Package) -> Result<Vec<u8>> {
        if pkg.meta_offset == 0 || pkg.meta_size == 0 {
            return Ok(Vec::new());
        }
        self.src.read_vec(pkg.meta_offset, pkg.meta_size as usize)
    }

    /// Every file of a package, depth-first in TOC order (files and
    /// subdirectories interleaved exactly as the child array lists them).
    /// Entries whose name is not a plain component ([`safe_name`]) are
    /// skipped with everything below them.
    pub fn walk(&self, pkg: &Package) -> Vec<WalkEntry> {
        let mut out = Vec::new();
        for (section, dir) in pkg.sections() {
            self.walk_dir(pkg.index, section, dir, String::new(), 0, &mut out);
        }
        out
    }

    fn walk_dir(
        &self,
        package: usize,
        section: Section,
        d: u32,
        prefix: String,
        depth: usize,
        out: &mut Vec<WalkEntry>,
    ) {
        // Guard against cyclic directory tables in malformed files.
        const MAX_DEPTH: usize = 256;
        let Some(dir) = self.dirs.get(d as usize) else {
            return;
        };
        if depth > MAX_DEPTH {
            return;
        }
        let start = (dir.first_child as usize).min(self.children.len());
        let end = (start + dir.child_count as usize).min(self.children.len());
        for &child in &self.children[start..end] {
            let child = child as usize;
            if child >= self.dirs.len() {
                let file = child - self.dirs.len();
                if let Some(f) = self.files.get(file).filter(|f| safe_name(&f.name)) {
                    out.push(WalkEntry {
                        package,
                        section,
                        path: join(&prefix, &f.name),
                        file,
                    });
                }
            } else if safe_name(&self.dirs[child].name) {
                let sub = join(&prefix, &self.dirs[child].name);
                self.walk_dir(package, section, child as u32, sub, depth + 1, out);
            }
        }
    }

    /// Directory and file names that [`walk`](Self::walk) skips because
    /// they are not plain components (a damaged or crafted package).
    pub fn unsafe_names(&self) -> Vec<&str> {
        let roots: Vec<u32> = self
            .packages
            .iter()
            .flat_map(|p| p.sections().map(|(_, d)| d))
            .collect();
        let dirs = (self.dirs.iter().enumerate())
            .filter(|(i, _)| !roots.contains(&(*i as u32)))
            .map(|(_, d)| d.name.as_str());
        let files = self.files.iter().map(|f| f.name.as_str());
        dirs.chain(files).filter(|n| !safe_name(n)).collect()
    }

    /// Whether the extent of `f` lies inside the readable source (relevant for
    /// incomplete multi-volume sets).
    pub fn is_available(&self, f: &FileEntry) -> bool {
        let len = if f.extent_size == 0 {
            f.size
        } else {
            f.extent_size
        };
        f.extent_offset
            .checked_add(len)
            .is_some_and(|end| end <= self.src.len())
    }
}

/// Whether a TOC name is one plain path component. Game packages never
/// hold anything else; names such as `..`, `a/b`, `a\b` or `C:` could
/// make a path that leaves the output folder, so `walk` skips them, and
/// control characters or Windows device names (`CON`, `nul.txt`) would not
/// write a file there either.
pub fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
        && !windows_device(name)
}

/// `CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9` and `LPT1`-`LPT9`, with any
/// extension and in any case: Windows opens the device, not a file.
fn windows_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && matches!(upper.as_bytes()[3], b'1'..=b'9'))
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

/// Decodes the TLV metadata block of a package. Unknown tags are ignored.
pub fn parse_meta(block: &[u8]) -> PackageMeta {
    let mut meta = PackageMeta::default();
    let text = |b: &[u8]| {
        String::from_utf8_lossy(b)
            .trim_end_matches('\0')
            .to_string()
    };
    let mut pos = 0usize;
    while pos + 8 <= block.len() {
        let tag = u16::from_le_bytes([block[pos], block[pos + 1]]);
        let size = u32::from_le_bytes(block[pos + 4..pos + 8].try_into().unwrap());
        pos += 8;
        let end = pos.saturating_add(size as usize).min(block.len());
        let payload = &block[pos..end];
        pos = end;
        match tag {
            1 => meta.npdm_size = size,
            3 => meta.icon_size = size,
            4 => meta.display_version = text(payload),
            5 => meta.title = text(payload),
            6 => meta.publisher = text(payload),
            8 => meta.dump_source = text(payload),
            9 | 10 => {
                let mut q = 0usize;
                while q < payload.len() {
                    let lang_len = payload[q] as usize;
                    q += 1;
                    let Some(lang) = payload.get(q..q + lang_len) else {
                        break;
                    };
                    q += lang_len;
                    let Some(len_bytes) = payload.get(q..q + 4) else {
                        break;
                    };
                    let data_len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
                    q += 4 + data_len;
                    if lang_len == 0 && data_len == 0 {
                        break;
                    }
                    if tag == 9 {
                        meta.localized_titles.push(text(lang));
                    } else {
                        meta.localized_icons += 1;
                    }
                }
            }
            _ => {}
        }
    }
    meta
}

/// Little-endian cursor with bounds checks.
pub(crate) struct Le<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Le<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    pub(crate) fn at(buf: &'a [u8], pos: usize) -> Self {
        Self { buf, pos }
    }
    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let s = self
            .buf
            .get(self.pos..self.pos + n)
            .ok_or_else(|| Error::InvalidNup(format!("truncated structure at {:#x}", self.pos)))?;
        self.pos += n;
        Ok(s)
    }
    pub(crate) fn skip(&mut self, n: usize) -> Result<()> {
        self.bytes(n).map(|_| ())
    }
    pub(crate) fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }
    pub(crate) fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }
    pub(crate) fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    pub(crate) fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
    }
}
