//! Writing Havok tagfiles (`TAG0`) and the `Phive` files around them.
//!
//! A [`Tagfile`] keeps the type sections as they are and makes `DATA`,
//! `ITEM` and `PTCH` editable. Pointers and arrays in `DATA` hold item
//! indices, and `PTCH` lists, per pointer type, every offset in `DATA` that
//! holds one, so objects can be appended (new items at the end of `DATA`)
//! and arrays grown (a new item, the field pointed at it) without moving
//! anything else. Types are not added: copied objects must use types the
//! file already declares ([`Tagfile::copy_item`] maps them by name).

use std::collections::{BTreeMap, HashMap};

use crate::error::{Error, Result};
use crate::havok::{Item, Tag, Type};

/// Item flag of a single object, and of an array of values.
pub const ITEM_OBJECT: u8 = 0x10;
pub const ITEM_ARRAY: u8 = 0x20;

pub struct Tagfile {
    sdkv: Vec<u8>,
    /// The whole `TYPE` section (header included), written back as is.
    type_section: Vec<u8>,
    pub types: Vec<Type>,
    pub data: Vec<u8>,
    pub items: Vec<Item>,
    /// Pointer type -> offsets in `data` that hold an item index.
    pub patches: BTreeMap<u32, Vec<u32>>,
}

fn section(tag: &[u8; 4], leaf: bool, body: &[u8]) -> Vec<u8> {
    let size = (body.len() + 8) as u32 | if leaf { 1 << 30 } else { 0 };
    let mut v = size.to_be_bytes().to_vec();
    v.extend_from_slice(tag);
    v.extend_from_slice(body);
    v
}

/// Top-level children of a section body: (tag, whole section bytes).
fn children(d: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut o = 0;
    while o + 8 <= d.len() {
        let v = u32::from_be_bytes(d[o..o + 4].try_into().unwrap());
        let size = (v & 0x3FFF_FFFF) as usize;
        if size < 8 || o + size > d.len() {
            break;
        }
        out.push((d[o + 4..o + 8].try_into().unwrap(), &d[o..o + size]));
        o += size;
    }
    out
}

impl Tagfile {
    /// Parses a tagfile starting at its `TAG0` header.
    pub fn parse(d: &[u8]) -> Result<Tagfile> {
        let tag = Tag::parse(d)?;
        let bad = || Error::Format("unexpected tagfile layout");
        let top = children(d);
        let body = &top.first().ok_or_else(bad)?.1[8..];
        let secs = children(body);
        let find = |t: &[u8; 4]| secs.iter().find(|(n, _)| n == t).map(|(_, s)| *s);
        let sdkv = find(b"SDKV").ok_or_else(bad)?[8..].to_vec();
        let type_section = find(b"TYPE").ok_or_else(bad)?.to_vec();
        let indx = find(b"INDX").ok_or_else(bad)?;
        let mut patches = BTreeMap::new();
        if let Some((_, p)) = children(&indx[8..]).into_iter().find(|(n, _)| n == b"PTCH") {
            let p = &p[8..];
            let mut o = 0;
            while o + 8 <= p.len() {
                let t = u32::from_le_bytes(p[o..o + 4].try_into().unwrap());
                let n = u32::from_le_bytes(p[o + 4..o + 8].try_into().unwrap()) as usize;
                let offs = (0..n)
                    .map(|i| {
                        p.get(o + 8 + 4 * i..o + 12 + 4 * i)
                            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                            .ok_or_else(bad)
                    })
                    .collect::<Result<Vec<u32>>>()?;
                patches.insert(t, offs);
                o += 8 + 4 * n;
            }
        }
        Ok(Tagfile {
            sdkv,
            type_section,
            types: tag.types.clone(),
            data: tag.data.to_vec(),
            items: tag.items.clone(),
            patches,
        })
    }

    /// A read view of the current state.
    pub fn tag(&self) -> Tag<'_> {
        Tag {
            data: &self.data,
            types: self.types.clone(),
            items: self.items.clone(),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut item = Vec::with_capacity(self.items.len() * 12);
        for it in &self.items {
            let v = it.type_index as u32 | (it.flags as u32) << 24;
            item.extend_from_slice(&v.to_le_bytes());
            item.extend_from_slice(&(it.offset as u32).to_le_bytes());
            item.extend_from_slice(&(it.count as u32).to_le_bytes());
        }
        let mut ptch = Vec::new();
        for (t, offs) in &self.patches {
            ptch.extend_from_slice(&t.to_le_bytes());
            ptch.extend_from_slice(&(offs.len() as u32).to_le_bytes());
            for o in offs {
                ptch.extend_from_slice(&o.to_le_bytes());
            }
        }
        let mut indx = section(b"ITEM", true, &item);
        indx.extend(section(b"PTCH", true, &ptch));
        let mut body = section(b"SDKV", true, &self.sdkv);
        body.extend(section(b"DATA", true, &self.data));
        body.extend_from_slice(&self.type_section);
        body.extend(section(b"INDX", false, &indx));
        section(b"TAG0", false, &body)
    }

    /// Offsets (relative to `base`) and pointer types of every pointer,
    /// string or array slot in a value of type `t`.
    pub fn slots(tag: &Tag, t: usize, base: usize, out: &mut Vec<(u32, usize)>) {
        let fmt = tag.format(t);
        match fmt & 0xF {
            3 | 6 => out.push((t as u32, base)),
            8 => {
                let n = fmt >> 8;
                if n == 0 {
                    out.push((t as u32, base));
                } else {
                    let p = tag.pointee_of(t);
                    let size = tag.size_of(p);
                    for e in 0..n {
                        Self::slots(tag, p, base + e * size, out);
                    }
                }
            }
            7 => {
                for f in tag.all_fields(t) {
                    Self::slots(tag, f.type_index, base + f.offset, out);
                }
            }
            _ => {}
        }
    }

    /// Every slot of every item, as `PTCH` should list them.
    pub fn computed_patches(&self) -> BTreeMap<u32, Vec<u32>> {
        let tag = self.tag();
        let mut out: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for it in self.items.iter().skip(1) {
            let size = tag.size_of(it.type_index);
            let mut s = Vec::new();
            for e in 0..it.count {
                Self::slots(&tag, it.type_index, it.offset + e * size, &mut s);
            }
            // Null pointers and empty arrays are not listed.
            for (t, o) in s {
                if self.u64_at(o) != 0 {
                    out.entry(t).or_default().push(o as u32);
                }
            }
        }
        for v in out.values_mut() {
            v.sort_unstable();
        }
        out
    }

    /// Appends an item of `count` values of type `t` (raw `bytes`), aligned
    /// like the type, and registers its pointer slots. Returns its index.
    pub fn add_item(&mut self, t: usize, flags: u8, count: usize, bytes: &[u8]) -> usize {
        let tag = self.tag();
        let align = {
            let mut k = t;
            let mut a = 0;
            while k != 0 && a == 0 {
                a = self.types[k].alignment;
                k = self.types[k].parent;
            }
            a.max(1)
        };
        let size = tag.size_of(t);
        let mut s = Vec::new();
        drop(tag);
        while !self.data.len().is_multiple_of(align.max(16)) {
            self.data.push(0);
        }
        let at = self.data.len();
        self.data.extend_from_slice(bytes);
        let tag = self.tag();
        for e in 0..count {
            Self::slots(&tag, t, at + e * size, &mut s);
        }
        drop(tag);
        for (pt, o) in s {
            if self.u64_at(o) == 0 {
                continue;
            }
            let v = self.patches.entry(pt).or_default();
            v.push(o as u32);
            v.sort_unstable();
        }
        self.items.push(Item {
            type_index: t,
            flags,
            offset: at,
            count,
        });
        self.items.len() - 1
    }

    pub fn u64_at(&self, o: usize) -> u64 {
        u64::from_le_bytes(self.data[o..o + 8].try_into().unwrap())
    }

    pub fn set_u64(&mut self, o: usize, v: u64) {
        self.data[o..o + 8].copy_from_slice(&v.to_le_bytes());
    }

    /// Type index by name, the first one declared.
    pub fn type_named(&self, name: &str) -> Option<usize> {
        self.types.iter().position(|t| t.name == name)
    }

    /// Bytes of item `i`.
    pub fn item_bytes(&self, i: usize) -> &[u8] {
        let it = self.items[i];
        let size = self.tag().size_of(it.type_index);
        &self.data[it.offset..it.offset + size * it.count]
    }

    /// The item an array or pointer slot at `o` names (`None` when empty).
    pub fn target(&self, o: usize) -> Option<usize> {
        let i = self.u64_at(o) as usize;
        (i != 0 && i < self.items.len()).then_some(i)
    }

    /// Replaces the array at slot `o` by a new item with `bytes` (`count`
    /// values of the old item's type, or of `t` when it was empty).
    pub fn set_array(&mut self, o: usize, t: usize, count: usize, bytes: &[u8]) -> usize {
        let (t, flags) = match self.target(o) {
            Some(i) => (self.items[i].type_index, self.items[i].flags),
            None => (t, ITEM_ARRAY),
        };
        let i = self.add_item(t, flags, count, bytes);
        self.set_u64(o, i as u64);
        i
    }

    /// Deep copy of item `i` of `src` into this file, types matched by
    /// name. Items already copied (`done`) are reused.
    pub fn copy_item(
        &mut self,
        src: &Tagfile,
        i: usize,
        done: &mut HashMap<usize, usize>,
    ) -> Result<usize> {
        if let Some(&n) = done.get(&i) {
            return Ok(n);
        }
        let st = src.tag();
        let it = src.items[i];
        let map = |t: usize| -> Result<usize> {
            let name = &src.types[t].name;
            // Same name and same template: pointer types like `T*` share a
            // name, so match on the pointee too.
            self.types
                .iter()
                .enumerate()
                .position(|(_, x)| {
                    x.name == *name
                        && (src.types[t].pointee == 0
                            || self.types.get(x.pointee).map(|p| &p.name)
                                == src.types.get(src.types[t].pointee).map(|p| &p.name))
                })
                .ok_or_else(|| Error::Invalid(format!("type {name} is not in the target file")))
        };
        let t = map(it.type_index)?;
        let size = st.size_of(it.type_index);
        let mut bytes = src.item_bytes(i).to_vec();
        let mut slots = Vec::new();
        for e in 0..it.count {
            Tagfile::slots(&st, it.type_index, e * size, &mut slots);
        }
        // Copy referenced items first, then write their new indices.
        let mut fix = Vec::new();
        for (_, o) in &slots {
            let r = u64::from_le_bytes(bytes[*o..*o + 8].try_into().unwrap()) as usize;
            if r != 0 {
                let n = self.copy_item(src, r, done)?;
                fix.push((*o, n));
            }
        }
        for (o, n) in fix {
            bytes[o..o + 8].copy_from_slice(&(n as u64).to_le_bytes());
        }
        let n = self.add_item(t, it.flags, it.count, &bytes);
        done.insert(i, n);
        Ok(n)
    }
}

/// A `Phive` file: header, one tagfile, and what follows it (an `AAMP`
/// parameter archive in cloth files).
pub struct Phive {
    header: Vec<u8>,
    pub tagfile: Tagfile,
    tail: Vec<u8>,
}

impl Phive {
    pub fn parse(d: &[u8]) -> Result<Phive> {
        if !d.starts_with(b"Phive") || d.len() < 0x30 {
            return Err(Error::Format("not a Phive file"));
        }
        let u32_at = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap()) as usize;
        let (at, size) = (u32_at(0x0C), u32_at(0x18));
        let tail_at = u32_at(0x10);
        if at + size > d.len() || tail_at < at + size || tail_at > d.len() {
            return Err(Error::Format("Phive: unexpected header"));
        }
        Ok(Phive {
            header: d[..at].to_vec(),
            tagfile: Tagfile::parse(&d[at..at + size])?,
            tail: d[tail_at..].to_vec(),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let tag = self.tagfile.to_bytes();
        let mut out = self.header.clone();
        let at = out.len();
        out.extend_from_slice(&tag);
        while !out.len().is_multiple_of(16) {
            out.push(0);
        }
        let tail_at = out.len();
        out.extend_from_slice(&self.tail);
        let put = |out: &mut Vec<u8>, o: usize, v: usize| {
            out[o..o + 4].copy_from_slice(&(v as u32).to_le_bytes());
        };
        // Offsets after the tagfile move by the change in its size.
        let old_tail = u32::from_le_bytes(self.header[0x10..0x14].try_into().unwrap()) as usize;
        let shift = |v: usize| {
            if v >= old_tail {
                v + tail_at - old_tail
            } else {
                v
            }
        };
        let t14 = u32::from_le_bytes(self.header[0x14..0x18].try_into().unwrap()) as usize;
        put(&mut out, 0x0C, at);
        put(&mut out, 0x10, tail_at);
        put(&mut out, 0x14, shift(t14));
        // The size recorded is the padded one.
        put(&mut out, 0x18, tail_at - at);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_round_trip() {
        let s = section(b"DATA", true, &[1, 2, 3]);
        assert_eq!(&s[4..8], b"DATA");
        assert_eq!(u32::from_be_bytes(s[..4].try_into().unwrap()), 11 | 1 << 30);
        let c = children(&s);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].1.len(), 11);
    }
}
