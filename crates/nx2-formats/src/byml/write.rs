//! BYML writer: header, sorted key and string tables, then the root
//! container with its children written depth first after it.

use std::collections::{BTreeSet, HashMap};

use super::*;

struct W<'a> {
    out: Vec<u8>,
    big: bool,
    keys: &'a [String],
    strings: &'a [String],
    /// Nodes already written, by contents: equal values share one copy,
    /// as in the game's files.
    seen: HashMap<Vec<u8>, u32>,
}

/// A byte key that identifies a value's contents.
fn key(v: &Value, out: &mut Vec<u8>) {
    out.push(kind(v));
    let len = |out: &mut Vec<u8>, n: usize| out.extend_from_slice(&(n as u64).to_le_bytes());
    match v {
        Value::Null => {}
        Value::Bool(b) => out.push(u8::from(*b)),
        Value::Int(i) | Value::Int64(i) => out.extend_from_slice(&i.to_le_bytes()),
        Value::UInt(u) | Value::UInt64(u) => out.extend_from_slice(&u.to_le_bytes()),
        Value::Float(f) => out.extend_from_slice(&f.to_bits().to_le_bytes()),
        Value::Double(d) => out.extend_from_slice(&d.to_bits().to_le_bytes()),
        Value::String(s) => {
            len(out, s.len());
            out.extend_from_slice(s.as_bytes());
        }
        Value::Binary(b) => {
            len(out, b.len());
            out.extend_from_slice(b);
        }
        Value::File(b, a) => {
            out.extend_from_slice(&a.to_le_bytes());
            len(out, b.len());
            out.extend_from_slice(b);
        }
        Value::Array(a) => {
            len(out, a.len());
            a.iter().for_each(|x| key(x, out));
        }
        Value::Map(m) => {
            len(out, m.len());
            for (k, x) in m {
                len(out, k.len());
                out.extend_from_slice(k.as_bytes());
                key(x, out);
            }
        }
        Value::Hash32(m) => {
            len(out, m.len());
            for (h, x) in m {
                out.extend_from_slice(&h.to_le_bytes());
                key(x, out);
            }
        }
        Value::Hash64(m) => {
            len(out, m.len());
            for (h, x) in m {
                out.extend_from_slice(&h.to_le_bytes());
                key(x, out);
            }
        }
    }
}

fn collect<'a>(v: &'a Value, keys: &mut BTreeSet<&'a str>, strings: &mut BTreeSet<&'a str>) {
    match v {
        Value::String(s) => {
            strings.insert(s);
        }
        Value::Array(a) => a.iter().for_each(|x| collect(x, keys, strings)),
        Value::Map(m) => m.iter().for_each(|(k, x)| {
            keys.insert(k);
            collect(x, keys, strings);
        }),
        Value::Hash32(m) => m.iter().for_each(|(_, x)| collect(x, keys, strings)),
        Value::Hash64(m) => m.iter().for_each(|(_, x)| collect(x, keys, strings)),
        _ => {}
    }
}

fn kind(v: &Value) -> u8 {
    match v {
        Value::Null => NULL,
        Value::Bool(_) => BOOL,
        Value::Int(_) => INT,
        Value::UInt(_) => UINT,
        Value::Int64(_) => INT64,
        Value::UInt64(_) => UINT64,
        Value::Float(_) => FLOAT,
        Value::Double(_) => DOUBLE,
        Value::String(_) => STRING,
        Value::Binary(_) => BINARY,
        Value::File(..) => FILE,
        Value::Array(_) => ARRAY,
        Value::Map(_) => HASH,
        Value::Hash32(_) => HASH32,
        Value::Hash64(_) => HASH64,
    }
}

impl W<'_> {
    fn u32(&mut self, v: u32) {
        let b = if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        };
        self.out.extend_from_slice(&b);
    }
    fn u64(&mut self, v: u64) {
        let b = if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        };
        self.out.extend_from_slice(&b);
    }
    /// Type byte + 24-bit count.
    fn head(&mut self, kind: u8, count: usize) -> Result<()> {
        if count >= 1 << 24 {
            return Err(Error::Format("BYML: container too large"));
        }
        let c = count as u32;
        self.out.push(kind);
        let b = if self.big {
            [(c >> 16) as u8, (c >> 8) as u8, c as u8]
        } else {
            [c as u8, (c >> 8) as u8, (c >> 16) as u8]
        };
        self.out.extend_from_slice(&b);
        Ok(())
    }
    fn align(&mut self, n: usize) {
        while !self.out.len().is_multiple_of(n) {
            self.out.push(0);
        }
    }
    fn patch(&mut self, at: usize, v: u32) {
        let b = if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        };
        self.out[at..at + 4].copy_from_slice(&b);
    }
    fn offset(&self) -> Result<u32> {
        u32::try_from(self.out.len()).map_err(|_| Error::Format("BYML: file too large"))
    }

    fn table(&mut self, items: &[String]) -> Result<()> {
        let start = self.out.len();
        self.head(STRING_TABLE, items.len())?;
        let mut pos = 4 + 4 * (items.len() + 1);
        for s in items {
            self.u32(pos as u32);
            pos += s.len() + 1;
        }
        self.u32(pos as u32);
        for s in items {
            self.out.extend_from_slice(s.as_bytes());
            self.out.push(0);
        }
        debug_assert_eq!(self.out.len() - start, pos);
        self.align(4);
        Ok(())
    }

    /// The 32-bit slot of an inline value (`None` for values written out
    /// of line).
    fn inline(&self, v: &Value) -> Result<Option<u32>> {
        let index = |list: &[String], s: &str| {
            list.binary_search_by(|x| x.as_str().cmp(s))
                .map(|i| i as u32)
                .map_err(|_| Error::Format("BYML: string missing from its table"))
        };
        Ok(Some(match v {
            Value::Null => 0,
            Value::Bool(b) => u32::from(*b),
            Value::Int(i) => i32::try_from(*i).map_err(|_| {
                Error::Invalid(format!("BYML: {i} does not fit a 32-bit int (use !l)"))
            })? as u32,
            Value::UInt(u) => u32::try_from(*u)
                .map_err(|_| Error::Invalid(format!("BYML: {u} does not fit a u32 (use !ul)")))?,
            Value::Float(f) => f.to_bits(),
            Value::String(s) => index(self.strings, s)?,
            _ => return Ok(None),
        }))
    }

    /// Writes `v` (not inline) at the end, unless an equal value was
    /// written before, and returns its offset.
    fn node(&mut self, v: &Value, depth: usize) -> Result<u32> {
        if depth > MAX_DEPTH {
            return Err(Error::Format("BYML: nesting too deep"));
        }
        let mut k = Vec::new();
        key(v, &mut k);
        if let Some(&o) = self.seen.get(&k) {
            return Ok(o);
        }
        let o = self.fresh(v, depth)?;
        self.seen.insert(k, o);
        Ok(o)
    }

    fn fresh(&mut self, v: &Value, depth: usize) -> Result<u32> {
        match v {
            Value::Int64(i) => {
                self.align(4);
                let o = self.offset()?;
                self.u64(*i as u64);
                Ok(o)
            }
            Value::UInt64(u) => {
                self.align(4);
                let o = self.offset()?;
                self.u64(*u);
                Ok(o)
            }
            Value::Double(d) => {
                self.align(4);
                let o = self.offset()?;
                self.u64(d.to_bits());
                Ok(o)
            }
            Value::Binary(b) => {
                self.align(4);
                let o = self.offset()?;
                self.u32(b.len() as u32);
                self.out.extend_from_slice(b);
                Ok(o)
            }
            Value::File(b, align) => {
                let a = (*align).max(4) as usize;
                while !(self.out.len() + 8).is_multiple_of(a) {
                    self.out.push(0);
                }
                let o = self.offset()?;
                self.u32(b.len() as u32);
                self.u32(*align);
                self.out.extend_from_slice(b);
                Ok(o)
            }
            Value::Array(a) => {
                self.align(4);
                let o = self.offset()?;
                self.head(ARRAY, a.len())?;
                self.out.extend(a.iter().map(kind));
                self.align(4);
                let slots = self.out.len();
                self.out.resize(slots + 4 * a.len(), 0);
                self.children(a.iter().enumerate().map(|(i, v)| (slots + 4 * i, v)), depth)?;
                Ok(o)
            }
            Value::Map(m) => {
                let mut entries: Vec<&(String, Value)> = m.iter().collect();
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                self.align(4);
                let o = self.offset()?;
                self.head(HASH, entries.len())?;
                let base = self.out.len();
                for (k, v) in &entries {
                    let i = self
                        .keys
                        .binary_search(k)
                        .map_err(|_| Error::Format("BYML: key missing from its table"))?
                        as u32;
                    let b = if self.big {
                        [(i >> 16) as u8, (i >> 8) as u8, i as u8]
                    } else {
                        [i as u8, (i >> 8) as u8, (i >> 16) as u8]
                    };
                    self.out.extend_from_slice(&b);
                    self.out.push(kind(v));
                    self.u32(0);
                }
                self.children(
                    entries
                        .iter()
                        .enumerate()
                        .map(|(i, e)| (base + 8 * i + 4, &e.1)),
                    depth,
                )?;
                Ok(o)
            }
            Value::Hash32(m) => {
                let mut e: Vec<(u64, &Value)> = m.iter().map(|(h, v)| (u64::from(*h), v)).collect();
                e.sort_by_key(|x| x.0);
                self.hash_dict(HASH32, &e, depth)
            }
            Value::Hash64(m) => {
                let mut e: Vec<(u64, &Value)> = m.iter().map(|(h, v)| (*h, v)).collect();
                e.sort_by_key(|x| x.0);
                self.hash_dict(HASH64, &e, depth)
            }
            _ => Err(Error::Format("BYML: inline value written as a node")),
        }
    }

    fn hash_dict(&mut self, k: u8, e: &[(u64, &Value)], depth: usize) -> Result<u32> {
        self.align(4);
        let o = self.offset()?;
        self.head(k, e.len())?;
        let size = if k == HASH32 { 8 } else { 12 };
        let base = self.out.len();
        for (h, _) in e {
            if k == HASH32 {
                self.u32(*h as u32);
            } else {
                self.u64(*h);
            }
            self.u32(0);
        }
        self.out.extend(e.iter().map(|x| kind(x.1)));
        self.align(4);
        self.children(
            e.iter()
                .enumerate()
                .map(|(i, x)| (base + size * i + size - 4, x.1)),
            depth,
        )?;
        Ok(o)
    }

    /// Fills each slot: inline values in place, the rest written after.
    fn children<'v>(
        &mut self,
        slots: impl Iterator<Item = (usize, &'v Value)>,
        depth: usize,
    ) -> Result<()> {
        let slots: Vec<_> = slots.collect();
        for &(at, v) in &slots {
            if let Some(raw) = self.inline(v)? {
                self.patch(at, raw);
            }
        }
        for (at, v) in slots {
            if self.inline(v)?.is_none() {
                let o = self.node(v, depth + 1)?;
                self.patch(at, o);
            }
        }
        Ok(())
    }
}

/// Builds a BYML file (version and byte order from `doc`; its key and
/// string lists are recomputed from the values).
pub fn write(doc: &Document) -> Result<Vec<u8>> {
    let (mut keys, mut strings) = (BTreeSet::new(), BTreeSet::new());
    collect(&doc.root, &mut keys, &mut strings);
    let keys: Vec<String> = keys.into_iter().map(str::to_string).collect();
    let strings: Vec<String> = strings.into_iter().map(str::to_string).collect();
    let big = doc.endian == Endian::Big;
    let mut w = W {
        out: Vec::new(),
        big,
        keys: &keys,
        strings: &strings,
        seen: HashMap::new(),
    };
    w.out.extend_from_slice(if big { b"BY" } else { b"YB" });
    let v = doc.version;
    w.out.extend_from_slice(&if big {
        v.to_be_bytes()
    } else {
        v.to_le_bytes()
    });
    w.out.resize(0x10, 0);
    if !keys.is_empty() {
        let o = w.offset()?;
        w.patch(4, o);
        w.table(&keys)?;
    }
    if !strings.is_empty() {
        let o = w.offset()?;
        w.patch(8, o);
        w.table(&strings)?;
    }
    match &doc.root {
        Value::Null => {}
        r @ (Value::Array(_) | Value::Map(_) | Value::Hash32(_) | Value::Hash64(_)) => {
            let o = w.node(r, 0)?;
            w.patch(12, o);
        }
        _ => return Err(Error::Format("BYML: the root must be a container")),
    }
    w.align(4);
    Ok(w.out)
}
