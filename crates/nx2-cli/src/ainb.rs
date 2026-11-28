//! `nx2 ainb`: AINB graphs to JSON, an indented tree or Graphviz DOT.

use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{bail, Context, Result};
use clap::ValueEnum;
use rayon::prelude::*;
use serde_json::Value;

use nx2_formats::ainb;

use crate::fmt::count;
use crate::unpack::collect;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// Full document as JSON, written to `<file>.json`
    Json,
    /// Graphviz graph, written to `<file>.dot`
    Dot,
    /// Summary and node tree, printed
    Tree,
    /// Summary and the EXB expressions, printed
    Exb,
}

pub struct Options {
    pub format: Format,
    pub stdout: bool,
    pub color: bool,
}

fn is_ainb(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ainb"))
}

fn sibling(p: &Path, ext: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(format!(".{ext}"));
    PathBuf::from(s)
}

fn load(path: &Path) -> Result<Value> {
    let data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(ainb::parse(&data)?)
}

fn summary(path: &Path, doc: &Value) -> String {
    let cat = &doc["category"];
    let category = cat["name_std"]
        .as_str()
        .or(cat["name"].as_str())
        .unwrap_or("?");
    let mut s = format!(
        "{}: version {:#x}, {category}, {} commands, {} elements, {} blackboard entries",
        path.display(),
        doc["version"].as_u64().unwrap_or(0),
        doc["counts"]["commands"],
        doc["counts"]["elements"],
        doc["blackboard"].as_array().map_or(0, Vec::len),
    );
    if let Some(a) = doc["attachments"].as_array().filter(|a| !a.is_empty()) {
        s += &format!(", {} attachments", a.len());
    }
    if let Some(e) = doc["exb"].as_object() {
        s += &format!(
            ", EXB v{} ({} functions, {} instructions)",
            e["version"], e["command_count"], e["instruction_count"]
        );
    }
    s
}

fn print(path: &Path, doc: &Value, opts: &Options) -> String {
    let mut s = summary(path, doc) + "\n";
    match opts.format {
        Format::Tree => {
            s += &ainb::render_tree(doc, 24, opts.color);
            s.push('\n');
        }
        Format::Exb => {
            let commands = doc["exb"]["commands"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            for (i, c) in commands.iter().enumerate() {
                let ast = &c["ast"];
                if ast.is_null() {
                    continue;
                }
                let note = if ast["structured"] == true {
                    ""
                } else {
                    " (unstructured jumps)"
                };
                s += &format!(
                    "function {i}{note}:\n{}\n",
                    ainb::ast_text(&ast["program"], 1)
                );
            }
        }
        _ => unreachable!(),
    }
    s
}

fn render(path: &Path, doc: &Value, format: Format) -> String {
    match format {
        Format::Json => serde_json::to_string_pretty(doc).unwrap() + "\n",
        Format::Dot => {
            let name = doc["filename"]
                .as_str()
                .map_or_else(|| path.display().to_string(), str::to_string);
            ainb::to_dot(doc, &name)
        }
        _ => unreachable!(),
    }
}

pub fn run(paths: &[PathBuf], opts: Options) -> Result<ExitCode> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_file() {
            files.push(p.clone());
        } else {
            let mut found = Vec::new();
            collect(p, &mut found)?;
            files.extend(found.into_iter().filter(|f| is_ainb(f)));
        }
    }
    if files.is_empty() {
        bail!("no .ainb files found");
    }
    files.sort();

    if matches!(opts.format, Format::Tree | Format::Exb) || opts.stdout {
        let mut out = std::io::stdout().lock();
        let mut failed = false;
        for p in &files {
            let text = load(p).map(|doc| match opts.format {
                Format::Tree | Format::Exb => print(p, &doc, &opts),
                f => render(p, &doc, f),
            });
            match text {
                Ok(t) => {
                    if out.write_all(t.as_bytes()).is_err() {
                        break; // closed pipe
                    }
                }
                Err(e) => {
                    eprintln!("warning: {}: {e:#}", p.display());
                    failed = true;
                }
            }
        }
        return Ok(if failed {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        });
    }

    let ext = if opts.format == Format::Dot {
        "dot"
    } else {
        "json"
    };
    let done = AtomicUsize::new(0);
    let failed: Vec<(PathBuf, String)> = files
        .par_iter()
        .filter_map(|p| {
            let result = load(p).and_then(|doc| {
                fs::write(sibling(p, ext), render(p, &doc, opts.format))
                    .context("cannot write output")
            });
            match result {
                Ok(()) => {
                    done.fetch_add(1, Ordering::Relaxed);
                    None
                }
                Err(e) => Some((p.clone(), format!("{e:#}"))),
            }
        })
        .collect();
    eprintln!(
        "Converted {} of {} files",
        count(done.into_inner()),
        count(files.len())
    );
    for (p, e) in failed.iter().take(20) {
        eprintln!("warning: {}: {e}", p.display());
    }
    Ok(if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

pub fn use_color(choice: crate::ColorChoice) -> bool {
    match choice {
        crate::ColorChoice::Always => true,
        crate::ColorChoice::Never => false,
        crate::ColorChoice::Auto => {
            std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
        }
    }
}
