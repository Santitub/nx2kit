//! `.buil` UI layouts (Layout2, `Nintendo.Ui.ResModels.LayoutResData` in a
//! [`bffh`] container) to JSON. OoT keeps them in
//! `UI/Layout2Archive/*.blarc` (SARC), with the textures in a `.bntx` of
//! the same name.
//!
//! ```text
//! root      "UIL\0", +0x08 u32 version (0xCE), +0x18 u64 name,
//!           +0x20 8 dictionaries (0x20 each): panes, material bindings,
//!           pictures, texts, alignments, parts, captures, scissors;
//!           +0x130 array of material pointers, +0x140 dictionary of
//!           states (animations), +0x200 f32 width, height
//! dict      u64 keys (string pointers), u64 values (pointers),
//!           u64 hashes, u32 count, u32 element size
//! pane      f32 margin[4] (left, right, top, bottom), f32 scale[2],
//!           f32 rotation (z, radians), f32 translate[2], u32 ?,
//!           i32 parent index, f32 size[2], u32 end of the subtree,
//!           u32 flags (bit 0: visible), u16 material binding, u16 ?,
//!           u16 capture, u16 index in the dictionary of its type
//! binding   +0x14 u32 first material; it uses up to the next binding's
//! material  array of texture maps, ..., +0x78 u64 shader name
//! texmap    u8 wrap s, wrap t, min filter, mag filter, u32 0, u64 name
//! text      u64 font, f32 font size[2], u64 text id, u64 text
//! part      u64 layout name
//! state     u64 -> { u64 name, array of tracks, ..., +0x5C u32 frames }
//! ```
//!
//! Worked out from the 164 layouts of OoT; there is no public
//! description. Pane origins (in the flags) and the animation tracks are
//! not decoded yet.

use serde_json::{json, Map, Value};

use crate::bffh::{self, array};
use crate::bytes::Reader;
use crate::error::{Error, Result};

const CLASS: &str = "LayoutResData";
const PANE_SIZE: usize = 0x44;
const KINDS: [&str; 8] = [
    "null",
    "material",
    "picture",
    "text",
    "alignment",
    "part",
    "capture",
    "scissor",
];

pub fn is_buil(d: &[u8]) -> bool {
    bffh::is_bffh(d) && Reader::le(d).cstr(0x28).is_some_and(|c| c.ends_with(CLASS))
}

fn ptr_str(r: &Reader, o: usize) -> Result<String> {
    let p = r.u64(o)? as usize;
    r.cstr(p).ok_or(Error::Format("buil: bad string pointer"))
}

/// (key, value pointer) pairs of a dictionary.
fn dict(r: &Reader, o: usize) -> Result<Vec<(String, usize)>> {
    let keys = r.u64(o)? as usize;
    let values = r.u64(o + 8)? as usize;
    let n = r.u32(o + 0x18)? as usize;
    if n > 1 << 16 {
        return Err(Error::Format("buil: bad dictionary"));
    }
    (0..n)
        .map(|i| Ok((ptr_str(r, keys + 8 * i)?, r.u64(values + 8 * i)? as usize)))
        .collect()
}

fn f32s(r: &Reader, o: usize, n: usize) -> Result<Vec<f32>> {
    (0..n).map(|i| r.f32(o + 4 * i)).collect()
}

/// The render materials: textures (with wrap and filter modes) and shader.
fn materials(r: &Reader, root: usize) -> Result<Vec<Value>> {
    let (off, n, _) = array(r, root + 0x130)?;
    (0..n)
        .map(|i| {
            let m = r.u64(off + 8 * i)? as usize;
            let (to, tn, _) = array(r, m)?;
            let textures = (0..tn)
                .map(|k| {
                    let t = r.u64(to + 8 * k)? as usize;
                    let b = r.bytes(t, 4)?;
                    Ok(json!({
                        "name": ptr_str(r, t + 8)?,
                        "wrap": [b[0], b[1]],
                        "filter": [b[2], b[3]],
                    }))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(json!({
                "index": i,
                "shader": ptr_str(r, m + 0x78).unwrap_or_default(),
                "textures": textures,
            }))
        })
        .collect()
}

pub fn to_json(d: &[u8]) -> Result<Value> {
    let c = bffh::parse(d)?;
    if !c.class.ends_with(CLASS) {
        return Err(Error::Format("BFFH: not a UI layout"));
    }
    let r = Reader::le(d);
    let root = c.root;
    if r.bytes(root, 4)? != b"UIL\0" {
        return Err(Error::Format("buil: bad root"));
    }
    let dicts = (0..8)
        .map(|i| dict(&r, root + 0x20 + 0x20 * i))
        .collect::<Result<Vec<_>>>()?;
    let mats = materials(&r, root)?;
    // First material of each binding; a binding uses up to the next one.
    let firsts = dicts[1]
        .iter()
        .map(|(_, p)| r.u32(p + 0x14).map(|v| v as usize))
        .collect::<Result<Vec<_>>>()?;

    let panes = &dicts[0];
    let mut nodes: Vec<Map<String, Value>> = Vec::with_capacity(panes.len());
    let mut parents = Vec::with_capacity(panes.len());
    for (name, p) in panes {
        let p = *p;
        r.bytes(p, PANE_SIZE)?;
        let kind = (2..8)
            .find(|&k| dicts[k].iter().any(|(n, _)| n == name))
            .unwrap_or(0);
        let flags = r.u32(p + 0x38)?;
        let mut o = Map::new();
        o.insert("name".into(), json!(name));
        o.insert("type".into(), json!(KINDS[kind]));
        o.insert("visible".into(), json!(flags & 1 != 0));
        o.insert("flags".into(), json!(format!("{flags:08x}")));
        o.insert("translate".into(), json!(f32s(&r, p + 0x1C, 2)?));
        o.insert("rotate".into(), json!(r.f32(p + 0x18)?.to_degrees()));
        o.insert("scale".into(), json!(f32s(&r, p + 0x10, 2)?));
        o.insert("size".into(), json!(f32s(&r, p + 0x2C, 2)?));
        let margin = f32s(&r, p, 4)?;
        if margin.iter().any(|&m| m != 0.0) {
            o.insert("margin".into(), json!(margin));
        }
        let binding = r.u16(p + 0x3C)? as usize;
        if let Some(&first) = firsts.get(binding) {
            let end = firsts.get(binding + 1).copied().unwrap_or(mats.len());
            o.insert("material".into(), json!(dicts[1][binding].0));
            o.insert(
                "materials".into(),
                json!((first..end.max(first)).collect::<Vec<_>>()),
            );
            let textures: Vec<&Value> = mats
                .get(first..end.min(mats.len()).max(first))
                .unwrap_or_default()
                .iter()
                .flat_map(|m| m["textures"].as_array().into_iter().flatten())
                .map(|t| &t["name"])
                .collect();
            if !textures.is_empty() {
                o.insert("textures".into(), json!(textures));
            }
        }
        let index = r.u16(p + 0x42)? as usize;
        let rec = dicts[kind]
            .get(index)
            .filter(|(n, _)| n == name)
            .or_else(|| dicts[kind].iter().find(|(n, _)| n == name))
            .map(|(_, p)| *p);
        match (kind, rec) {
            (3, Some(t)) => {
                o.insert("font".into(), json!(ptr_str(&r, t)?));
                o.insert("font_size".into(), json!(f32s(&r, t + 8, 2)?));
                let text = ptr_str(&r, t + 0x18)?;
                if !text.is_empty() {
                    o.insert("text".into(), json!(text));
                }
                let id = ptr_str(&r, t + 0x10)?;
                if !id.is_empty() {
                    o.insert("text_id".into(), json!(id));
                }
            }
            (5, Some(t)) => {
                o.insert("layout".into(), json!(ptr_str(&r, t)?));
            }
            _ => {}
        }
        nodes.push(o);
        parents.push(r.i32(p + 0x28)?);
    }

    // Children follow their parent, so a reverse pass nests every pane.
    let mut children: Vec<Vec<Value>> = vec![Vec::new(); nodes.len()];
    let mut tops = Vec::new();
    for i in (0..nodes.len()).rev() {
        let mut node = std::mem::take(&mut nodes[i]);
        let mut kids = std::mem::take(&mut children[i]);
        if !kids.is_empty() {
            kids.reverse();
            node.insert("children".into(), Value::Array(kids));
        }
        match usize::try_from(parents[i]) {
            Ok(pi) if pi < i => children[pi].push(Value::Object(node)),
            _ => tops.push(Value::Object(node)),
        }
    }
    tops.reverse();

    let mut textures: Vec<&str> = Vec::new();
    for t in mats
        .iter()
        .flat_map(|m| m["textures"].as_array().into_iter().flatten())
    {
        let n = t["name"].as_str().unwrap_or_default();
        if !textures.contains(&n) {
            textures.push(n);
        }
    }
    let mut fonts: Vec<String> = Vec::new();
    for (_, t) in &dicts[3] {
        let f = ptr_str(&r, *t)?;
        if !fonts.contains(&f) {
            fonts.push(f);
        }
    }
    let states = dict(&r, root + 0x140)?
        .into_iter()
        .map(|(name, p)| {
            let inner = r.u64(p)? as usize;
            let (_, tracks, _) = array(&r, inner + 8)?;
            Ok(json!({
                "name": name,
                "frames": r.u32(inner + 0x5C)?,
                "tracks": tracks,
            }))
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(json!({
        "name": ptr_str(&r, root + 0x18)?,
        "version": r.u32(root + 8)?,
        "size": f32s(&r, root + 0x200, 2)?,
        "textures": textures,
        "fonts": fonts,
        "materials": mats,
        "panes": tops,
        "states": states,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A layout with one pane: header, root, dictionary and strings.
    fn sample() -> Vec<u8> {
        let mut d = vec![0u8; 0x3A0];
        let put = |d: &mut Vec<u8>, o: usize, b: &[u8]| d[o..o + b.len()].copy_from_slice(b);
        put(&mut d, 0, b"BFFH");
        put(&mut d, 0x10, &0xA8u64.to_le_bytes());
        put(&mut d, 0x1C, &0x28u32.to_le_bytes());
        put(&mut d, 0x20, &0x100u64.to_le_bytes());
        put(&mut d, 0x28, b"Nintendo.Ui.ResModels.LayoutResData");
        let root = 0x100;
        put(&mut d, root, b"UIL\0");
        put(&mut d, root + 8, &0xCEu32.to_le_bytes());
        put(&mut d, root + 0x18, &0x388u64.to_le_bytes());
        put(&mut d, root + 0x20, &0x330u64.to_le_bytes());
        put(&mut d, root + 0x28, &0x338u64.to_le_bytes());
        put(&mut d, root + 0x38, &1u32.to_le_bytes());
        put(&mut d, root + 0x200, &3840f32.to_le_bytes());
        put(&mut d, root + 0x204, &2160f32.to_le_bytes());
        put(&mut d, 0x330, &0x38Du64.to_le_bytes());
        put(&mut d, 0x338, &0x340u64.to_le_bytes());
        let pane = 0x340;
        for (o, v) in [
            (0x10, 1.0f32),
            (0x14, 1.0),
            (0x1C, 10.0),
            (0x20, 20.0),
            (0x2C, 100.0),
            (0x30, 50.0),
        ] {
            put(&mut d, pane + o, &v.to_le_bytes());
        }
        put(&mut d, pane + 0x28, &(-1i32).to_le_bytes());
        put(&mut d, pane + 0x38, &1u32.to_le_bytes());
        put(&mut d, pane + 0x3C, &[0xFF; 6]);
        put(&mut d, 0x388, b"Test\0RootPane\0");
        d
    }

    #[test]
    fn reads_a_layout() {
        let d = sample();
        assert!(is_buil(&d));
        let j = to_json(&d).unwrap();
        assert_eq!(j["name"], "Test");
        assert_eq!(j["size"], json!([3840.0, 2160.0]));
        let p = &j["panes"][0];
        assert_eq!(p["name"], "RootPane");
        assert_eq!(p["type"], "null");
        assert_eq!(p["visible"], true);
        assert_eq!(p["translate"], json!([10.0, 20.0]));
        assert_eq!(p["size"], json!([100.0, 50.0]));
        assert!(p.get("material").is_none());
    }

    #[test]
    fn rejects_other_data() {
        assert!(to_json(b"BFFH").is_err());
        assert!(!is_buil(b"UIL\0"));
    }
}
