//! `nx2 text`: the game text (MSBT, and the per-language SARCs of `Mals/`)
//! as JSON next to each input, or one CSV table with a column per language.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};

use nx2_formats::msbt::{self, Message};
use nx2_formats::{sarc, zs};

use crate::fmt::count;
use crate::unpack::collect;

/// The messages of each MSBT in a file, by path inside it.
pub type Texts = Vec<(String, Vec<Message>)>;

fn plain(data: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>> {
    Ok(if zs::is_frame(data) {
        zs::decompress(data)?.into()
    } else {
        data.into()
    })
}

/// A SARC holding MSBTs (and nothing else that matters), as in `Mals/`.
pub fn is_text_archive(data: &[u8]) -> bool {
    sarc::is_sarc(data)
        && sarc::entries(data).is_ok_and(|e| {
            e.iter().any(|x| msbt::is_msbt(x.data))
                && e.iter().all(|x| msbt::is_msbt(x.data) || x.data.is_empty())
        })
}

/// The messages of an MSBT or of a SARC of MSBTs (either may be `.zs`).
pub fn read(name: &str, data: &[u8]) -> Result<Texts> {
    let data = plain(data)?;
    if msbt::is_msbt(&data) {
        let stem = name.strip_suffix(".zs").unwrap_or(name);
        let stem = stem.strip_suffix(".msbt").unwrap_or(stem);
        return Ok(vec![(stem.to_string(), msbt::parse(&data)?)]);
    }
    if !sarc::is_sarc(&data) {
        bail!("not an MSBT or a SARC of MSBTs");
    }
    let mut out = Vec::new();
    for e in sarc::entries(&data)? {
        if msbt::is_msbt(e.data) {
            let path = e.name.strip_suffix(".msbt").unwrap_or(&e.name).to_string();
            out.push((path, msbt::parse(e.data).with_context(|| e.name.clone())?));
        }
    }
    if out.is_empty() {
        bail!("the archive holds no MSBT files");
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// `{"file": {"label": "text", ...}, ...}`, files sorted, labels in
/// message order.
pub fn to_json(texts: &Texts) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap();
    let mut out = String::from("{\n");
    for (i, (file, msgs)) in texts.iter().enumerate() {
        out += &format!("  {}: {{\n", q(file));
        for (j, m) in msgs.iter().enumerate() {
            out += &format!(
                "    {}: {}{}\n",
                q(&m.label),
                q(&m.text),
                if j + 1 < msgs.len() { "," } else { "" }
            );
        }
        out += &format!("  }}{}\n", if i + 1 < texts.len() { "," } else { "" });
    }
    out + "}\n"
}

/// Language of an input: the name up to its first dot (`EUes` from
/// `EUes.Product.110.sarc.zs`).
fn language(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.split('.').next().unwrap_or(&name).to_string()
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn is_input(p: &Path) -> bool {
    let n = p.to_string_lossy().to_ascii_lowercase();
    let n = n.strip_suffix(".zs").unwrap_or(&n);
    n.ends_with(".msbt") || n.ends_with(".sarc")
}

pub fn run(paths: &[PathBuf], csv: Option<&Path>, stdout: bool) -> Result<ExitCode> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_file() {
            files.push(p.clone());
        } else {
            let mut found = Vec::new();
            collect(p, &mut found)?;
            files.extend(found.into_iter().filter(|f| is_input(f)));
        }
    }
    files.sort();
    if files.is_empty() {
        bail!("no .msbt or .sarc files found");
    }
    let mut failed = 0;
    let mut tables: Vec<(String, Texts)> = Vec::new();
    for p in &files {
        let name = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let result = fs::read(p)
            .with_context(|| format!("cannot read {}", p.display()))
            .and_then(|d| read(&name, &d));
        match result {
            Ok(t) => tables.push((language(p), t)),
            Err(e) => {
                // A directory scan also meets SARCs that are not text.
                if paths.iter().any(|x| x == p) {
                    eprintln!("warning: {}: {e:#}", p.display());
                    failed += 1;
                }
                continue;
            }
        }
        if csv.is_some() {
            continue;
        }
        let json = to_json(&tables.last().unwrap().1);
        if stdout {
            std::io::stdout().lock().write_all(json.as_bytes())?;
        } else {
            let base = name.strip_suffix(".zs").unwrap_or(&name);
            let base = base.rsplit_once('.').map_or(base, |b| b.0);
            let dest = p.with_file_name(format!("{base}.json"));
            fs::write(&dest, json).with_context(|| format!("cannot write {}", dest.display()))?;
        }
    }
    if let Some(csv) = csv {
        // Inputs of the same language (base and update archives) share a
        // column; the later file wins.
        let mut langs: Vec<&str> = Vec::new();
        for t in &tables {
            if !langs.contains(&t.0.as_str()) {
                langs.push(&t.0);
            }
        }
        let mut rows: Vec<(String, String)> = Vec::new();
        let mut cells: HashMap<(String, String), Vec<String>> = HashMap::new();
        for (lang, texts) in &tables {
            let col = langs.iter().position(|l| l == lang).unwrap();
            for (file, msgs) in texts {
                for m in msgs {
                    let key = (file.clone(), m.label.clone());
                    let row = cells.entry(key.clone()).or_insert_with(|| {
                        rows.push(key);
                        vec![String::new(); langs.len()]
                    });
                    row[col] = m.text.clone();
                }
            }
        }
        let mut out = String::from("file,label");
        for l in &langs {
            out += ",";
            out += &csv_field(l);
        }
        out += "\n";
        for key in &rows {
            out += &format!("{},{}", csv_field(&key.0), csv_field(&key.1));
            for c in &cells[key] {
                out += ",";
                out += &csv_field(c);
            }
            out += "\n";
        }
        fs::write(csv, out).with_context(|| format!("cannot write {}", csv.display()))?;
        eprintln!(
            "Wrote {} messages in {} languages to {}",
            count(rows.len()),
            langs.len(),
            csv.display()
        );
    } else if !stdout {
        let n: usize = tables
            .iter()
            .map(|t| t.1.iter().map(|f| f.1.len()).sum::<usize>())
            .sum();
        eprintln!(
            "Converted {} files ({} messages)",
            count(tables.len()),
            count(n)
        );
    }
    Ok(if failed > 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_quotes_when_needed() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\"\n"), "\"say \"\"hi\"\"\n\"");
    }

    #[test]
    fn json_keeps_message_order() {
        let m = |l: &str, t: &str| Message {
            label: l.into(),
            index: 0,
            text: t.into(),
            attributes: None,
            style: None,
        };
        let texts = vec![("Ev/A".to_string(), vec![m("z", "Hola \"tú\""), m("a", "2")])];
        let j = to_json(&texts);
        assert!(j.find("\"z\"").unwrap() < j.find("\"a\"").unwrap());
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["Ev/A"]["z"], "Hola \"tú\"");
    }

    #[test]
    fn language_from_name() {
        assert_eq!(language(Path::new("x/EUes.Product.110.sarc.zs")), "EUes");
    }
}
