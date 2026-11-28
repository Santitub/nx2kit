//! UI layouts (BFLYT) and their animations (BFLAN) to JSON. Both come in
//! `.blarc`/`.bfarc` SARC archives next to a `timg/*.bntx` with the
//! textures.
//!
//! Layout (little endian; every section is `magic[4], u32 size`):
//!
//! ```text
//! header  "FLYT"/"FLAN", u16 BOM, u16 header size, u32 version,
//!         u32 file size, u16 section count
//! lyt1    u8 origin, f32 width, height, f32 max part size (2), name
//! txl1    u16 count, u32 offsets (from +0x0C) -> names      (textures)
//! fnl1    same as txl1                                        (fonts)
//! mat1    u16 count, u32 offsets (from the section) -> name[0x1C], ...
//! pane    +0x08 u8 flags, origin, alpha, mag flags, name[0x18],
//!         user data[8], f32 translate[3], rotate[3], scale[2], size[2]
//!         pan1 (null), pic1, txt1, wnd1, bnd1, prt1, ali1, scr1
//! pic1    +0x54 u32 vertex colours[4], u16 material, u8 uv count
//! txt1    +0x54 u16 length, max length, material, font, u8 alignment,
//!         line alignment, flags, -, f32 italic, u32 text offset,
//!         colours[2], f32 size[2], char space, line space, u32 id offset
//! prt1    +0x54 u32 property count, f32 magnify[2], properties (0x28
//!         each), then the part layout name
//! pas1/pae1  children of the previous pane;  grs1/gre1  of the group
//! grp1    name[0x22], u16 pane count, pane names (0x18 each)
//! usd1    u16 count, entries (0x0C): u32 name, u32 data (from the
//!         entry), u16 count, u8 type (0 string, 1 ints, 2 floats)
//! cnt1    control: u32 name offset, ... (names kept)
//!
//! pat1    u16 order, u16 group count, u32 name, u32 group names (0x24
//!         each), u32 -, i16 start, end frame, u8 child binding
//! pai1    u16 frame count, u8 loop, -, u16 texture count, entry count,
//!         u32 entry table; textures: u32 offsets from +0x14
//! entry   name[0x1C], u8 tag count, u8 target, -, u32 tag offsets
//! tag     magic[4] (FLPA pane SRT, FLVC vertex colour, FLTP texture
//!         pattern, FLTS texture SRT, FLMC material colour, FLVI
//!         visibility, ...), u8 count, -, u32 offsets from the tag
//! curve   u8 index, u8 target, u8 type (1 step, 2 hermite), -, u16 key
//!         count, -, u32 keys (from the curve): hermite (f32 frame,
//!         value, slope); step (f32 frame, u16 value, -)
//! ```

use serde_json::{json, Map, Value};

use crate::error::{Error, Result};

pub fn is_bflyt(d: &[u8]) -> bool {
    d.starts_with(b"FLYT")
}

pub fn is_bflan(d: &[u8]) -> bool {
    d.starts_with(b"FLAN")
}

fn u8_at(d: &[u8], o: usize) -> Option<u8> {
    d.get(o).copied()
}
fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}
fn i16_at(d: &[u8], o: usize) -> Option<i16> {
    u16_at(d, o).map(|v| v as i16)
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn f32_at(d: &[u8], o: usize) -> Option<f32> {
    u32_at(d, o).map(f32::from_bits)
}
fn f32s(d: &[u8], o: usize, n: usize) -> Value {
    json!((0..n)
        .map(|i| f32_at(d, o + 4 * i).unwrap_or(0.0))
        .collect::<Vec<_>>())
}

/// A NUL-terminated string at `o`, at most `max` bytes.
fn cstr(d: &[u8], o: usize, max: usize) -> String {
    let Some(s) = d.get(o..(o + max).min(d.len())) else {
        return String::new();
    };
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    String::from_utf8_lossy(&s[..end]).into_owned()
}

fn rgba(d: &[u8], o: usize) -> Value {
    match d.get(o..o + 4) {
        Some(c) => json!([c[0], c[1], c[2], c[3]]),
        None => Value::Null,
    }
}

struct Header {
    version: u32,
    sections: Vec<(usize, [u8; 4], usize)>,
}

fn header(d: &[u8], magic: &[u8; 4]) -> Result<Header> {
    if !d.starts_with(magic) {
        return Err(Error::Invalid(format!(
            "not a {} file",
            String::from_utf8_lossy(magic)
        )));
    }
    let bad = || Error::Format("layout: truncated header");
    let size = u16_at(d, 6).ok_or_else(bad)? as usize;
    let version = u32_at(d, 8).ok_or_else(bad)?;
    let count = u16_at(d, 0x10).ok_or_else(bad)? as usize;
    let mut sections = Vec::new();
    let mut p = size;
    for _ in 0..count {
        let (Some(m), Some(len)) = (d.get(p..p + 4), u32_at(d, p + 4)) else {
            break;
        };
        let len = len as usize;
        if len < 8 || p + len > d.len() {
            break;
        }
        sections.push((p, m.try_into().unwrap(), len));
        p += len;
    }
    Ok(Header { version, sections })
}

fn version_string(v: u32) -> String {
    format!("{}.{}.{}", v >> 24, (v >> 16) & 0xFF, (v >> 8) & 0xFF)
}

/// Names from a `txl1`/`fnl1` section.
fn name_list(d: &[u8], s: usize) -> Vec<String> {
    let n = u16_at(d, s + 8).unwrap_or(0) as usize;
    let base = s + 0x0C;
    (0..n)
        .filter_map(|i| u32_at(d, base + 4 * i))
        .map(|o| cstr(d, base + o as usize, 256))
        .collect()
}

fn materials(d: &[u8], s: usize) -> Vec<Value> {
    let n = u16_at(d, s + 8).unwrap_or(0) as usize;
    (0..n)
        .filter_map(|i| u32_at(d, s + 0x0C + 4 * i))
        .map(|o| json!({"name": cstr(d, s + o as usize, 0x1C)}))
        .collect()
}

fn utf16(d: &[u8], o: usize, bytes: usize) -> String {
    let Some(raw) = d.get(o..o + bytes) else {
        return String::new();
    };
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

fn user_data(d: &[u8], s: usize) -> Value {
    let n = u16_at(d, s + 8).unwrap_or(0) as usize;
    let mut out = Map::new();
    for i in 0..n {
        let e = s + 0x0C + 0x0C * i;
        let (Some(name), Some(data), Some(count), Some(kind)) = (
            u32_at(d, e),
            u32_at(d, e + 4),
            u16_at(d, e + 8),
            u8_at(d, e + 10),
        ) else {
            break;
        };
        let name = cstr(d, e + name as usize, 256);
        let at = e + data as usize;
        let count = count as usize;
        let v = match kind {
            0 => json!(cstr(d, at, count.max(1))),
            1 => json!((0..count)
                .filter_map(|k| u32_at(d, at + 4 * k).map(|v| v as i32))
                .collect::<Vec<_>>()),
            2 => json!((0..count)
                .filter_map(|k| f32_at(d, at + 4 * k))
                .collect::<Vec<_>>()),
            t => json!({"type": t, "count": count}),
        };
        out.insert(name, v);
    }
    Value::Object(out)
}

fn pane(d: &[u8], s: usize, magic: &[u8; 4], len: usize, ctx: &Ctx) -> Value {
    let kind = match magic {
        b"pan1" => "null",
        b"pic1" => "picture",
        b"txt1" => "text",
        b"wnd1" => "window",
        b"bnd1" => "bounding",
        b"prt1" => "part",
        b"ali1" => "alignment",
        b"scr1" => "scissor",
        _ => "other",
    };
    let flags = u8_at(d, s + 8).unwrap_or(0);
    let mut p = json!({
        "name": cstr(d, s + 0x0C, 0x18),
        "type": kind,
        "visible": flags & 1 != 0,
        "alpha": u8_at(d, s + 0x0A),
        "origin": u8_at(d, s + 9),
        "translate": f32s(d, s + 0x2C, 3),
        "rotate": f32s(d, s + 0x38, 3),
        "scale": f32s(d, s + 0x44, 2),
        "size": f32s(d, s + 0x4C, 2),
    });
    let user = cstr(d, s + 0x24, 8);
    if !user.is_empty() {
        p["user_info"] = json!(user);
    }
    let b = s + 0x54;
    let material = |i: Option<u16>| -> Value {
        i.and_then(|i| ctx.materials.get(i as usize))
            .map(|m| m["name"].clone())
            .unwrap_or(Value::Null)
    };
    match magic {
        b"pic1" => {
            p["vertex_colors"] = json!((0..4).map(|i| rgba(d, b + 4 * i)).collect::<Vec<_>>());
            p["material"] = material(u16_at(d, b + 0x10));
        }
        b"txt1" => {
            let text_len = u16_at(d, b).unwrap_or(0) as usize;
            let text_at = u32_at(d, b + 0x10).unwrap_or(0) as usize;
            let id_at = u32_at(d, b + 0x2C).unwrap_or(0) as usize;
            p["material"] = material(u16_at(d, b + 4));
            p["font"] = u16_at(d, b + 6)
                .and_then(|i| ctx.fonts.get(i as usize))
                .map(|f| json!(f))
                .unwrap_or(Value::Null);
            if text_at != 0 && text_at < len {
                p["text"] = json!(utf16(d, s + text_at, text_len));
            }
            if id_at != 0 && id_at < len {
                p["text_id"] = json!(cstr(d, s + id_at, len - id_at));
            }
            p["colors"] = json!([rgba(d, b + 0x14), rgba(d, b + 0x18)]);
            p["font_size"] = f32s(d, b + 0x1C, 2);
        }
        b"prt1" => {
            let n = u32_at(d, b).unwrap_or(0) as usize;
            p["magnify"] = f32s(d, b + 4, 2);
            p["properties"] = json!((0..n.min(256))
                .map(|i| cstr(d, b + 0x0C + 0x28 * i, 0x18))
                .collect::<Vec<_>>());
            let name_at = b + 0x0C + 0x28 * n;
            if name_at < s + len {
                p["layout"] = json!(cstr(d, name_at, s + len - name_at));
            }
        }
        b"wnd1" => {
            // Content and frame materials follow; keep the first one.
            p["material"] = material(u16_at(d, b + 0x18));
        }
        _ => {}
    }
    p
}

struct Ctx {
    materials: Vec<Value>,
    fonts: Vec<String>,
}

/// A BFLYT as JSON: layout info, textures, fonts, materials, the pane
/// tree, groups, user data and controls.
pub fn bflyt_to_json(d: &[u8]) -> Result<Value> {
    let h = header(d, b"FLYT")?;
    let mut out = json!({"version": version_string(h.version)});
    let mut ctx = Ctx {
        materials: Vec::new(),
        fonts: Vec::new(),
    };
    // Pane tree: a stack of child lists; the last pane of each level is
    // where `pas1` attaches children.
    let mut stack: Vec<Vec<Value>> = vec![Vec::new()];
    let mut groups: Vec<Vec<Value>> = vec![Vec::new()];
    let mut controls = Vec::new();
    let mut last_user: Option<Value> = None;
    for &(s, m, len) in &h.sections {
        match &m {
            b"lyt1" => {
                out["layout"] = json!({
                    "name": cstr(d, s + 0x1C, len.saturating_sub(0x1C)),
                    "centered": u8_at(d, s + 8) == Some(1),
                    "size": f32s(d, s + 0x0C, 2),
                });
            }
            b"txl1" => out["textures"] = json!(name_list(d, s)),
            b"fnl1" => {
                ctx.fonts = name_list(d, s);
                out["fonts"] = json!(ctx.fonts);
            }
            b"mat1" => {
                ctx.materials = materials(d, s);
                out["materials"] = json!(ctx.materials);
            }
            b"pan1" | b"pic1" | b"txt1" | b"wnd1" | b"bnd1" | b"prt1" | b"ali1" | b"scr1" => {
                let p = pane(d, s, &m, len, &ctx);
                stack.last_mut().unwrap().push(p);
            }
            b"usd1" => {
                let u = user_data(d, s);
                // User data belongs to the pane right before it, or to the
                // layout when it comes first.
                match stack.last_mut().and_then(|l| l.last_mut()) {
                    Some(p) => p["user_data"] = u,
                    None => last_user = Some(u),
                }
            }
            b"pas1" => stack.push(Vec::new()),
            b"pae1" => {
                if stack.len() > 1 {
                    let children = stack.pop().unwrap();
                    if let Some(parent) = stack.last_mut().unwrap().last_mut() {
                        parent["children"] = json!(children);
                    }
                }
            }
            b"grp1" => {
                let n = u16_at(d, s + 0x2A).unwrap_or(0) as usize;
                let panes: Vec<String> =
                    (0..n).map(|i| cstr(d, s + 0x2C + 0x18 * i, 0x18)).collect();
                groups
                    .last_mut()
                    .unwrap()
                    .push(json!({"name": cstr(d, s + 8, 0x22), "panes": panes}));
            }
            b"grs1" => groups.push(Vec::new()),
            b"gre1" => {
                if groups.len() > 1 {
                    let children = groups.pop().unwrap();
                    if let Some(parent) = groups.last_mut().unwrap().last_mut() {
                        parent["children"] = json!(children);
                    }
                }
            }
            b"cnt1" => {
                let name_at = u32_at(d, s + 0x0C).unwrap_or(0) as usize;
                if name_at != 0 && name_at < len {
                    controls.push(json!(cstr(d, s + name_at, len - name_at)));
                }
            }
            _ => {}
        }
    }
    while stack.len() > 1 {
        let children = stack.pop().unwrap();
        stack.last_mut().unwrap().extend(children);
    }
    out["panes"] = json!(stack.pop().unwrap());
    out["groups"] = json!(groups.swap_remove(0));
    if !controls.is_empty() {
        out["controls"] = json!(controls);
    }
    if let Some(u) = last_user {
        out["user_data"] = u;
    }
    Ok(out)
}

fn tag_name(m: &[u8]) -> &'static str {
    match m {
        b"FLPA" => "pane_srt",
        b"FLVC" => "vertex_color",
        b"FLTP" => "texture_pattern",
        b"FLTS" => "texture_srt",
        b"FLMC" => "material_color",
        b"FLVI" => "visibility",
        b"FLIM" => "indirect_srt",
        b"FLAC" => "alpha_compare",
        b"FLFS" => "font_shadow",
        b"FLCT" => "per_character_transform",
        b"FLEU" => "user_data",
        b"FLWN" => "window",
        b"FLMA" => "mask",
        b"FLDS" => "drop_shadow",
        b"FLPC" => "procedural_shape",
        b"FLSC" => "state_machine",
        _ => "other",
    }
}

fn curve(d: &[u8], c: usize, textures: &[String], pattern: bool) -> Value {
    let kind = u8_at(d, c + 2).unwrap_or(0);
    let n = u16_at(d, c + 4).unwrap_or(0) as usize;
    let keys_at = c + u32_at(d, c + 8).unwrap_or(0) as usize;
    let size = if kind == 2 { 12 } else { 8 };
    let n = if keys_at + n * size <= d.len() { n } else { 0 };
    let keys: Vec<Value> = match kind {
        2 => (0..n)
            .map(|k| {
                let o = keys_at + 12 * k;
                json!([f32_at(d, o), f32_at(d, o + 4), f32_at(d, o + 8)])
            })
            .collect(),
        _ => (0..n)
            .map(|k| {
                let o = keys_at + 8 * k;
                let v = u16_at(d, o + 4).unwrap_or(0);
                let value = if pattern {
                    textures
                        .get(v as usize)
                        .map(|t| json!(t))
                        .unwrap_or(json!(v))
                } else {
                    json!(v)
                };
                json!([f32_at(d, o), value])
            })
            .collect(),
    };
    json!({
        "index": u8_at(d, c),
        "target": u8_at(d, c + 1),
        "interpolation": match kind { 1 => "step", 2 => "hermite", _ => "constant" },
        "keys": keys,
    })
}

/// A BFLAN as JSON: the tag (name, groups, frame range) and, per pane or
/// material, its animated curves. Hermite keys are `[frame, value, slope]`,
/// step keys `[frame, value]` (texture names for texture patterns).
pub fn bflan_to_json(d: &[u8]) -> Result<Value> {
    let h = header(d, b"FLAN")?;
    let mut out = json!({"version": version_string(h.version)});
    for &(s, m, len) in &h.sections {
        match &m {
            b"pat1" => {
                let groups = u16_at(d, s + 0x0A).unwrap_or(0) as usize;
                let name_at = u32_at(d, s + 0x0C).unwrap_or(0) as usize;
                let groups_at = u32_at(d, s + 0x10).unwrap_or(0) as usize;
                out["tag"] = json!({
                    "name": if name_at != 0 { cstr(d, s + name_at, len.saturating_sub(name_at)) } else { String::new() },
                    "order": u16_at(d, s + 8),
                    "groups": (0..groups).map(|i| cstr(d, s + groups_at + 0x24 * i, 0x24)).collect::<Vec<_>>(),
                    "start": i16_at(d, s + 0x18),
                    "end": i16_at(d, s + 0x1A),
                    "child_binding": u8_at(d, s + 0x1C) == Some(1),
                });
            }
            b"pai1" => {
                let ntex = u16_at(d, s + 0x0C).unwrap_or(0) as usize;
                let nent = u16_at(d, s + 0x0E).unwrap_or(0) as usize;
                let table = s + u32_at(d, s + 0x10).unwrap_or(0) as usize;
                let textures: Vec<String> = (0..ntex)
                    .filter_map(|i| u32_at(d, s + 0x14 + 4 * i))
                    .map(|o| cstr(d, s + 0x14 + o as usize, 256))
                    .collect();
                let mut entries = Vec::new();
                for i in 0..nent {
                    let Some(e) = u32_at(d, table + 4 * i).map(|o| s + o as usize) else {
                        break;
                    };
                    let ntags = u8_at(d, e + 0x1C).unwrap_or(0) as usize;
                    let target = u8_at(d, e + 0x1D);
                    // User data entries add two offsets (tag table, variable
                    // name); the others keep their tag table at +0x20.
                    let (tag_table, variable) = if target == Some(2) {
                        let name_at = e + u32_at(d, e + 0x24).unwrap_or(0) as usize;
                        (
                            e + u32_at(d, e + 0x20).unwrap_or(0) as usize,
                            Some(cstr(d, name_at + 4, 0x40)),
                        )
                    } else {
                        (e + 0x20, None)
                    };
                    let mut tags = Vec::new();
                    for t in 0..ntags {
                        let Some(tg) = u32_at(d, tag_table + 4 * t).map(|o| e + o as usize) else {
                            break;
                        };
                        let magic = d.get(tg..tg + 4).unwrap_or(b"????");
                        let n = u8_at(d, tg + 4).unwrap_or(0) as usize;
                        let pattern = magic == b"FLTP";
                        let curves: Vec<Value> = (0..n)
                            .filter_map(|k| u32_at(d, tg + 8 + 4 * k))
                            .map(|o| curve(d, tg + o as usize, &textures, pattern))
                            .collect();
                        tags.push(json!({
                            "tag": String::from_utf8_lossy(magic),
                            "kind": tag_name(magic),
                            "curves": curves,
                        }));
                    }
                    let mut entry = json!({
                        "name": cstr(d, e, 0x1C),
                        "target": match target { Some(0) => "pane", Some(1) => "material", Some(2) => "user_data", _ => "other" },
                        "tags": tags,
                    });
                    if let Some(v) = variable {
                        entry["variable"] = json!(v);
                    }
                    entries.push(entry);
                }
                out["frames"] = json!(u16_at(d, s + 8));
                out["loop"] = json!(u8_at(d, s + 0x0A) == Some(1));
                out["textures"] = json!(textures);
                out["entries"] = json!(entries);
            }
            _ => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(magic: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut s = magic.to_vec();
        s.extend_from_slice(&((body.len() + 8) as u32).to_le_bytes());
        s.extend_from_slice(body);
        s
    }

    fn file(magic: &[u8; 4], sections: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = sections.concat();
        let mut d = magic.to_vec();
        d.extend_from_slice(&0xFEFFu16.to_le_bytes());
        d.extend_from_slice(&0x14u16.to_le_bytes());
        d.extend_from_slice(&0x0900_0000u32.to_le_bytes());
        d.extend_from_slice(&((body.len() + 0x14) as u32).to_le_bytes());
        d.extend_from_slice(&(sections.len() as u16).to_le_bytes());
        d.resize(0x14, 0);
        d.extend_from_slice(&body);
        d
    }

    fn pane_body(name: &str, extra: &[u8]) -> Vec<u8> {
        let mut b = vec![1, 4, 255, 0];
        let mut n = name.as_bytes().to_vec();
        n.resize(0x18, 0);
        b.extend_from_slice(&n);
        b.extend_from_slice(&[0; 8]);
        for v in [1.0f32, 2.0, 0.0, 0.0, 0.0, 90.0, 1.0, 1.0, 64.0, 32.0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(extra);
        b
    }

    #[test]
    fn reads_pane_tree_and_text() {
        let mut txl = Vec::new();
        txl.extend_from_slice(&1u16.to_le_bytes());
        txl.extend_from_slice(&[0, 0]);
        txl.extend_from_slice(&4u32.to_le_bytes());
        txl.extend_from_slice(b"Icon^s\0\0");
        // txt1: text "Hi" stored right after the fixed fields.
        let mut t = Vec::new();
        t.extend_from_slice(&4u16.to_le_bytes()); // length (bytes)
        t.extend_from_slice(&4u16.to_le_bytes());
        t.extend_from_slice(&[0, 0, 0, 0]); // material, font
        t.extend_from_slice(&[1, 0, 0, 0]);
        t.extend_from_slice(&0f32.to_le_bytes());
        let text_at = 0x54 + 0x38;
        t.extend_from_slice(&(text_at as u32).to_le_bytes());
        t.resize(0x38, 0);
        t.extend_from_slice(&[b'H', 0, b'i', 0, 0, 0]);
        let d = file(
            b"FLYT",
            &[
                section(b"txl1", &txl),
                section(b"pan1", &pane_body("RootPane", &[])),
                section(b"pas1", &[]),
                section(b"txt1", &pane_body("T_Title", &t)),
                section(b"pae1", &[]),
            ],
        );
        let v = bflyt_to_json(&d).unwrap();
        assert_eq!(v["version"], "9.0.0");
        assert_eq!(v["textures"][0], "Icon^s");
        let root = &v["panes"][0];
        assert_eq!(root["name"], "RootPane");
        assert_eq!(root["rotate"][2], 90.0);
        let text = &root["children"][0];
        assert_eq!(text["type"], "text");
        assert_eq!(text["text"], "Hi");
        assert_eq!(text["size"], json!([64.0, 32.0]));
    }

    #[test]
    fn reads_animation_curves() {
        // pai1 with one entry, one FLVC tag, one hermite curve of 2 keys.
        let mut b = Vec::new();
        b.extend_from_slice(&10u16.to_le_bytes()); // frames
        b.extend_from_slice(&[1, 0]); // loop
        b.extend_from_slice(&0u16.to_le_bytes()); // textures
        b.extend_from_slice(&1u16.to_le_bytes()); // entries
        b.extend_from_slice(&0x14u32.to_le_bytes()); // entry table
        b.extend_from_slice(&0x18u32.to_le_bytes()); // entry 0
        let mut e = b"P_Bg".to_vec();
        e.resize(0x1C, 0);
        e.extend_from_slice(&[1, 0, 0, 0]);
        e.extend_from_slice(&0x24u32.to_le_bytes());
        let mut tag = b"FLVC".to_vec();
        tag.extend_from_slice(&[1, 0, 0, 0]);
        tag.extend_from_slice(&0x0Cu32.to_le_bytes());
        tag.extend_from_slice(&[0x10, 0, 2, 0]);
        tag.extend_from_slice(&2u16.to_le_bytes());
        tag.extend_from_slice(&[0, 0]);
        tag.extend_from_slice(&0x0Cu32.to_le_bytes());
        for v in [0.0f32, 255.0, 0.0, 10.0, 0.0, 0.0] {
            tag.extend_from_slice(&v.to_le_bytes());
        }
        e.extend_from_slice(&tag);
        b.extend_from_slice(&e);
        let d = file(b"FLAN", &[section(b"pai1", &b)]);
        let v = bflan_to_json(&d).unwrap();
        assert_eq!(v["frames"], 10);
        assert_eq!(v["loop"], true);
        let c = &v["entries"][0]["tags"][0];
        assert_eq!(v["entries"][0]["name"], "P_Bg");
        assert_eq!(c["kind"], "vertex_color");
        assert_eq!(c["curves"][0]["interpolation"], "hermite");
        assert_eq!(c["curves"][0]["keys"][1], json!([10.0, 0.0, 0.0]));
    }
}
