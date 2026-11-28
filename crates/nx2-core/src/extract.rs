//! Extraction of NUP files to disk.

use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::filter::{Category, Selection};
use crate::nup::{Codec, FileEntry, Nup, Package, PackageKind, Section};
use crate::source::ReadAt;

const CHUNK: usize = 8 << 20;

/// Which packages to include.
#[derive(Debug, Clone, Default)]
pub struct PackageFilter {
    pub index: Option<usize>,
    pub kind: Option<PackageKind>,
}

impl PackageFilter {
    pub fn accepts(&self, p: &Package) -> bool {
        self.index.is_none_or(|i| i == p.index) && self.kind.is_none_or(|k| k == p.kind)
    }
}

#[derive(Debug, Clone, Default)]
pub struct PlanOptions {
    pub packages: PackageFilter,
    pub selection: Selection,
    /// Skip files larger than this (0 = no limit).
    pub max_file_size: u64,
    /// Stop planning once this many bytes are selected (0 = no limit).
    pub max_total_size: u64,
    /// Keep `n` evenly spaced jobs (0 = all).
    pub sample: usize,
}

#[derive(Debug, Clone)]
pub struct Job {
    pub package: usize,
    pub section: Section,
    pub path: String,
    pub file: usize,
    pub category: Category,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub jobs: Vec<Job>,
    pub total_size: u64,
}

pub fn plan<S: ReadAt>(nup: &Nup<S>, opts: &PlanOptions) -> Plan {
    let mut plan = Plan::default();
    for pkg in nup.packages.iter().filter(|p| opts.packages.accepts(p)) {
        for e in nup.walk(pkg) {
            let size = nup.files[e.file].size;
            if !opts.selection.matches(e.section, &e.path) {
                continue;
            }
            if opts.max_file_size > 0 && size > opts.max_file_size {
                continue;
            }
            if opts.max_total_size > 0 && plan.total_size + size > opts.max_total_size {
                continue;
            }
            plan.total_size += size;
            plan.jobs.push(Job {
                package: e.package,
                section: e.section,
                category: Category::of(e.section, &e.path),
                path: e.path,
                file: e.file,
            });
        }
    }
    if opts.sample > 0 && opts.sample < plan.jobs.len() {
        let step = plan.jobs.len() as f64 / opts.sample as f64;
        plan.jobs = (0..opts.sample)
            .map(|i| plan.jobs[(i as f64 * step) as usize].clone())
            .collect();
        plan.total_size = plan.jobs.iter().map(|j| nup.files[j.file].size).sum();
    }
    plan
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Extracted,
    Verified,
    Skipped,
    Unavailable,
    HashMismatch,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub path: String,
    pub size: u64,
    pub codec: Codec,
    pub category: Category,
    pub sha256: String,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ExtractOptions {
    pub out_dir: PathBuf,
    pub verify: bool,
    pub overwrite: bool,
    pub jobs: usize,
}

/// Receives progress events from worker threads.
pub trait Progress: Sync {
    fn file_done(&self, _outcome: &Outcome, _bytes_done: u64) {}
}

impl Progress for () {}

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub extracted: usize,
    pub skipped: usize,
    pub failed: usize,
    pub bytes: u64,
}

#[derive(Serialize)]
struct Manifest<'a> {
    tool: &'static str,
    version: &'static str,
    packages: Vec<ManifestPackage<'a>>,
}

#[derive(Serialize)]
struct ManifestPackage<'a> {
    index: usize,
    kind: PackageKind,
    title_id: String,
    version: String,
    title: &'a str,
    directory: String,
    files: Vec<&'a Outcome>,
}

/// Directory that holds the files of one package: `00_base_<title>`.
pub fn package_dir(pkg: &Package) -> String {
    format!(
        "{:02}_{}_{}",
        pkg.index,
        pkg.kind.as_str(),
        sanitize(&pkg.display_name())
    )
}

/// Replaces characters that are invalid in file names on common platforms.
pub fn sanitize(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let s = s.trim_matches(|c| c == ' ' || c == '.').to_string();
    if s.is_empty() {
        "unnamed".into()
    } else {
        s
    }
}

pub fn run<S: ReadAt>(
    nup: &Nup<S>,
    plan: &Plan,
    opts: &ExtractOptions,
    progress: &dyn Progress,
) -> Result<(Summary, Vec<Outcome>)> {
    fs::create_dir_all(&opts.out_dir).map_err(|e| Error::io(opts.out_dir.display(), e))?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(opts.jobs.max(1))
        .build()
        .map_err(|e| Error::Other(e.to_string()))?;
    let bytes_done = AtomicU64::new(0);

    let outcomes: Vec<Outcome> = pool.install(|| {
        plan.jobs
            .par_iter()
            .map(|job| {
                let f = &nup.files[job.file];
                let dest = destination(nup, &opts.out_dir, job);
                let outcome = extract_one(nup, f, job, &dest, opts);
                let done = bytes_done.fetch_add(f.size, Ordering::Relaxed) + f.size;
                progress.file_done(&outcome, done);
                outcome
            })
            .collect()
    });

    let mut summary = Summary::default();
    for o in &outcomes {
        match o.status {
            Status::Extracted => {
                summary.extracted += 1;
                summary.bytes += o.size;
            }
            Status::Skipped => summary.skipped += 1,
            _ => summary.failed += 1,
        }
    }
    write_package_meta(nup, plan, &opts.out_dir)?;
    write_manifest(nup, plan, &outcomes, &opts.out_dir)?;
    Ok((summary, outcomes))
}

fn destination<S: ReadAt>(nup: &Nup<S>, out: &Path, job: &Job) -> PathBuf {
    let mut p = out
        .join(package_dir(&nup.packages[job.package]))
        .join(job.section.as_str());
    for part in job.path.split('/') {
        // TOC names never contain separators, but refuse traversal regardless.
        if part.is_empty() || part == "." || part == ".." {
            continue;
        }
        p.push(part);
    }
    p
}

fn extract_one<S: ReadAt>(
    nup: &Nup<S>,
    f: &FileEntry,
    job: &Job,
    dest: &Path,
    opts: &ExtractOptions,
) -> Outcome {
    let mut outcome = Outcome {
        path: format!("{}/{}", job.section.as_str(), job.path),
        size: f.size,
        codec: f.codec,
        category: job.category,
        sha256: hex::encode(f.sha256),
        status: Status::Extracted,
        error: None,
    };
    if !opts.overwrite && fs::metadata(dest).is_ok_and(|m| m.len() == f.size) {
        outcome.status = Status::Skipped;
        return outcome;
    }
    if !nup.is_available(f) {
        outcome.status = Status::Unavailable;
        return outcome;
    }
    match write_file(nup, f, dest, opts.verify) {
        Ok(true) => {}
        Ok(false) => outcome.status = Status::HashMismatch,
        Err(e) => {
            outcome.status = Status::Failed;
            outcome.error = Some(e.to_string());
        }
    }
    outcome
}

/// Writes one file through a `.part` sibling, renamed into place only when it
/// is complete (and, with `verify`, matches its SHA-256). Returns whether the
/// hash matched.
fn write_file<S: ReadAt>(nup: &Nup<S>, f: &FileEntry, dest: &Path, verify: bool) -> Result<bool> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| Error::io(parent.display(), e))?;
    }
    if f.size == 0 {
        fs::File::create(dest).map_err(|e| Error::io(dest.display(), e))?;
        return Ok(true);
    }
    let part = part_path(dest);
    let result = (|| -> Result<bool> {
        let file = fs::File::create(&part).map_err(|e| Error::io(part.display(), e))?;
        let mut out = BufWriter::with_capacity(1 << 20, file);
        let (written, digest) = stream_file(nup, f, &mut out)?;
        out.flush().map_err(|e| Error::io(part.display(), e))?;
        let ok = written == f.size && (!verify || digest == f.sha256);
        Ok(ok)
    })();
    match result {
        Ok(true) => {
            fs::rename(&part, dest).map_err(|e| Error::io(dest.display(), e))?;
            Ok(true)
        }
        other => {
            let _ = fs::remove_file(&part);
            other
        }
    }
}

/// Streams the decoded contents of `f` into `out`. Returns the number of
/// bytes produced and their SHA-256.
pub fn stream_file<S: ReadAt>(
    nup: &Nup<S>,
    f: &FileEntry,
    out: &mut dyn Write,
) -> Result<(u64, [u8; 32])> {
    let mut out = HashingWriter::new(out);
    let failed = |e: io::Error| Error::Other(format!("{e}"));
    let mut extent = ExtentReader::new(nup.source(), f.extent_offset, f.extent_size);
    match f.codec {
        Codec::Raw => {
            io::copy(&mut extent, &mut out).map_err(failed)?;
        }
        Codec::Zstd => {
            let mut dec = zstd::stream::read::Decoder::new(extent).map_err(failed)?;
            io::copy(&mut (&mut dec).take(f.size + 1), &mut out).map_err(failed)?;
        }
        Codec::Unknown(c) => return Err(Error::Other(format!("unsupported codec {c}"))),
    }
    let (written, digest, _) = out.finish();
    Ok((written, digest))
}

/// Decodes every planned file and checks its size and SHA-256 against the
/// TOC, without writing anything.
pub fn verify<S: ReadAt>(
    nup: &Nup<S>,
    plan: &Plan,
    jobs: usize,
    progress: &dyn Progress,
) -> Result<(Summary, Vec<Outcome>)> {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.max(1))
        .build()
        .map_err(|e| Error::Other(e.to_string()))?;
    let bytes_done = AtomicU64::new(0);
    let outcomes: Vec<Outcome> = pool.install(|| {
        plan.jobs
            .par_iter()
            .map(|job| {
                let f = &nup.files[job.file];
                let mut outcome = Outcome {
                    path: format!("{}/{}", job.section.as_str(), job.path),
                    size: f.size,
                    codec: f.codec,
                    category: job.category,
                    sha256: hex::encode(f.sha256),
                    status: Status::Verified,
                    error: None,
                };
                if !nup.is_available(f) {
                    outcome.status = Status::Unavailable;
                } else {
                    match stream_file(nup, f, &mut io::sink()) {
                        Ok((n, d)) if n == f.size && d == f.sha256 => {}
                        Ok(_) => outcome.status = Status::HashMismatch,
                        Err(e) => {
                            outcome.status = Status::Failed;
                            outcome.error = Some(e.to_string());
                        }
                    }
                }
                let done = bytes_done.fetch_add(f.size, Ordering::Relaxed) + f.size;
                progress.file_done(&outcome, done);
                outcome
            })
            .collect()
    });
    let mut summary = Summary::default();
    for o in &outcomes {
        if o.status == Status::Verified {
            summary.extracted += 1;
            summary.bytes += o.size;
        } else {
            summary.failed += 1;
        }
    }
    Ok((summary, outcomes))
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// What to reserve for `len` decoded bytes of a file: the TOC size, but no
/// more than 256 MiB up front, so a crafted size cannot exhaust memory
/// before the data proves it (the buffer still grows to the real size).
pub fn capacity(len: u64) -> usize {
    len.min(1 << 28) as usize
}

/// Reads one complete file into memory (for small lookups such as model data).
pub fn read_file<S: ReadAt>(nup: &Nup<S>, f: &FileEntry) -> Result<Vec<u8>> {
    read_head(nup, f, f.size)
}

/// Reads the first `len` decoded bytes of a file (fewer if it is shorter).
/// Only the bytes needed are fetched, which matters for remote sources.
pub fn read_head<S: ReadAt>(nup: &Nup<S>, f: &FileEntry, len: u64) -> Result<Vec<u8>> {
    let failed = |e: io::Error| Error::Other(e.to_string());
    let extent = ExtentReader::new(nup.source(), f.extent_offset, f.extent_size);
    let len = len.min(f.size);
    let mut out = Vec::with_capacity(capacity(len));
    match f.codec {
        Codec::Raw => {
            extent.take(len).read_to_end(&mut out).map_err(failed)?;
        }
        Codec::Zstd => {
            let dec = zstd::stream::read::Decoder::new(extent).map_err(failed)?;
            dec.take(len).read_to_end(&mut out).map_err(failed)?;
        }
        Codec::Unknown(c) => return Err(Error::Other(format!("unsupported codec {c}"))),
    }
    Ok(out)
}

fn write_package_meta<S: ReadAt>(nup: &Nup<S>, plan: &Plan, out: &Path) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for job in &plan.jobs {
        if !seen.insert(job.package) {
            continue;
        }
        let pkg = &nup.packages[job.package];
        if let Ok(meta) = nup.read_meta(pkg) {
            if !meta.is_empty() {
                let dir = out.join(package_dir(pkg));
                fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display(), e))?;
                let path = dir.join("meta.bin");
                fs::write(&path, meta).map_err(|e| Error::io(path.display(), e))?;
            }
        }
    }
    Ok(())
}

fn write_manifest<S: ReadAt>(
    nup: &Nup<S>,
    plan: &Plan,
    outcomes: &[Outcome],
    out: &Path,
) -> Result<()> {
    let mut packages: Vec<ManifestPackage> = Vec::new();
    for (job, outcome) in plan.jobs.iter().zip(outcomes) {
        if packages.last().is_none_or(|p| p.index != job.package) {
            let pkg = &nup.packages[job.package];
            packages.push(ManifestPackage {
                index: pkg.index,
                kind: pkg.kind,
                title_id: pkg.title_id_hex(),
                version: pkg.version_string(),
                title: &pkg.meta.title,
                directory: package_dir(pkg),
                files: Vec::new(),
            });
        }
        packages.last_mut().unwrap().files.push(outcome);
    }
    let manifest = Manifest {
        tool: "nx2",
        version: env!("CARGO_PKG_VERSION"),
        packages,
    };
    let path = out.join("manifest.json");
    let file = fs::File::create(&path).map_err(|e| Error::io(path.display(), e))?;
    serde_json::to_writer_pretty(BufWriter::new(file), &manifest)
        .map_err(|e| Error::Other(e.to_string()))
}

/// Sequential `Read` over a byte range of a source, in large chunks.
pub struct ExtentReader<'a, S: ?Sized> {
    src: &'a S,
    pos: u64,
    end: u64,
    buf: Vec<u8>,
    buf_pos: usize,
}

impl<'a, S: ReadAt + ?Sized> ExtentReader<'a, S> {
    pub fn new(src: &'a S, offset: u64, len: u64) -> Self {
        Self {
            src,
            pos: offset,
            end: offset + len,
            buf: Vec::new(),
            buf_pos: 0,
        }
    }
}

impl<S: ReadAt + ?Sized> Read for ExtentReader<'_, S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.buf_pos == self.buf.len() {
            if self.pos >= self.end {
                return Ok(0);
            }
            let n = ((self.end - self.pos) as usize).min(CHUNK);
            self.buf.resize(n, 0);
            self.src
                .read_exact_at(self.pos, &mut self.buf)
                .map_err(|e| io::Error::other(e.to_string()))?;
            self.pos += n as u64;
            self.buf_pos = 0;
        }
        let n = out.len().min(self.buf.len() - self.buf_pos);
        out[..n].copy_from_slice(&self.buf[self.buf_pos..self.buf_pos + n]);
        self.buf_pos += n;
        Ok(n)
    }
}

struct HashingWriter<W> {
    inner: W,
    hasher: Sha256,
    written: u64,
}

impl<W: Write> HashingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            written: 0,
        }
    }
    fn finish(self) -> (u64, [u8; 32], W) {
        (self.written, self.hasher.finalize().into(), self.inner)
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
