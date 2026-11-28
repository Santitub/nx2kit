//! BYML (binary YAML): `.byml`, `.bgyml`, `.byaml` and friends.
//!
//! Header: magic `BY` (big endian) or `YB` (little endian), `u16 version`,
//! offsets of the hash-key table, the string table and the root node.
//! References: zeldamods.org/wiki/BYML, oead `src/byml.cpp`.
//!
//! Version 7 adds dictionaries keyed by hashes: `0x20` entries are
//! `{u32 hash, u32 value}`, `0x21` entries `{u64 hash, u32 value}`, both
//! sorted by hash and followed by one type byte per entry. `0xA2` file
//! data is `u32 size, u32 alignment` with the bytes aligned to it.
//!
//! YAML uses oead's tags for the types plain YAML cannot tell apart:
//! `!u` (u32), `!l` (i64), `!ul` (u64), `!f64` (double), `!!binary`,
//! `!file <alignment> <base64>`, and `!h32` / `!h64` on hash
//! dictionaries (hexadecimal keys). [`from_yaml`] reads it back and
//! [`write`] builds the binary.

use std::cell::Cell;
use std::fmt::Write as _;

mod write;
mod yaml;

pub use write::write;
pub use yaml::from_yaml;

use crate::bytes::{Endian, Reader};
use crate::error::{Error, Result};

const ARRAY: u8 = 0xC0;
const HASH: u8 = 0xC1;
const STRING_TABLE: u8 = 0xC2;
const PATH_TABLE: u8 = 0xC3;
const HASH32: u8 = 0x20;
const HASH64: u8 = 0x21;
const STRING: u8 = 0xA0;
const BINARY: u8 = 0xA1;
const FILE: u8 = 0xA2;
const BOOL: u8 = 0xD0;
const INT: u8 = 0xD1;
const FLOAT: u8 = 0xD2;
const UINT: u8 = 0xD3;
const INT64: u8 = 0xD4;
const UINT64: u8 = 0xD5;
const DOUBLE: u8 = 0xD6;
const NULL: u8 = 0xFF;

const MAX_DEPTH: usize = 256;

/// What a document may expand to, in values plus copied bytes / 32, beyond
/// twice its size: shared subtrees (the game's writer merges equal ones) are
/// copied each time they are referenced, so a small file can point at the
/// same node over and over. The game's own files stay under half a value
/// per byte.
const BUDGET_BASE: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// 32-bit signed (`0xD1`).
    Int(i64),
    /// 32-bit unsigned (`0xD3`).
    UInt(u64),
    Int64(i64),
    UInt64(u64),
    Float(f32),
    Double(f64),
    String(String),
    Binary(Vec<u8>),
    /// File data (`0xA2`) and its alignment.
    File(Vec<u8>, u32),
    Array(Vec<Value>),
    /// Keys keep the file order.
    Map(Vec<(String, Value)>),
    /// Dictionary keyed by 32-bit hashes (`0x20`).
    Hash32(Vec<(u32, Value)>),
    /// Dictionary keyed by 64-bit hashes (`0x21`).
    Hash64(Vec<(u64, Value)>),
}

#[derive(Debug)]
pub struct Document {
    pub version: u16,
    pub endian: Endian,
    pub keys: Vec<String>,
    pub strings: Vec<String>,
    pub root: Value,
}

pub fn is_byml(data: &[u8]) -> bool {
    data.len() >= 0x10 && (data.starts_with(b"BY") || data.starts_with(b"YB"))
}

pub fn parse(data: &[u8]) -> Result<Document> {
    if data.len() < 0x10 {
        return Err(Error::Format("BYML: file too short"));
    }
    let endian = match &data[..2] {
        b"BY" => Endian::Big,
        b"YB" => Endian::Little,
        _ => return Err(Error::Format("not a BYML file")),
    };
    let r = Reader::new(data, endian);
    let version = r.u16(2)?;
    if !(1..=9).contains(&version) {
        return Err(Error::Invalid(format!(
            "BYML version {version} is out of range"
        )));
    }
    let key_table = r.u32(4)? as usize;
    let string_table = r.u32(8)? as usize;
    let root_offset = r.u32(12)? as usize;

    let mut p = Parser {
        budget: Cell::new(BUDGET_BASE + 2 * data.len()),
        r,
        keys: Vec::new(),
        strings: Vec::new(),
    };
    if key_table != 0 {
        p.keys = p.string_table(key_table)?;
    }
    if string_table != 0 {
        p.strings = p.string_table(string_table)?;
    }
    let root = if root_offset == 0 {
        Value::Null
    } else {
        p.container(root_offset, 0)?
    };
    Ok(Document {
        version,
        endian,
        keys: p.keys,
        strings: p.strings,
        root,
    })
}

struct Parser<'a> {
    /// Values (and copied bytes / 32) still allowed.
    budget: Cell<usize>,
    r: Reader<'a>,
    keys: Vec<String>,
    strings: Vec<String>,
}

impl Parser<'_> {
    fn spend(&self, n: usize) -> Result<()> {
        let left = self.budget.get().checked_sub(n).ok_or(Error::Format(
            "BYML: expands too much (nodes referenced over and over)",
        ))?;
        self.budget.set(left);
        Ok(())
    }

    fn u24(&self, off: usize) -> Result<usize> {
        let b = self.r.bytes(off, 3)?;
        Ok(match self.r.endian {
            Endian::Little => b[0] as usize | (b[1] as usize) << 8 | (b[2] as usize) << 16,
            Endian::Big => (b[0] as usize) << 16 | (b[1] as usize) << 8 | b[2] as usize,
        })
    }

    fn string_table(&self, off: usize) -> Result<Vec<String>> {
        if self.r.u8(off)? != STRING_TABLE {
            return Err(Error::Invalid(format!("BYML: no string table at {off:#x}")));
        }
        let count = self.u24(off + 1)?;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let start = off + self.r.u32(off + 4 + 4 * i)? as usize;
            let end = off + self.r.u32(off + 8 + 4 * i)? as usize;
            let raw = self.r.bytes(start, end.saturating_sub(start))?;
            let raw = raw.split(|&b| b == 0).next().unwrap_or_default();
            out.push(String::from_utf8_lossy(raw).into_owned());
        }
        Ok(out)
    }

    fn container(&self, off: usize, depth: usize) -> Result<Value> {
        if depth > MAX_DEPTH {
            return Err(Error::Format("BYML: nesting too deep"));
        }
        self.spend(1)?;
        let kind = self.r.u8(off)?;
        let count = self.u24(off + 1)?;
        match kind {
            ARRAY => {
                let types = self.r.bytes(off + 4, count)?;
                let values = off + 4 + count.div_ceil(4) * 4;
                (0..count)
                    .map(|i| self.child(types[i], self.r.u32(values + 4 * i)?, depth))
                    .collect::<Result<_>>()
                    .map(Value::Array)
            }
            HASH => {
                let mut map = Vec::new();
                for i in 0..count {
                    let e = off + 4 + 8 * i;
                    let key_index = self.u24(e)?;
                    let kind = self.r.u8(e + 3)?;
                    let raw = self.r.u32(e + 4)?;
                    let key = self
                        .keys
                        .get(key_index)
                        .cloned()
                        .unwrap_or_else(|| format!("<key {key_index}>"));
                    self.spend(key.len() / 32)?;
                    map.push((key, self.child(kind, raw, depth)?));
                }
                Ok(Value::Map(map))
            }
            HASH32 | HASH64 => self.hash32(kind, off, count, depth),
            PATH_TABLE => Err(Error::Unsupported("BYML path tables (0xC3)".into())),
            other => Err(Error::Invalid(format!(
                "BYML: invalid container {other:#04x} at {off:#x}"
            ))),
        }
    }

    /// Dictionaries keyed by 32-bit (`0x20`) or 64-bit (`0x21`) hashes.
    fn hash32(&self, kind: u8, off: usize, count: usize, depth: usize) -> Result<Value> {
        let entry_size = if kind == HASH64 { 12 } else { 8 };
        let types = off + 4 + entry_size * count;
        let mut h32 = Vec::new();
        let mut h64 = Vec::new();
        for i in 0..count {
            let e = off + 4 + entry_size * i;
            let t = self.r.u8(types + i)?;
            let value = self.child(t, self.r.u32(e + entry_size - 4)?, depth)?;
            if kind == HASH32 {
                h32.push((self.r.u32(e)?, value));
            } else {
                h64.push((self.r.u64(e)?, value));
            }
        }
        Ok(if kind == HASH32 {
            Value::Hash32(h32)
        } else {
            Value::Hash64(h64)
        })
    }

    fn child(&self, kind: u8, raw: u32, depth: usize) -> Result<Value> {
        match kind {
            ARRAY | HASH | HASH32 | HASH64 => self.container(raw as usize, depth + 1),
            _ => self.scalar(kind, raw),
        }
    }

    fn scalar(&self, kind: u8, raw: u32) -> Result<Value> {
        let off = raw as usize;
        self.spend(1)?;
        let v = match kind {
            STRING => Value::String(
                self.strings
                    .get(off)
                    .cloned()
                    .unwrap_or_else(|| format!("<string {raw}>")),
            ),
            BOOL => Value::Bool(raw != 0),
            INT => Value::Int(raw as i32 as i64),
            FLOAT => Value::Float(f32::from_bits(raw)),
            UINT => Value::UInt(raw.into()),
            NULL => Value::Null,
            BINARY => {
                let len = self.r.u32(off)? as usize;
                Value::Binary(self.r.bytes(off + 4, len)?.to_vec())
            }
            FILE => {
                let len = self.r.u32(off)? as usize;
                let align = self.r.u32(off + 4)?;
                Value::File(self.r.bytes(off + 8, len)?.to_vec(), align)
            }
            INT64 => Value::Int64(self.r.u64(off)? as i64),
            UINT64 => Value::UInt64(self.r.u64(off)?),
            DOUBLE => Value::Double(f64::from_bits(self.r.u64(off)?)),
            other => {
                return Err(Error::Invalid(format!(
                    "BYML: unknown node type {other:#04x}"
                )))
            }
        };
        self.spend(match &v {
            Value::String(x) => x.len() / 32,
            Value::Binary(x) | Value::File(x, _) => x.len() / 32,
            _ => 0,
        })?;
        Ok(v)
    }
}

// ---------------------------------------------------------------- YAML ----

/// Renders a document as YAML, with a one-line comment header.
pub fn to_yaml(doc: &Document) -> String {
    let order = if doc.endian == Endian::Big {
        "big"
    } else {
        "little"
    };
    let mut out = format!(
        "# BYML v{} ({order} endian), {} strings, {} keys\n",
        doc.version,
        doc.strings.len(),
        doc.keys.len()
    );
    match &doc.root {
        Value::Array(a) if !a.is_empty() => seq(&mut out, a, 0),
        Value::Map(m) if !m.is_empty() => map(&mut out, m, 0),
        Value::Hash32(_) | Value::Hash64(_) if !is_empty(&doc.root) => {
            out.push_str(tag(&doc.root));
            out.push('\n');
            map(&mut out, &hash_entries(&doc.root), 0);
        }
        v => {
            out.push_str(&inline(v));
            out.push('\n');
        }
    }
    out
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.is_empty(),
        Value::Map(m) => m.is_empty(),
        Value::Hash32(m) => m.is_empty(),
        Value::Hash64(m) => m.is_empty(),
        _ => false,
    }
}

fn tag(v: &Value) -> &'static str {
    match v {
        Value::Hash32(_) => "!h32",
        Value::Hash64(_) => "!h64",
        _ => "",
    }
}

/// Entries of a hash dictionary with hexadecimal keys.
fn hash_entries(v: &Value) -> Vec<(String, Value)> {
    match v {
        Value::Hash32(m) => m
            .iter()
            .map(|(h, v)| (format!("{h:08X}"), v.clone()))
            .collect(),
        Value::Hash64(m) => m
            .iter()
            .map(|(h, v)| (format!("{h:016X}"), v.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

fn indent(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push_str("  ");
    }
}

fn map(out: &mut String, m: &[(String, Value)], level: usize) {
    for (k, v) in m {
        indent(out, level);
        out.push_str(&string(k));
        out.push(':');
        block(out, v, level + 1);
    }
}

fn seq(out: &mut String, a: &[Value], level: usize) {
    for v in a {
        indent(out, level);
        out.push('-');
        match v {
            // Compact nested collections: "- key: value" / "- - item".
            Value::Map(m) if !m.is_empty() => {
                out.push(' ');
                let mut nested = String::new();
                map(&mut nested, m, level + 1);
                out.push_str(nested.trim_start());
            }
            Value::Array(a) if !a.is_empty() => {
                out.push(' ');
                let mut nested = String::new();
                seq(&mut nested, a, level + 1);
                out.push_str(nested.trim_start());
            }
            Value::Hash32(_) | Value::Hash64(_) if !is_empty(v) => {
                out.push(' ');
                out.push_str(tag(v));
                out.push('\n');
                map(out, &hash_entries(v), level + 1);
            }
            v => {
                out.push(' ');
                out.push_str(&inline(v));
                out.push('\n');
            }
        }
    }
}

fn block(out: &mut String, v: &Value, level: usize) {
    match v {
        Value::Map(m) if !m.is_empty() => {
            out.push('\n');
            map(out, m, level);
        }
        Value::Array(a) if !a.is_empty() => {
            out.push('\n');
            seq(out, a, level);
        }
        Value::Hash32(_) | Value::Hash64(_) if !is_empty(v) => {
            out.push(' ');
            out.push_str(tag(v));
            out.push('\n');
            map(out, &hash_entries(v), level);
        }
        v => {
            out.push(' ');
            out.push_str(&inline(v));
            out.push('\n');
        }
    }
}

fn inline(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::UInt(u) => format!("!u {u}"),
        Value::Int64(i) => format!("!l {i}"),
        Value::UInt64(u) => format!("!ul {u}"),
        Value::Float(f) => float(f64::from(*f), f.to_string()),
        Value::Double(d) => format!("!f64 {}", float(*d, d.to_string())),
        Value::String(s) => string(s),
        Value::Binary(b) => format!("!!binary {}", base64(b)),
        Value::File(b, align) => format!("!file {align} {}", base64(b)),
        Value::Array(_) => "[]".into(),
        Value::Map(_) => "{}".into(),
        Value::Hash32(_) => "!h32 {}".into(),
        Value::Hash64(_) => "!h64 {}".into(),
    }
}

fn float(v: f64, shortest: String) -> String {
    if v.is_nan() {
        ".nan".into()
    } else if v.is_infinite() {
        if v > 0.0 {
            ".inf".into()
        } else {
            "-.inf".into()
        }
    } else if shortest.contains(['.', 'e', 'E']) {
        shortest
    } else {
        format!("{shortest}.0")
    }
}

/// Plain scalar when unambiguous, double-quoted otherwise.
pub(crate) fn string(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || "_./-$()+".contains(c))
        && !s.starts_with(['-', '.', '$'])
        && !s.chars().next().unwrap().is_ascii_digit()
        && !matches!(
            s.to_ascii_lowercase().as_str(),
            "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "y" | "n"
        );
    if plain {
        return s.to_string();
    }
    let mut q = String::with_capacity(s.len() + 2);
    q.push('"');
    for c in s.chars() {
        match c {
            '"' => q.push_str("\\\""),
            '\\' => q.push_str("\\\\"),
            '\n' => q.push_str("\\n"),
            '\t' => q.push_str("\\t"),
            '\r' => q.push_str("\\r"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(q, "\\x{:02x}", c as u32);
            }
            c => q.push(c),
        }
    }
    q.push('"');
    q
}

pub(crate) fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// YAML nested far deeper than any BYML is refused, not recursed
    /// into until the stack overflows: flow (one line) and block style.
    #[test]
    fn deep_yaml_is_refused() {
        let n = 100_000;
        let flow = format!("root: {}{}\n", "[".repeat(n), "]".repeat(n));
        let e = from_yaml(&flow).unwrap_err().to_string();
        assert!(e.contains("nesting too deep"), "{e}");
        let block: String = (0..1000).map(|i| format!("{}-\n", " ".repeat(i))).collect();
        let e = from_yaml(&block).unwrap_err().to_string();
        assert!(e.contains("nesting too deep"), "{e}");
        let ok: String = (0..100)
            .map(|i| format!("{}k{i}:\n", " ".repeat(i)))
            .collect();
        assert!(from_yaml(&(ok + &" ".repeat(100) + "v: 1\n")).is_ok());
    }

    /// Arrays of two values that both point at the next array, 30 levels
    /// deep: 2^30 nodes from 500 bytes unless the budget stops it.
    #[test]
    fn shared_subtrees_do_not_explode() {
        let mut d = vec![b'Y', b'B', 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 16, 0, 0, 0];
        for i in 0..30u32 {
            let next = 16 + (i + 1) * 16;
            d.extend_from_slice(&[ARRAY, 2, 0, 0, ARRAY, ARRAY, 0, 0]);
            d.extend_from_slice(&next.to_le_bytes());
            d.extend_from_slice(&next.to_le_bytes());
        }
        d.extend_from_slice(&[ARRAY, 0, 0, 0]);
        let e = parse(&d).unwrap_err().to_string();
        assert!(e.contains("expands too much"), "{e}");
    }

    /// Little-endian v7 document: {"Name": "Link", "Hp": 3, "Pos": [1.5, -2]}.
    fn sample() -> Vec<u8> {
        fn table(items: &[&str]) -> Vec<u8> {
            let mut v = vec![STRING_TABLE];
            v.extend_from_slice(&(items.len() as u32).to_le_bytes()[..3]);
            let mut body = Vec::new();
            let base = 4 + 4 * (items.len() + 1);
            let mut offs = Vec::new();
            for s in items {
                offs.push((base + body.len()) as u32);
                body.extend_from_slice(s.as_bytes());
                body.push(0);
            }
            offs.push((base + body.len()) as u32);
            for o in offs {
                v.extend_from_slice(&o.to_le_bytes());
            }
            v.extend_from_slice(&body);
            while v.len() % 4 != 0 {
                v.push(0);
            }
            v
        }
        let keys = table(&["Hp", "Name", "Pos"]);
        let strings = table(&["Link"]);
        let key_off = 0x10;
        let str_off = key_off + keys.len();
        let root_off = str_off + strings.len();
        let array_off = root_off + 4 + 3 * 8;
        let mut v = b"YB".to_vec();
        v.extend_from_slice(&7u16.to_le_bytes());
        for o in [key_off, str_off, root_off] {
            v.extend_from_slice(&(o as u32).to_le_bytes());
        }
        v.extend_from_slice(&keys);
        v.extend_from_slice(&strings);
        v.push(HASH);
        v.extend_from_slice(&3u32.to_le_bytes()[..3]);
        for (key, kind, raw) in [
            (1u32, STRING, 0u32),
            (0, INT, 3),
            (2, ARRAY, array_off as u32),
        ] {
            v.extend_from_slice(&key.to_le_bytes()[..3]);
            v.push(kind);
            v.extend_from_slice(&raw.to_le_bytes());
        }
        v.push(ARRAY);
        v.extend_from_slice(&2u32.to_le_bytes()[..3]);
        v.extend_from_slice(&[FLOAT, INT, 0, 0]);
        v.extend_from_slice(&1.5f32.to_bits().to_le_bytes());
        v.extend_from_slice(&(-2i32).to_le_bytes());
        v
    }

    #[test]
    fn parses_and_renders() {
        let doc = parse(&sample()).unwrap();
        let yaml = to_yaml(&doc);
        assert_eq!(
            yaml,
            "# BYML v7 (little endian), 1 strings, 3 keys\nName: Link\nHp: 3\nPos:\n  - 1.5\n  - -2\n"
        );
    }

    #[test]
    fn quotes_ambiguous_strings() {
        assert_eq!(string("yes"), "\"yes\"");
        assert_eq!(string("12ab"), "\"12ab\"");
        assert_eq!(string("Actor/Link.bgyml"), "Actor/Link.bgyml");
        assert_eq!(string("a: b"), "\"a: b\"");
    }

    #[test]
    fn encodes_base64() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }

    fn every_type() -> Document {
        use Value::*;
        Document {
            version: 7,
            endian: Endian::Little,
            keys: Vec::new(),
            strings: Vec::new(),
            root: Map(vec![
                ("null".into(), Null),
                ("bool".into(), Bool(true)),
                ("int".into(), Int(-5)),
                ("uint".into(), UInt(4_000_000_000)),
                ("i64".into(), Int64(-1 << 40)),
                ("u64".into(), UInt64(u64::MAX)),
                ("f32".into(), Float(0.1)),
                ("f64".into(), Double(-2.5e300)),
                (
                    "str".into(),
                    String("it's \"quoted\": # not a comment".into()),
                ),
                ("bin".into(), Binary(vec![0, 1, 2, 255])),
                ("file".into(), File(vec![9; 20], 0x1000)),
                (
                    "arr".into(),
                    Array(vec![Array(vec![]), Map(vec![]), Int(1)]),
                ),
                (
                    "h32".into(),
                    Hash32(vec![(0xDEAD_BEEF, Bool(false)), (1, String("x".into()))]),
                ),
                (
                    "h64".into(),
                    Hash64(vec![(0x0123_4567_89AB_CDEF, Float(1.0))]),
                ),
                ("same_a".into(), UInt64(7)),
                ("same_b".into(), UInt64(7)),
            ]),
        }
    }

    /// Maps come back sorted by key and hash dictionaries by hash.
    fn sorted(v: &Value) -> Value {
        match v {
            Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
            Value::Map(m) => {
                let mut m: Vec<_> = m.iter().map(|(k, v)| (k.clone(), sorted(v))).collect();
                m.sort_by(|a, b| a.0.cmp(&b.0));
                Value::Map(m)
            }
            Value::Hash32(m) => {
                let mut m: Vec<_> = m.iter().map(|(k, v)| (*k, sorted(v))).collect();
                m.sort_by_key(|e| e.0);
                Value::Hash32(m)
            }
            v => v.clone(),
        }
    }

    #[test]
    fn writes_every_type_in_both_byte_orders() {
        for endian in [Endian::Little, Endian::Big] {
            let mut doc = every_type();
            doc.endian = endian;
            let bin = write(&doc).unwrap();
            let back = parse(&bin).unwrap();
            assert_eq!(back.endian, endian);
            assert_eq!(back.root, sorted(&doc.root));
            // Equal values are stored once.
            let u64_max = u64::MAX.to_le_bytes();
            let seven = if endian == Endian::Big {
                7u64.to_be_bytes()
            } else {
                7u64.to_le_bytes()
            };
            assert_eq!(bin.windows(8).filter(|w| *w == seven).count(), 1);
            assert!(bin.windows(8).any(|w| w == u64_max));
            // The file data honours its alignment.
            let i = bin.windows(20).position(|w| w == [9; 20]).unwrap();
            assert_eq!(i % 0x1000, 0);
        }
    }

    #[test]
    fn yaml_round_trip_keeps_types() {
        let doc = every_type();
        let yaml = to_yaml(&doc);
        let back = from_yaml(&yaml).unwrap();
        assert_eq!(back.version, 7);
        assert_eq!(sorted(&back.root), sorted(&doc.root));
        assert_eq!(write(&back).unwrap(), write(&doc).unwrap());
    }

    #[test]
    fn yaml_accepts_hand_written_styles() {
        let text = "# a comment\nPos: [1, -2.5, 3]   # trailing\nName: 'it''s'\nTags: {A: !u 3, B: \"x\\ty\"}\nList:\n- a\n- - 1\n  - 2\n- k: v\n  j: ~\nBig: 5000000000\n";
        let doc = from_yaml(text).unwrap();
        use Value::*;
        assert_eq!(
            doc.root,
            Map(vec![
                ("Pos".into(), Array(vec![Int(1), Float(-2.5), Int(3)])),
                ("Name".into(), String("it's".into())),
                (
                    "Tags".into(),
                    Map(vec![
                        ("A".into(), UInt(3)),
                        ("B".into(), String("x\ty".into()))
                    ])
                ),
                (
                    "List".into(),
                    Array(vec![
                        String("a".into()),
                        Array(vec![Int(1), Int(2)]),
                        Map(vec![("k".into(), String("v".into())), ("j".into(), Null)]),
                    ])
                ),
                ("Big".into(), Int64(5_000_000_000)),
            ])
        );
        assert!(from_yaml("A: 1\nA: 2\n").is_err());
        assert!(from_yaml("A: !u -1\n").is_err());
        assert!(from_yaml("A: [1, 2\n").is_err());
    }
}
