//! Havok tagfiles (`TAG0`, SDK 2025): the binary serialisation inside
//! Phive files.
//!
//! Sections are a big-endian u32 (top two bits: 0 = has subsections,
//! 1 = leaf; low 30 bits: size including the 8-byte header) and a tag:
//! `TAG0` { `SDKV`, `DATA`, `TYPE` { `TPTR`, `TST1`, `TNA1`, `FST1`,
//! `TBDY`, `THSH`, `TPAD` }, `INDX` { `ITEM`, `PTCH` } }.
//!
//! * `TST1` / `FST1`: NUL-separated type and field names.
//! * `TNA1`: type count, then per type its name and template arguments
//!   (packed ints).
//! * `TBDY`: per type its parent, flags and, by flag, format, pointee,
//!   version, size/alignment, members (name, flags, [extra value when
//!   flags & 0x80], offset, type) and interfaces.
//! * `ITEM`: 12-byte entries (type index | flags << 24, offset into
//!   `DATA`, count). Classic pointers and `hkArray`s in `DATA` hold an
//!   item index; `hkRel*` types hold self-relative offsets instead.

use crate::error::{Error, Result};

#[derive(Debug, Clone, Default)]
pub struct Field {
    pub name: String,
    pub offset: usize,
    pub type_index: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Type {
    pub name: String,
    pub parent: usize,
    /// Format word (low nibble: 0 void, 1 opaque, 2 bool, 3 string, 4 int,
    /// 5 float, 6 pointer, 7 record, 8 array; the rest are kind bits),
    /// 0 when the type takes its parent's.
    pub format: usize,
    /// Type pointed to, for pointers and arrays.
    pub pointee: usize,
    pub size: usize,
    pub alignment: usize,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, Copy)]
pub struct Item {
    pub type_index: usize,
    pub flags: u8,
    /// Offset in the `DATA` payload.
    pub offset: usize,
    pub count: usize,
}

/// A parsed tagfile; `data` is the `DATA` payload.
pub struct Tag<'a> {
    pub data: &'a [u8],
    pub types: Vec<Type>,
    pub items: Vec<Item>,
}

struct Packed<'a> {
    d: &'a [u8],
    p: usize,
}

impl Packed<'_> {
    fn byte(&mut self) -> Result<usize> {
        let b = *self
            .d
            .get(self.p)
            .ok_or(Error::Format("truncated tagfile"))?;
        self.p += 1;
        Ok(b as usize)
    }

    fn int(&mut self) -> Result<usize> {
        let b = self.byte()?;
        if b & 0x80 == 0 {
            return Ok(b);
        }
        // u64: the widest form (35 bits) does not fit a 32-bit usize.
        let (extra, mask): (usize, u64) = match b >> 3 {
            0x10..=0x17 => (1, 0x3FFF),
            0x18..=0x1B => (2, 0x1F_FFFF),
            0x1C => (3, 0x7FF_FFFF),
            0x1D => (4, 0x7_FFFF_FFFF),
            _ => return Err(Error::Format("bad packed int in tagfile")),
        };
        let mut v = b as u64;
        for _ in 0..extra {
            v = (v << 8) | self.byte()? as u64;
        }
        usize::try_from(v & mask).map_err(|_| Error::Format("packed int too large"))
    }
}

fn sections<'a>(d: &'a [u8], mut o: usize, end: usize, out: &mut Vec<([u8; 4], &'a [u8])>) {
    while o + 8 <= end {
        let v = u32::from_be_bytes(d[o..o + 4].try_into().unwrap());
        let size = (v & 0x3FFF_FFFF) as usize;
        if size < 8 || o + size > end {
            break;
        }
        let tag: [u8; 4] = d[o + 4..o + 8].try_into().unwrap();
        out.push((tag, &d[o + 8..o + size]));
        if v >> 30 == 0 {
            sections(d, o + 8, o + size, out);
        }
        o += size;
    }
}

fn strings(d: &[u8]) -> Vec<String> {
    d.split(|&b| b == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

impl<'a> Tag<'a> {
    /// Parses a tagfile starting at `TAG0`.
    pub fn parse(d: &'a [u8]) -> Result<Tag<'a>> {
        if d.get(4..8) != Some(b"TAG0") {
            return Err(Error::Format("not a Havok tagfile"));
        }
        let mut secs = Vec::new();
        sections(d, 0, d.len(), &mut secs);
        let get = |names: &[&[u8; 4]]| {
            secs.iter()
                .find(|(t, _)| names.contains(&t))
                .map(|(_, s)| *s)
        };
        let data = get(&[b"DATA"]).ok_or(Error::Format("tagfile without DATA"))?;
        let tst = strings(get(&[b"TST1", b"TSTR"]).ok_or(Error::Format("no type names"))?);
        let fst = strings(get(&[b"FST1", b"FSTR"]).ok_or(Error::Format("no field names"))?);
        let name = |list: &[String], i: usize| {
            list.get(i)
                .cloned()
                .ok_or(Error::Format("bad string index in tagfile"))
        };

        let mut r = Packed {
            d: get(&[b"TNA1", b"TNAM"]).ok_or(Error::Format("no type table"))?,
            p: 0,
        };
        let n = r.int()?;
        let mut types = vec![Type::default(); n.max(1)];
        for t in types.iter_mut().skip(1) {
            t.name = name(&tst, r.int()?)?;
            for _ in 0..r.int()? {
                r.int()?;
                r.int()?;
            }
        }

        let body = get(&[b"TBDY", b"TBOD"]).ok_or(Error::Format("no type bodies"))?;
        let mut r = Packed { d: body, p: 0 };
        while r.p < body.len() {
            let i = r.int()?;
            if i == 0 {
                continue;
            }
            let parent = r.int()?;
            let flags = r.int()?;
            let mut format = 0;
            if flags & 1 != 0 {
                format = r.int()?;
            }
            let mut pointee = 0;
            if flags & 2 != 0 && format & 0xF >= 6 {
                pointee = r.int()?;
            }
            if flags & 4 != 0 {
                r.int()?;
            }
            let (mut size, mut alignment) = (0, 0);
            if flags & 8 != 0 {
                size = r.int()?;
                alignment = r.int()?;
            }
            if flags & 0x10 != 0 {
                r.int()?;
            }
            let mut fields = Vec::new();
            if flags & 0x20 != 0 {
                for _ in 0..r.int()? {
                    let fname = name(&fst, r.int()?)?;
                    // Members flagged 0x80 carry one more value.
                    if r.int()? & 0x80 != 0 {
                        r.int()?;
                    }
                    let offset = r.int()?;
                    let type_index = r.int()?;
                    fields.push(Field {
                        name: fname,
                        offset,
                        type_index,
                    });
                }
            }
            if flags & 0x40 != 0 {
                for _ in 0..r.int()? {
                    r.int()?;
                    r.int()?;
                }
            }
            let t = types
                .get_mut(i)
                .ok_or(Error::Format("bad type index in tagfile"))?;
            t.parent = parent;
            t.format = format;
            t.pointee = pointee;
            t.size = size;
            t.alignment = alignment;
            t.fields = fields;
        }

        let items = get(&[b"ITEM"])
            .unwrap_or(&[])
            .chunks_exact(12)
            .map(|c| {
                let v = u32::from_le_bytes(c[0..4].try_into().unwrap());
                Item {
                    type_index: (v & 0xFF_FFFF) as usize,
                    flags: (v >> 24) as u8,
                    offset: u32::from_le_bytes(c[4..8].try_into().unwrap()) as usize,
                    count: u32::from_le_bytes(c[8..12].try_into().unwrap()) as usize,
                }
            })
            .collect();
        Ok(Tag { data, types, items })
    }

    pub fn type_name(&self, i: usize) -> &str {
        self.types.get(i).map_or("", |t| t.name.as_str())
    }

    /// The first item (the root object) and its type name.
    pub fn root(&self) -> Option<(&Item, &str)> {
        let it = self.items.get(1)?;
        Some((it, self.type_name(it.type_index)))
    }

    /// Offset of `field` in type `name`, searching its parents too.
    pub fn field(&self, name: &str, field: &str) -> Option<usize> {
        let mut i = self.types.iter().position(|t| t.name == name)?;
        while i != 0 {
            let t = &self.types[i];
            if let Some(f) = t.fields.iter().find(|f| f.name == field) {
                return Some(f.offset);
            }
            i = t.parent;
        }
        None
    }

    pub fn u16(&self, o: usize) -> Option<u16> {
        Some(u16::from_le_bytes(
            self.data.get(o..o + 2)?.try_into().ok()?,
        ))
    }

    pub fn i32(&self, o: usize) -> Option<i32> {
        Some(i32::from_le_bytes(
            self.data.get(o..o + 4)?.try_into().ok()?,
        ))
    }

    pub fn f32(&self, o: usize) -> Option<f32> {
        Some(f32::from_le_bytes(
            self.data.get(o..o + 4)?.try_into().ok()?,
        ))
    }

    pub fn u64(&self, o: usize) -> Option<u64> {
        Some(u64::from_le_bytes(
            self.data.get(o..o + 8)?.try_into().ok()?,
        ))
    }

    /// `hkRelArrayView` at `o`: (absolute offset in `data`, count).
    pub fn rel_view(&self, o: usize) -> Option<(usize, usize)> {
        let off = self.i32(o)?;
        let n = self.i32(o + 4)?;
        let start = (o as i64 + i64::from(off)) as usize;
        Some((start, n.max(0) as usize))
    }

    /// Classic `hkArray` (or pointer) at `o`: the item it names.
    pub fn array(&self, o: usize) -> Option<&Item> {
        let idx = self.u64(o)? as usize;
        if idx == 0 {
            return None;
        }
        self.items.get(idx)
    }
}

impl Tag<'_> {
    /// The format word of type `i`, taken from its parents when it has none.
    pub fn format(&self, mut i: usize) -> usize {
        while i != 0 {
            let t = &self.types[i];
            if t.format != 0 {
                return t.format;
            }
            i = t.parent;
        }
        0
    }

    /// Size of type `i` in `DATA`, taken from its parents when it has none.
    pub fn size_of(&self, mut i: usize) -> usize {
        while i != 0 {
            let t = &self.types[i];
            if t.size != 0 {
                return t.size;
            }
            i = t.parent;
        }
        0
    }

    /// Pointee of type `i` (pointers and arrays), from its parents too.
    pub fn pointee_of(&self, mut i: usize) -> usize {
        while i != 0 {
            let t = &self.types[i];
            if t.pointee != 0 {
                return t.pointee;
            }
            i = t.parent;
        }
        0
    }

    /// All fields of type `i`, parents first.
    pub fn all_fields(&self, i: usize) -> Vec<&Field> {
        let mut chain = Vec::new();
        let mut k = i;
        while k != 0 && k < self.types.len() {
            chain.push(k);
            k = self.types[k].parent;
        }
        let mut out: Vec<&Field> = Vec::new();
        for k in chain.into_iter().rev() {
            out.extend(self.types[k].fields.iter());
        }
        out
    }

    /// Readable dump of every item reachable from `root` (items in
    /// order of first reference), with values. Long arrays of plain values
    /// are cut after `max` elements.
    pub fn dump(&self, root: usize, max: usize) -> String {
        let mut out = String::new();
        let mut queue = vec![root];
        let mut seen = vec![false; self.items.len()];
        let mut q = 0;
        while q < queue.len() {
            let idx = queue[q];
            q += 1;
            if idx == 0 || idx >= self.items.len() || seen[idx] {
                continue;
            }
            seen[idx] = true;
            let it = self.items[idx];
            let size = self.size_of(it.type_index);
            out += &format!(
                "#{idx} {} x{} @{:#x}\n",
                self.type_name(it.type_index),
                it.count,
                it.offset
            );
            if self.format(it.type_index) & 0xF == 7 {
                for e in 0..it.count.min(max.max(1)) {
                    if it.count > 1 {
                        out += &format!("  [{e}]\n");
                    }
                    self.dump_record(&mut out, it.type_index, it.offset + e * size, 1, &mut queue);
                }
            } else {
                out += "  ";
                out += &self.dump_items(&it, max, &mut queue);
                out += "\n";
            }
        }
        out
    }

    fn dump_items(&self, it: &Item, max: usize, queue: &mut Vec<usize>) -> String {
        let t = it.type_index;
        if self.format(t) & 0xF == 2 || self.type_name(t) == "char" {
            let b = self
                .data
                .get(it.offset..it.offset + it.count)
                .unwrap_or(&[]);
            let b = b.split(|&c| c == 0).next().unwrap_or(&[]);
            return format!("{:?}", String::from_utf8_lossy(b));
        }
        let size = self.size_of(t).max(1);
        let vals: Vec<String> = (0..it.count.min(max))
            .map(|e| self.value(t, it.offset + e * size, queue))
            .collect();
        let more = if it.count > max { ", ..." } else { "" };
        format!("[{}{more}]", vals.join(", "))
    }

    fn dump_record(
        &self,
        out: &mut String,
        t: usize,
        o: usize,
        depth: usize,
        queue: &mut Vec<usize>,
    ) {
        for f in self.all_fields(t) {
            let ft = f.type_index;
            let pad = "  ".repeat(depth);
            if self.format(ft) & 0xF == 7 && !self.all_fields(ft).is_empty() {
                *out += &format!("{pad}+{:#x} {}: {}\n", f.offset, f.name, self.type_name(ft));
                self.dump_record(out, ft, o + f.offset, depth + 1, queue);
            } else {
                *out += &format!(
                    "{pad}+{:#x} {}: {} = {}\n",
                    f.offset,
                    f.name,
                    self.type_name(ft),
                    self.value(ft, o + f.offset, queue)
                );
            }
        }
    }

    /// One value of type `t` at `o`, as text; referenced items are queued.
    fn value(&self, t: usize, o: usize, queue: &mut Vec<usize>) -> String {
        let fmt = self.format(t);
        let size = self.size_of(t);
        match fmt & 0xF {
            2 => format!("{}", self.data.get(o).copied().unwrap_or(0) != 0),
            3 | 6 => {
                let idx = self.u64(o).unwrap_or(0) as usize;
                if idx == 0 {
                    return "null".into();
                }
                match self.items.get(idx) {
                    Some(it) if self.type_name(it.type_index) == "char" => {
                        let b = self
                            .data
                            .get(it.offset..it.offset + it.count)
                            .unwrap_or(&[]);
                        let b = b.split(|&c| c == 0).next().unwrap_or(&[]);
                        format!("{:?}", String::from_utf8_lossy(b))
                    }
                    _ => {
                        queue.push(idx);
                        format!("-> #{idx}")
                    }
                }
            }
            4 => {
                let signed = fmt & 0x200 != 0;
                let b = self.data.get(o..o + size.max(1)).unwrap_or(&[]);
                let mut v: u64 = 0;
                for (i, x) in b.iter().enumerate().take(8) {
                    v |= (*x as u64) << (8 * i);
                }
                if signed && size > 0 && size < 8 {
                    let shift = 64 - 8 * size as u32;
                    format!("{}", ((v << shift) as i64) >> shift)
                } else {
                    format!("{v}")
                }
            }
            5 => {
                if size == 8 {
                    let b: [u8; 8] = self
                        .data
                        .get(o..o + 8)
                        .and_then(|b| b.try_into().ok())
                        .unwrap_or([0; 8]);
                    format!("{}", f64::from_le_bytes(b))
                } else {
                    format!("{}", self.f32(o).unwrap_or(0.0))
                }
            }
            8 => {
                let n = fmt >> 8;
                let pt = self.pointee_of(t);
                if n > 0 {
                    let es = self.size_of(pt).max(1);
                    let v: Vec<String> =
                        (0..n).map(|e| self.value(pt, o + e * es, queue)).collect();
                    return format!("({})", v.join(", "));
                }
                let idx = self.u64(o).unwrap_or(0) as usize;
                match self.items.get(idx) {
                    Some(it) if idx != 0 => {
                        if self.format(it.type_index) & 0xF == 7 {
                            queue.push(idx);
                            format!("-> #{idx} x{}", it.count)
                        } else {
                            self.dump_items(&it.clone(), 24, queue)
                        }
                    }
                    _ => "[]".into(),
                }
            }
            7 => {
                let fields = self.all_fields(t);
                let v: Vec<String> = fields
                    .iter()
                    .map(|f| {
                        format!(
                            "{}: {}",
                            f.name,
                            self.value(f.type_index, o + f.offset, queue)
                        )
                    })
                    .collect();
                format!("{{{}}}", v.join(", "))
            }
            _ => format!("<{} bytes>", size),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_ints() {
        let mut r = Packed {
            d: &[0x05, 0x81, 0x02, 0xC1, 0x02, 0x03],
            p: 0,
        };
        assert_eq!(r.int().unwrap(), 5);
        assert_eq!(r.int().unwrap(), 0x102);
        assert_eq!(r.int().unwrap(), 0x10203);
    }

    #[test]
    fn rejects_other_data() {
        assert!(Tag::parse(b"\0\0\0\x08DATA").is_err());
    }
}
