//! NVN2 command programs inside the `grsc` blocks of compiled shaders.
//!
//! The dense part of a `grsc` payload is a chain of programs made of 8-byte
//! records `{u16 op, u16 arg, u32 param}`. Ops fall in four classes:
//!
//! - setups (`0x72xx..0x7Exx`, plus "flag" variants in other groups that
//!   share the low 12 bits of a group-7 setup) prepare a table slot;
//! - commits (`table << 8 | slot`) write it;
//! - markers open and close sublists and programs (`0x7918`, `0x7919`, ...);
//! - padding (`0,0,0` and `0,0,0xFC000`).
//!
//! The op tables come from a census of the OoT, Mario Kart World and Donkey
//! Kong Bananza shader corpora, which leaves no op unresolved in any of them.
//! Names describe the structural role and the evidence for it; they are not
//! official.

mod tables;

use std::collections::{BTreeMap, HashMap};

use serde_json::{json, Value};

use tables::{COMMIT_OPS, FLAG_SETUPS, MARKERS, MARKER_VARIANTS, SETUP_OPS, TABLE_NAMES};

fn find<K: Ord + Copy, V>(table: &[(K, V)], key: K) -> Option<&V> {
    table
        .binary_search_by(|e| e.0.cmp(&key))
        .ok()
        .map(|i| &table[i].1)
}

fn setup(op: u16) -> Option<&'static str> {
    SETUP_OPS
        .binary_search_by(|e| e.0.cmp(&op))
        .ok()
        .map(|i| SETUP_OPS[i].1)
}

fn marker(op: u16) -> Option<&'static str> {
    find(&MARKERS, op).copied()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    Padding,
    Marker,
    Setup,
    Commit,
    /// Commit to a table the census does not know.
    Unknown,
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Class::Padding => "padding",
            Class::Marker => "marker",
            Class::Setup => "setup",
            Class::Commit => "commit",
            Class::Unknown => "unknown",
        }
    }
}

/// Classifies one record and names it. Never fails: ops outside the
/// tables are commits to an unknown table.
pub fn classify(op: u16, arg: u16, param: u32) -> (Class, String) {
    if op == 0 && arg == 0 && (param == 0 || param == 0xFC000) {
        let name = if param == 0 {
            "zero padding"
        } else {
            "terminating padding"
        };
        return (Class::Padding, name.into());
    }
    if let Some(m) = marker(op) {
        return (Class::Marker, m.into());
    }
    if let Some(&base) = find(&MARKER_VARIANTS, op) {
        return (
            Class::Marker,
            format!(
                "{} · group {} variant",
                marker(base).unwrap_or("?"),
                op >> 12
            ),
        );
    }
    let commit_fix = find(&COMMIT_OPS, op);
    if commit_fix.is_none() {
        if let Some(s) = setup(op) {
            return (Class::Setup, s.into());
        }
        if let Some(&base) = find(&FLAG_SETUPS, op) {
            return (
                Class::Setup,
                format!("{} · flag variant 0x{op:04X}", setup(base).unwrap_or("?")),
            );
        }
    }
    let (table, slot) = ((op >> 8) as u8, op & 0xFF);
    let Some(name) = find(&TABLE_NAMES, table) else {
        return (
            Class::Unknown,
            format!("commit to unknown table 0x{table:02X} slot 0x{slot:02X}"),
        );
    };
    let slot = if op == 0 {
        format!("0x{arg:02X} (in the arg)")
    } else {
        format!("0x{slot:02X}")
    };
    let short = name.split(" (").next().unwrap_or(name).to_lowercase();
    let mut s = format!("commit table 0x{table:02X} slot {slot} — {short}");
    if let Some(fix) = commit_fix {
        s += &format!(" · {fix}");
    }
    (Class::Commit, s)
}

fn u16_at(d: &[u8], o: usize) -> u16 {
    d.get(o..o + 2)
        .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}
fn u32_at(d: &[u8], o: usize) -> u32 {
    d.get(o..o + 4)
        .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}
fn u64_at(d: &[u8], o: usize) -> u64 {
    d.get(o..o + 8)
        .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()))
}
fn record(d: &[u8], o: usize) -> (u16, u16, u32) {
    (u16_at(d, o), u16_at(d, o + 2), u32_at(d, o + 4))
}

/// Commits (`0x0000..=0xFFEF`), setups (`0x7200..=0x7EFF`) and the END
/// marker `0xFFFF`.
fn plausible_op(op: u16) -> bool {
    op <= 0xFFEF || (0x7200..=0x7EFF).contains(&op) || op == 0xFFFF
}

/// Program offsets referenced by the directory at the start of the
/// payload: each entry points to three references (resource table and two
/// record programs).
fn program_refs(d: &[u8]) -> Vec<usize> {
    let count = if d.len() >= 0x10 {
        u32_at(d, 0xC) as usize
    } else {
        0
    };
    let mut refs = Vec::new();
    let mut off = 0x60;
    for _ in 0..count {
        if off + 0x40 > d.len() {
            break;
        }
        let t = u64_at(d, off) as usize;
        if !(0 < t && t < d.len()) {
            break;
        }
        for delta in [0x38, 0x70] {
            let p = t + delta;
            if p + 0x18 > d.len() {
                continue;
            }
            let (size, target) = (u64_at(d, p), u64_at(d, p + 8) as usize);
            let kind = u32_at(d, p + 0x10);
            if kind != 0 && size != 0 && target != 0 && target + 8 <= d.len() && target % 8 == 0 {
                refs.push(target);
            }
        }
        off += 0x40;
    }
    refs
}

/// A program starts with 16 zero bytes followed by a plausible record.
fn program_start(d: &[u8], off: usize) -> bool {
    if off + 0x18 > d.len() || d[off..off + 0x10].iter().any(|&b| b != 0) {
        return false;
    }
    let op = u16_at(d, off + 0x10);
    op != 0 && plausible_op(op)
}

/// The triplet `(A,0,C) (B,0,C) (C,0,0)` that separates programs.
fn boundary(d: &[u8], off: usize) -> bool {
    if off + 0x18 > d.len() {
        return false;
    }
    let (a1, g1, p1) = record(d, off);
    let (a2, g2, p2) = record(d, off + 8);
    let (a3, g3, p3) = record(d, off + 0x10);
    let (a1, a2, a3) = (u32::from(a1), u32::from(a2), u32::from(a3));
    g1 == 0
        && g2 == 0
        && g3 == 0
        && p3 == 0
        && p1 == p2
        && p2 == a3
        && a1 < a2
        && a2 < a3
        && [0x660, 0x670, 0x650, 0x680].contains(&(a2 - a1))
        && [0x630, 0x640, 0x620, 0x610].contains(&(a3 - a2))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Program {
    pub start: usize,
    pub end: usize,
    /// The records counted by the census: after the 16 zero bytes, up to
    /// the `0xFFFF` that opens the closing chain.
    pub body: (usize, usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gap {
    /// Zeros only.
    Pad,
    /// Boundary triplets between programs.
    Boundary,
    /// Anything else (loose metadata).
    Blob,
}

impl Gap {
    pub fn as_str(self) -> &'static str {
        match self {
            Gap::Pad => "pad",
            Gap::Boundary => "boundary",
            Gap::Blob => "blob",
        }
    }
}

/// Walks the program chain of a `grsc` payload. A program is
/// `[16 zero bytes][records][0xFFFF ..][0x7918 0 0][0 0 0xFC000]` followed by
/// a burst of `0x7918` and terminating padding; whatever lies between
/// programs is reported as a gap. Empty when the directory references no
/// program.
pub fn walk(d: &[u8]) -> (Vec<Program>, Vec<(usize, usize, Gap)>) {
    let Some(first) = program_refs(d)
        .into_iter()
        .filter(|&o| program_start(d, o))
        .min()
    else {
        return (Vec::new(), Vec::new());
    };
    let n = d.len();
    let (mut programs, mut gaps) = (Vec::new(), Vec::new());
    let mut pos = first;
    while pos + 8 <= n {
        if program_start(d, pos) {
            let mut i = pos + 0x10;
            let body_end = loop {
                if i + 8 > n {
                    break None;
                }
                if u16_at(d, i) == 0xFFFF && i + 10 <= n && u16_at(d, i + 8) == 0x7918 {
                    break Some(i);
                }
                i += 8;
            };
            let Some(body_end) = body_end else {
                programs.push(Program {
                    start: pos,
                    end: n,
                    body: (pos + 0x10, n),
                });
                break;
            };
            let mut j = body_end + 8;
            while j + 8 <= n {
                let (op, a, p) = record(d, j);
                if (op == 0x7918 && (p == 0 || p == 0xFC000)) || (op, a, p) == (0, 0, 0xFC000) {
                    j += 8;
                } else {
                    break;
                }
            }
            programs.push(Program {
                start: pos,
                end: j,
                body: (pos + 0x10, body_end),
            });
            pos = j;
        } else {
            let mut k = pos;
            while k + 0x18 <= n && !program_start(d, k) {
                k += 8;
            }
            let zero = |x: usize| d[x..(x + 8).min(n)].iter().all(|&b| b == 0);
            let kind = if (pos..k).step_by(8).all(zero) {
                Gap::Pad
            } else if (pos..k.saturating_sub(0x17))
                .step_by(8)
                .all(|x| boundary(d, x) || zero(x))
            {
                Gap::Boundary
            } else {
                Gap::Blob
            };
            gaps.push((pos, k, kind));
            if k == pos {
                break;
            }
            pos = k;
        }
    }
    (programs, gaps)
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Census of one `grsc` payload: programs, the records of their bodies,
/// coverage of the op tables, the most frequent ops and the setups and
/// tables the census does not know (the candidates for extending it with a
/// new game).
pub fn census(payload: &[u8]) -> Value {
    let (programs, gaps) = walk(payload);
    let mut gap_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, _, g) in &gaps {
        *gap_counts.entry(g.as_str()).or_default() += 1;
    }
    let mut ops: HashMap<u16, (usize, usize)> = HashMap::new(); // op -> (count, first seen)
    let mut classes: BTreeMap<Class, usize> = BTreeMap::new();
    let mut names: HashMap<u16, String> = HashMap::new();
    let mut total = 0;
    for p in &programs {
        for off in (p.body.0..p.body.1).step_by(8) {
            let (op, a, prm) = record(payload, off);
            let (class, name) = classify(op, a, prm);
            let seen = ops.len();
            ops.entry(op).or_insert((0, seen)).0 += 1;
            *classes.entry(class).or_default() += 1;
            names.entry(op).or_insert(name);
            total += 1;
        }
    }
    let unknown = classes.get(&Class::Unknown).copied().unwrap_or(0);
    let mut top: Vec<(u16, usize, usize)> = ops
        .iter()
        .map(|(&op, &(n, first))| (op, n, first))
        .collect();
    top.sort_by_key(|&(_, n, first)| (std::cmp::Reverse(n), first));
    let setups: Vec<String> = {
        let mut v: Vec<u16> = ops
            .keys()
            .copied()
            .filter(|&op| {
                (0x7200..=0x7EFF).contains(&op)
                    && marker(op).is_none()
                    && setup(op).is_none()
                    && find(&COMMIT_OPS, op).is_none()
            })
            .collect();
        v.sort();
        v.iter().map(|x| format!("{x:#x}")).collect()
    };
    let tables: Vec<String> = {
        let mut v: Vec<u16> = ops
            .keys()
            .copied()
            .filter(|&op| {
                !(0x7200..=0x7EFF).contains(&op)
                    && op != 0
                    && op != 0xFFFF
                    && find(&FLAG_SETUPS, op).is_none()
                    && find(&MARKER_VARIANTS, op).is_none()
                    && find(&COMMIT_OPS, op).is_none()
                    && find(&TABLE_NAMES, (op >> 8) as u8).is_none()
            })
            .map(|op| op >> 8)
            .collect();
        v.sort();
        v.dedup();
        v.iter().map(|x| format!("{x:#x}")).collect()
    };
    json!({
        "records_zone": programs.first().map(|f| json!({"start": f.start, "end": programs.last().unwrap().end})),
        "programs": programs.len(),
        "commands": total,
        "gaps": gap_counts,
        "coverage": if total > 0 { round2(100.0 * (total - unknown) as f64 / total as f64) } else { 0.0 },
        "distinct_ops": ops.len(),
        "classes": classes.iter().map(|(c, n)| (c.as_str(), *n)).collect::<BTreeMap<_, _>>(),
        "top_ops": top.iter().take(10).map(|&(op, n, _)| json!([format!("{op:#x}"), n, names[&op]])).collect::<Vec<_>>(),
        "unknown": {"setups": setups, "tables": tables},
    })
}

/// [`census`] as indented text lines.
pub fn census_text(c: &Value, indent: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let Some(zone) = c["records_zone"].as_object() else {
        lines.push(format!(
            "{indent}no record zone (the directory references no program)"
        ));
        return lines;
    };
    let classes: Vec<String> = c["classes"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| format!("{k} {v}"))
        .collect();
    lines.push(format!(
        "{indent}records 0x{:X}-0x{:X}: {} programs, {} commands, {} distinct ops, {}% known ({})",
        zone["start"].as_u64().unwrap_or(0),
        zone["end"].as_u64().unwrap_or(0),
        c["programs"],
        c["commands"],
        c["distinct_ops"],
        c["coverage"],
        classes.join(", ")
    ));
    for t in c["top_ops"].as_array().into_iter().flatten() {
        let op = u16::from_str_radix(t[0].as_str().unwrap_or("0x0").trim_start_matches("0x"), 16)
            .unwrap_or(0);
        lines.push(format!(
            "{indent}  0x{op:04X} {:>8}  {}",
            t[1],
            t[2].as_str().unwrap_or("")
        ));
    }
    let (s, t) = (&c["unknown"]["setups"], &c["unknown"]["tables"]);
    let (ns, nt) = (
        s.as_array().map_or(0, Vec::len),
        t.as_array().map_or(0, Vec::len),
    );
    if ns + nt > 0 {
        lines.push(format!(
            "{indent}unknown to the census: {ns} setups {s}, {nt} tables {t}"
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted() {
        assert!(SETUP_OPS.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(MARKERS.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(TABLE_NAMES.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(FLAG_SETUPS.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(MARKER_VARIANTS.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn classes() {
        assert_eq!(classify(0, 0, 0xFC000).0, Class::Padding);
        assert_eq!(classify(0x7918, 0, 0).0, Class::Marker);
        assert_eq!(classify(0x7570, 0, 0).0, Class::Commit); // re-audited
        assert_eq!(classify(0x8202, 0, 0).0, Class::Setup); // flag variant
    }
}
