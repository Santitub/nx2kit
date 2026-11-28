use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Context, Result};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::json;

use nx2_core::extract::{self, ExtractOptions, Outcome, PackageFilter, Plan, PlanOptions, Status};
use nx2_core::filter::{Category, Pattern, Selection};
use nx2_core::nup::PackageKind;
use nx2_core::open::{self, Opened, Origin};
use nx2_core::ReadAt;

use crate::fmt::{count, size};
use crate::{Kind, Select};

pub(crate) fn open_inputs(inputs: &[String]) -> Result<Opened> {
    let opened = if !std::io::stderr().is_terminal() {
        open::open(inputs)?
    } else {
        let spinner = ProgressBar::new_spinner().with_message("opening input");
        spinner.enable_steady_tick(std::time::Duration::from_millis(100));
        let opened = open::open(inputs);
        spinner.finish_and_clear();
        opened?
    };
    let bad = opened.nup.unsafe_names();
    if !bad.is_empty() {
        eprintln!(
            "warning: skipping {} entries whose names would leave the output folder: {:?}",
            bad.len(),
            &bad[..bad.len().min(5)]
        );
    }
    crate::zsdic::from_nup(&opened.nup);
    Ok(opened)
}

pub fn info(inputs: &[String], as_json: bool) -> Result<ExitCode> {
    let Opened { nup, origin } = open_inputs(inputs)?;
    if as_json {
        let packages: Vec<_> = nup
            .packages
            .iter()
            .map(|p| {
                let files = nup.walk(p).len();
                json!({
                    "index": p.index,
                    "kind": p.kind,
                    "title_id": p.title_id_hex(),
                    "version": p.version_string(),
                    "standalone_update": p.standalone_update,
                    "files": files,
                    "meta": p.meta,
                })
            })
            .collect();
        let doc = json!({
            "source": origin.to_string(),
            "size": nup.file_size,
            "header_version": nup.header_version,
            "directories": nup.dirs.len(),
            "files": nup.files.len(),
            "packages": packages,
        });
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(ExitCode::SUCCESS);
    }

    let src_len = nup.source().len();
    println!("{:<12} {origin}", "Source");
    println!(
        "{:<12} {} ({} bytes)",
        "Size",
        size(nup.file_size),
        count(nup.file_size as usize)
    );
    if src_len < nup.file_size {
        println!(
            "{:<12} {} of {} readable ({:.1}%)",
            "Available",
            size(src_len),
            size(nup.file_size),
            100.0 * src_len as f64 / nup.file_size as f64
        );
    }
    println!(
        "{:<12} {} files in {} directories",
        "Contents",
        count(nup.files.len()),
        count(nup.dirs.len())
    );
    for p in &nup.packages {
        let entries = nup.walk(p);
        let romfs = entries
            .iter()
            .filter(|e| e.section == nx2_core::nup::Section::Romfs)
            .count();
        println!();
        println!(
            "[{}] {} {}  v{}",
            p.index,
            p.kind.as_str(),
            p.title_id_hex(),
            p.version_string()
        );
        let m = &p.meta;
        let field = |k: &str, v: &str| {
            if !v.is_empty() {
                println!("    {k:<12} {v}");
            }
        };
        field("Title", &m.title);
        field("Publisher", &m.publisher);
        field("Display ver.", &m.display_version);
        field("Dump source", &m.dump_source);
        if !m.localized_titles.is_empty() {
            field("Languages", &m.localized_titles.join(", "));
        }
        println!(
            "    {:<12} {} exefs, {} romfs",
            "Files",
            entries.len() - romfs,
            count(romfs)
        );
        let icon = if m.icon_size > 0 {
            size(m.icon_size as u64)
        } else {
            "none".into()
        };
        println!(
            "    {:<12} NPDM {}, icon {icon}",
            "Metadata",
            size(m.npdm_size as u64)
        );
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn plan_options(select: &Select) -> Result<PlanOptions> {
    let parse = |terms: &[String]| -> Result<Vec<Pattern>> {
        terms
            .iter()
            .filter(|t| !t.trim().is_empty())
            .map(|t| Pattern::parse(t.trim()).map_err(anyhow::Error::msg))
            .collect()
    };
    let selection = Selection {
        include: parse(&select.include)?,
        exclude: parse(&select.exclude)?,
        prefixes: vec![],
    }
    .with_prefixes(&select.dirs);
    Ok(PlanOptions {
        packages: PackageFilter {
            index: select.package,
            kind: select.kind.map(|k| match k {
                Kind::Base => PackageKind::Base,
                Kind::Update => PackageKind::Update,
                Kind::Addon => PackageKind::Addon,
            }),
        },
        selection,
        max_file_size: select.max_file_size.unwrap_or(0),
        max_total_size: select.limit.unwrap_or(0),
        sample: select.sample.unwrap_or(0),
    })
}

fn print_summary(plan: &Plan, sizes: impl Fn(usize) -> u64) {
    let mut by_cat: BTreeMap<Category, (usize, u64)> = BTreeMap::new();
    for job in &plan.jobs {
        let e = by_cat.entry(job.category).or_default();
        e.0 += 1;
        e.1 += sizes(job.file);
    }
    println!("{:<10} {:>9} {:>11}   CONTENT", "CATEGORY", "FILES", "SIZE");
    for cat in Category::ALL {
        if let Some((n, bytes)) = by_cat.get(&cat) {
            println!(
                "{:<10} {:>9} {:>11}   {}",
                cat.name(),
                count(*n),
                size(*bytes),
                cat.description()
            );
        }
    }
    println!(
        "{:<10} {:>9} {:>11}",
        "total",
        count(plan.jobs.len()),
        size(plan.total_size)
    );
}

pub fn ls(inputs: &[String], select: &Select, summary: bool, as_json: bool) -> Result<ExitCode> {
    let Opened { nup, .. } = open_inputs(inputs)?;
    let plan = extract::plan(&nup, &plan_options(select)?);
    let mut out = std::io::stdout().lock();
    if as_json {
        let files: Vec<_> = plan
            .jobs
            .iter()
            .map(|j| {
                let f = &nup.files[j.file];
                json!({
                    "package": j.package,
                    "path": format!("{}/{}", j.section.as_str(), j.path),
                    "size": f.size,
                    "stored_size": f.extent_size,
                    "codec": f.codec,
                    "category": j.category,
                    "sha256": hex(&f.sha256),
                })
            })
            .collect();
        serde_json::to_writer_pretty(&mut out, &files)?;
        writeln!(out)?;
    } else if summary {
        drop(out);
        print_summary(&plan, |i| nup.files[i].size);
    } else {
        for j in &plan.jobs {
            let f = &nup.files[j.file];
            // Ignore broken pipes (e.g. `nx2 ls … | head`).
            if writeln!(
                out,
                "{:>2}  {:>10}  {}/{}",
                j.package,
                size(f.size),
                j.section.as_str(),
                j.path
            )
            .is_err()
            {
                break;
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Directory tree of the selection: files and bytes under each directory,
/// down to `depth` levels (per package).
pub fn tree(inputs: &[String], select: &Select, depth: usize) -> Result<ExitCode> {
    let Opened { nup, .. } = open_inputs(inputs)?;
    let plan = extract::plan(&nup, &plan_options(select)?);
    let mut dirs: BTreeMap<(usize, Vec<String>), (usize, u64)> = BTreeMap::new();
    for j in &plan.jobs {
        let bytes = nup.files[j.file].size;
        let mut parts = vec![j.section.as_str().to_string()];
        parts.extend(j.path.split('/').map(str::to_string));
        parts.pop(); // the file name
        for n in 1..=parts.len().min(depth.max(1)) {
            let e = dirs.entry((j.package, parts[..n].to_vec())).or_default();
            e.0 += 1;
            e.1 += bytes;
        }
    }
    let mut out = std::io::stdout().lock();
    let mut package = None;
    for ((pkg, parts), (n, bytes)) in &dirs {
        if package != Some(*pkg) {
            package = Some(*pkg);
            let p = &nup.packages[*pkg];
            let line = format!(
                "[{pkg}] {} {}  v{}",
                p.kind.as_str(),
                p.title_id_hex(),
                p.version_string()
            );
            if writeln!(out, "{line}").is_err() {
                break;
            }
        }
        let indent = "  ".repeat(parts.len());
        let name = format!("{}/", parts.last().unwrap());
        let files = format!("{} file{}", count(*n), if *n == 1 { "" } else { "s" });
        if writeln!(
            out,
            "{indent}{name:<w$} {files:>14} {:>11}",
            size(*bytes),
            w = 40usize.saturating_sub(indent.len()).max(name.len())
        )
        .is_err()
        {
            break;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct ExtractArgs {
    pub output: PathBuf,
    pub jobs: Option<usize>,
    pub verify: bool,
    pub overwrite: bool,
    pub dry_run: bool,
}

struct Bar(ProgressBar);

impl extract::Progress for Bar {
    fn file_done(&self, outcome: &Outcome, bytes_done: u64) {
        self.0.set_position(bytes_done);
        if !matches!(
            outcome.status,
            Status::Extracted | Status::Verified | Status::Skipped
        ) {
            self.0
                .suspend(|| eprintln!("warning: {}: {}", outcome.path, describe(outcome)));
        }
    }
}

fn describe(o: &Outcome) -> String {
    match o.status {
        Status::HashMismatch => "SHA-256 mismatch".into(),
        Status::Unavailable => "outside the available volumes".into(),
        _ => o.error.clone().unwrap_or_else(|| "failed".into()),
    }
}

pub fn extract(inputs: &[String], select: &Select, args: ExtractArgs) -> Result<ExitCode> {
    let Opened { nup, origin } = open_inputs(inputs)?;
    let plan = extract::plan(&nup, &plan_options(select)?);
    if plan.jobs.is_empty() {
        eprintln!("nothing matches the selection");
        return Ok(ExitCode::SUCCESS);
    }
    if args.dry_run {
        print_summary(&plan, |i| nup.files[i].size);
        let missing = plan
            .jobs
            .iter()
            .filter(|j| !nup.is_available(&nup.files[j.file]))
            .count();
        if missing > 0 {
            println!("\n{missing} file(s) lie outside the available volumes");
        }
        return Ok(ExitCode::SUCCESS);
    }

    let jobs = args.jobs.unwrap_or_else(|| default_jobs(&origin));
    eprintln!(
        "Extracting {} files ({}) to {}",
        count(plan.jobs.len()),
        size(plan.total_size),
        args.output.display()
    );

    let bar = byte_bar(plan.total_size);
    let started = Instant::now();
    let opts = ExtractOptions {
        out_dir: args.output.clone(),
        verify: args.verify,
        overwrite: args.overwrite,
        jobs,
    };
    let (summary, _) =
        extract::run(&nup, &plan, &opts, &Bar(bar.clone())).context("extraction failed")?;
    bar.finish_and_clear();

    let secs = started.elapsed().as_secs_f64();
    let rate = if secs > 0.5 {
        format!(", {}/s", size((summary.bytes as f64 / secs) as u64))
    } else {
        String::new()
    };
    eprintln!(
        "Done in {secs:.1}s: {} extracted ({}{rate}), {} already present, {} failed",
        count(summary.extracted),
        size(summary.bytes),
        count(summary.skipped),
        count(summary.failed)
    );
    eprintln!("Manifest: {}", args.output.join("manifest.json").display());
    Ok(if summary.failed > 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

fn byte_bar(total: u64) -> ProgressBar {
    let bar = ProgressBar::new(total);
    if std::io::stderr().is_terminal() {
        bar.set_style(
            ProgressStyle::with_template(
                "{bar:40} {bytes:>10}/{total_bytes:<10} {binary_bytes_per_sec:>12}  eta {eta}",
            )
            .unwrap()
            .progress_chars("━━─"),
        );
    } else {
        bar.set_draw_target(indicatif::ProgressDrawTarget::hidden());
    }
    bar
}

fn default_jobs(origin: &Origin) -> usize {
    if matches!(origin, Origin::Local(_)) {
        std::thread::available_parallelism().map_or(4, |n| n.get())
    } else {
        8
    }
}

pub fn verify(inputs: &[String], select: &Select, jobs: Option<usize>) -> Result<ExitCode> {
    let Opened { nup, origin } = open_inputs(inputs)?;
    let plan = extract::plan(&nup, &plan_options(select)?);
    if plan.jobs.is_empty() {
        eprintln!("nothing matches the selection");
        return Ok(ExitCode::SUCCESS);
    }
    let jobs = jobs.unwrap_or_else(|| default_jobs(&origin));
    eprintln!(
        "Verifying {} files ({})",
        count(plan.jobs.len()),
        size(plan.total_size)
    );
    let bar = byte_bar(plan.total_size);
    let started = Instant::now();
    let (summary, _) =
        extract::verify(&nup, &plan, jobs, &Bar(bar.clone())).context("verification failed")?;
    bar.finish_and_clear();
    let secs = started.elapsed().as_secs_f64();
    eprintln!(
        "{} of {} files OK ({}) in {secs:.1}s, {}/s",
        count(summary.extracted),
        count(plan.jobs.len()),
        size(summary.bytes),
        size((summary.bytes as f64 / secs.max(1e-3)) as u64)
    );
    Ok(if summary.failed > 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}
