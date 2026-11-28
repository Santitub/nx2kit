//! Game text changed from JSON (`nx2 text` writes it).

use anyhow::{bail, Context, Result};

use nx2_formats::{msbt, sarc};

type Changes = std::collections::BTreeMap<String, String>;

/// `{"label": "text"}` from a JSON object of strings.
fn changes(v: &serde_json::Value, what: &str) -> Result<Changes> {
    let obj = v
        .as_object()
        .with_context(|| format!("{what}: expected an object of label: text"))?;
    obj.iter()
        .map(|(k, t)| {
            let t = t
                .as_str()
                .with_context(|| format!("{what}/{k}: the text must be a string"))?;
            Ok((k.clone(), t.to_string()))
        })
        .collect()
}

/// The game file `original` (plain MSBT, or SARC of MSBTs, named
/// `target`) with the messages of `json` changed. An MSBT takes
/// `{"label": "text"}` or, as `nx2 text` writes it, that object under the
/// file's name; an archive takes `{"path/in/archive": {"label": "text"}}`.
pub fn apply(original: &[u8], target: &str, json: &str) -> Result<Vec<u8>> {
    let v: serde_json::Value = serde_json::from_str(json).context("invalid JSON")?;
    if msbt::is_msbt(original) {
        let inner = match v.as_object() {
            Some(o) if o.len() == 1 && o.values().all(|x| x.is_object()) => {
                o.values().next().unwrap()
            }
            _ => &v,
        };
        return Ok(msbt::rewrite(original, &changes(inner, target)?)?);
    }
    if !sarc::is_sarc(original) {
        bail!("{target}: the game's file is not an MSBT or a SARC of MSBTs");
    }
    let files = v
        .as_object()
        .context("expected an object of file: {label: text}")?;
    let entries = sarc::entries(original)?;
    let mut out: Vec<(String, Vec<u8>)> = Vec::with_capacity(entries.len());
    let mut used = 0;
    for e in &entries {
        let key = e.name.strip_suffix(".msbt").unwrap_or(&e.name);
        let data = match files.get(key) {
            Some(c) if msbt::is_msbt(e.data) => {
                used += 1;
                msbt::rewrite(e.data, &changes(c, key)?).with_context(|| e.name.clone())?
            }
            _ => e.data.to_vec(),
        };
        out.push((e.name.clone(), data));
    }
    if used < files.len() {
        let missing: Vec<&str> = files
            .keys()
            .filter(|k| {
                !entries
                    .iter()
                    .any(|e| e.name.strip_suffix(".msbt").unwrap_or(&e.name) == k.as_str())
            })
            .map(String::as_str)
            .collect();
        bail!("files not in {target}: {}", missing.join(", "));
    }
    let align = crate::alignment(original, &entries);
    let refs: Vec<(&str, &[u8])> = out
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    Ok(sarc::write(&refs, align))
}
