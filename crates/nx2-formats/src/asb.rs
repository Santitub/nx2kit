//! ASB animation sequences (version 0x41B, Ocarina of Time): the graph
//! that turns AS commands (`Act_Angry_Wait`, ...) into animations through
//! selectors, blenders, sequences and frame controllers, as JSON.
//!
//! ```text
//! header   "ASB ", u32 version, +0x08 name, then (count, offset) pairs:
//!          commands (0x30), elements (0x24), events, partials (0x10),
//!          attachments (0x18) + index array, blackboard, string pool,
//!          enum relocations, states, float-property-ex, bone blends,
//!          partial skeletons, pool size, transitions, tags, external
//!          actions, EXB, transition groups, material blends (0x80 bytes)
//! command  name, tags*, Prop<float>, u32 debug, Prop<int> interpolation,
//!          GUID, u16 element
//! element  u16 type, u8 attachments, u8 no-state-end, tags*, params*,
//!          u16 float-ex index, count, u16 attachment base, external
//!          action, GUID
//! params   fixed fields of the type, then the plugs: six (count, base)
//!          byte pairs (states, unknown, children, EXB, events, frame
//!          controllers) and one u32 offset per plug
//! Prop<T>  u32 flags + value: literal when bit 31 is clear, else an EXB
//!          expression (0x81000000), a calc cache (bit 30), command data
//!          (bit 25) or a blackboard entry (bits 26-27: vec3 component)
//! ```
//!
//! Sections reverse engineered on OoT (semantics partly unknown; dumped
//! with neutral field names):
//!
//! ```text
//! states (slot 17)       u32 count + 0x60-byte records: u16 a, u16 b,
//!                        u32 n, 8 bytes, then up to four 0x14-byte
//!                        conditions (u16 kind, u16 op, Prop, u32 value)
//! transitions (slot 25)  u32 count, u32 ?, then (u32 n, i32 group,
//!                        u32 offset) lists of 0x20-byte records: u32
//!                        from, u32 to (not element indices), u32 kind
//!                        (low byte 0 int, 1 bool?, 2 float, 3 ?),
//!                        string property, Prop flags, value, two u32
//! float-property-ex (18, count 19) 0x20 bytes: eight f32 (the second
//!                        looks like a step, the last two a range)
//! transition groups (30) u32 count + offsets to (u32 n, n u32) lists
//! EXB (29)               the AINB expression block (`EXB `, version 3)
//! ```
//!
//! Strings are offsets into the pool. Layout after the EPD wiki and the
//! TotK tools of dt-12345 (version 0x417), checked against every OoT file.

use serde_json::{json, Map, Value};

use crate::bytes::Reader;
use crate::error::{Error, Result};

pub const VERSION: u32 = 0x41B;

pub fn is_asb(d: &[u8]) -> bool {
    d.starts_with(b"ASB ")
}

#[derive(Clone, Copy, PartialEq)]
enum K {
    Str,
    Float,
    Int,
    Bool,
    U32,
    Tags,
}

/// (type, name, fixed parameter size, fields).
type Spec = (
    u16,
    &'static str,
    usize,
    &'static [(&'static str, usize, K)],
);

const SPECS: &[Spec] = &[
    (
        1,
        "FloatSelector",
        0x14,
        &[
            ("value", 0, K::Float),
            ("slot_sync", 8, K::Bool),
            ("select_timing", 0x10, K::U32),
        ],
    ),
    (
        2,
        "StringSelector",
        0x14,
        &[
            ("value", 0, K::Str),
            ("slot_sync", 8, K::Bool),
            ("select_timing", 0x10, K::U32),
        ],
    ),
    (
        3,
        "SkeletalAnimation",
        0x20,
        &[
            ("animation", 0, K::Str),
            ("unknown1", 8, K::U32),
            ("unknown2", 0xC, K::U32),
            ("mirror", 0x10, K::Bool),
            ("mirror_offset", 0x18, K::Float),
        ],
    ),
    (4, "State", 0, &[]),
    (5, "StateEnd", 0, &[]),
    (
        6,
        "OneDimensionalBlender",
        0x0C,
        &[("weight", 0, K::Float), ("easing", 8, K::U32)],
    ),
    (
        7,
        "Sequential",
        0x18,
        &[
            ("loop", 0, K::Bool),
            ("loop_count", 8, K::Int),
            ("select_next_frame", 0x10, K::Bool),
        ],
    ),
    (
        8,
        "IntSelector",
        0x14,
        &[
            ("value", 0, K::Int),
            ("slot_sync", 8, K::Bool),
            ("select_timing", 0x10, K::U32),
        ],
    ),
    (9, "Simultaneous", 0x04, &[("state_end", 0, K::U32)]),
    (10, "Event", 0x04, &[("unknown", 0, K::U32)]),
    (
        11,
        "MaterialAnimation",
        0x14,
        &[
            ("material_blend", 0, K::U32),
            ("animation", 4, K::Str),
            ("reset_on_state_end", 0xC, K::Bool),
        ],
    ),
    (
        12,
        "FrameController",
        0x78,
        &[
            ("rate", 0, K::Float),
            ("start_frame", 8, K::Float),
            ("frame_count", 0x10, K::Float),
            ("loop_mode", 0x18, K::U32),
            ("kill_loop", 0x1C, K::Bool),
            ("reverse", 0x24, K::Bool),
            ("loop_count", 0x2C, K::Int),
            ("loop_count_random", 0x34, K::Int),
            ("slot_sync_random", 0x3C, K::Bool),
            ("seek_percent", 0x44, K::Float),
            ("seek_frame", 0x4C, K::Float),
            ("end_frame", 0x54, K::Float),
            ("end_frame_mode", 0x5C, K::U32),
            ("unknown1", 0x60, K::Float),
            ("unknown2", 0x68, K::Bool),
            ("seek_debug", 0x70, K::Bool),
        ],
    ),
    (
        13,
        "DummyAnimation",
        0x10,
        &[("frame_count", 0, K::Float), ("loop", 8, K::Bool)],
    ),
    (
        14,
        "RandomSelector",
        0x20,
        &[
            ("judge_timing", 0, K::U32),
            ("slot_sync", 4, K::Bool),
            ("history", 0xC, K::Int),
            ("unknown", 0x14, K::Float),
            ("select_timing", 0x1C, K::U32),
        ],
    ),
    (15, "StateEnd", 0, &[]),
    (16, "PreviousTagSelector", 0x04, &[("unknown", 0, K::U32)]),
    (
        17,
        "BonePositionSelector",
        0x20,
        &[
            ("bone1", 0, K::Str),
            ("bone2", 8, K::Str),
            ("axis", 0x10, K::U32),
            ("select_timing", 0x14, K::U32),
            ("slot_sync", 0x18, K::Bool),
        ],
    ),
    (
        18,
        "BoneVisibilityAnimation",
        0x20,
        &[
            ("animation", 0, K::Str),
            ("reset_on_state_end", 8, K::Bool),
            ("mirror", 0x10, K::Bool),
            ("mirror_offset", 0x18, K::Float),
        ],
    ),
    (
        19,
        "InitialFrame",
        0x34,
        &[
            ("mode", 0, K::U32),
            ("tags", 4, K::Tags),
            ("share_by_anim", 8, K::Bool),
            ("bone1", 0x10, K::Str),
            ("bone2", 0x18, K::Str),
            ("axis", 0x20, K::U32),
            ("random", 0x24, K::Bool),
            ("slot_sync_random", 0x2C, K::Bool),
        ],
    ),
    (
        20,
        "BoneBlender",
        0x1C,
        &[
            ("bone_blend", 0, K::Str),
            ("sync_child", 8, K::U32),
            ("blend_value", 0xC, K::Float),
            ("blend_mode", 0x14, K::U32),
            ("state_end", 0x18, K::U32),
        ],
    ),
    (
        21,
        "BoolSelector",
        0x14,
        &[
            ("value", 0, K::Bool),
            ("slot_sync", 8, K::Bool),
            ("select_timing", 0x10, K::U32),
        ],
    ),
    (22, "Alert", 0x08, &[("message", 0, K::Str)]),
    (23, "SubtractAnimation", 0, &[]),
    (24, "ShapeAnimation", 0x08, &[("animation", 0, K::Str)]),
    (25, "Unknown25", 0, &[]),
    (
        26,
        "TwoDimensionalBlender",
        0x18,
        &[
            ("weight0", 0, K::Float),
            ("weight1", 8, K::Float),
            ("key_frames", 0x10, K::U32),
            ("key_data", 0x14, K::U32),
        ],
    ),
    (
        27,
        "Unknown27",
        0x18,
        &[
            ("bone1", 0, K::Str),
            ("bone2", 8, K::Str),
            ("value", 0x10, K::Float),
        ],
    ),
];

const BB_TYPES: [&str; 7] = ["string", "int", "uint", "float", "bool", "vec3", "pointer"];

struct Asb<'a> {
    r: Reader<'a>,
    h: [u32; 32],
    /// Blackboard names per type (`BB_TYPES` order).
    bb: Vec<Vec<String>>,
}

impl Asb<'_> {
    fn u32(&self, o: usize) -> Result<u32> {
        self.r.u32(o)
    }
    fn at(&self, i: usize) -> usize {
        self.h[i] as usize
    }
    fn str(&self, off: u32) -> Result<String> {
        let o = self.at(15) + off as usize;
        self.r
            .cstr(o)
            .ok_or(Error::Format("ASB: bad string offset"))
    }
    fn guid(&self, o: usize) -> Result<String> {
        let b = self.r.bytes(o, 16)?;
        let a = u32::from_le_bytes(b[0..4].try_into().unwrap());
        let x = u16::from_le_bytes(b[4..6].try_into().unwrap());
        let y = u16::from_le_bytes(b[6..8].try_into().unwrap());
        let tail: String = b[10..].iter().map(|v| format!("{v:02x}")).collect();
        Ok(format!(
            "{a:08x}-{x:04x}-{y:04x}-{:02x}{:02x}-{tail}",
            b[8], b[9]
        ))
    }
    /// `u32 count` + count string offsets at `o` (0 / !0 = none).
    fn str_array(&self, o: u32) -> Result<Vec<String>> {
        if o == 0 || o == u32::MAX {
            return Ok(Vec::new());
        }
        let o = o as usize;
        let n = self.u32(o)? as usize;
        if n > 0x10000 {
            return Err(Error::Format("ASB: bad string array"));
        }
        (0..n).map(|i| self.str(self.u32(o + 4 + 4 * i)?)).collect()
    }

    fn literal(&self, o: usize, k: K) -> Result<Value> {
        Ok(match k {
            K::Str => json!(self.str(self.u32(o)?)?),
            K::Float => json!(self.r.f32(o)?),
            K::Int => json!(self.r.i32(o)?),
            K::Bool => json!(self.u32(o)? != 0),
            K::U32 | K::Tags => json!(self.u32(o)?),
        })
    }

    /// A `Prop<T>` at `o`: the literal, or where the value comes from.
    fn prop(&self, o: usize, k: K) -> Result<Value> {
        let flags = self.u32(o)?;
        let value = self.literal(o + 4, k);
        if flags & 0x8000_0000 == 0 {
            return value;
        }
        let idx = (flags & 0xFFFF) as usize;
        let mut src = Map::new();
        if flags & 0x8100_0000 == 0x8100_0000 {
            src.insert("expression".into(), json!(idx));
        } else if k == K::Float && flags & 0x4000_0000 != 0 {
            src.insert("calc".into(), json!(idx));
        } else if flags & 0x0200_0000 != 0 {
            let what = match idx {
                0 => "normalized_frame".to_string(),
                1 | 2 => "random".to_string(),
                4 => "fade_in_frame".to_string(),
                n => format!("command_data_{n}"),
            };
            src.insert("command_data".into(), json!(what));
        } else {
            let comp = (flags >> 26) & 3;
            let (ty, field) = match k {
                K::Str => (0, None),
                K::Int => (1, None),
                K::Bool => (4, None),
                K::Float if comp != 0 => (5, Some(["x", "y", "z"][comp as usize - 1])),
                _ => (3, None),
            };
            let name = self.bb[ty]
                .get(idx)
                .cloned()
                .unwrap_or_else(|| format!("#{idx}"));
            src.insert(
                "blackboard".into(),
                json!(match field {
                    Some(f) => format!("{name}.{f}"),
                    None => name,
                }),
            );
        }
        if let Ok(v) = value {
            src.insert("default".into(), v);
        }
        Ok(Value::Object(src))
    }

    fn blackboard(&self) -> Result<(Vec<Vec<String>>, Value)> {
        let o = self.at(14);
        let mut names = vec![Vec::new(); 7];
        let mut out = Map::new();
        if o == 0 {
            return Ok((names, Value::Object(out)));
        }
        let hdr: Vec<(usize, usize, usize)> = (0..7)
            .map(|t| {
                Ok((
                    self.r.u16(o + 8 * t)? as usize,
                    self.r.u16(o + 8 * t + 2)? as usize,
                    self.r.u16(o + 8 * t + 4)? as usize,
                ))
            })
            .collect::<Result<_>>()?;
        let total: usize = hdr.iter().map(|h| h.0).sum();
        let values = o + 0x38 + 4 * total;
        for (t, &(count, base, voff)) in hdr.iter().enumerate() {
            let mut list = Vec::new();
            for k in 0..count {
                let flags = self.u32(o + 0x38 + 4 * (base + k))?;
                let name = self.str(flags & 0xFF_FFFF)?;
                let v = values + voff;
                let value = match t {
                    0 => json!(self.str(self.u32(v + 4 * k)?)?),
                    1 => json!(self.r.i32(v + 4 * k)?),
                    2 => json!(self.u32(v + 4 * k)?),
                    3 => json!(self.r.f32(v + 4 * k)?),
                    4 => json!(self.u32(v + 4 * k)? != 0),
                    5 => json!([
                        self.r.f32(v + 12 * k)?,
                        self.r.f32(v + 12 * k + 4)?,
                        self.r.f32(v + 12 * k + 8)?
                    ]),
                    _ => Value::Null,
                };
                names[t].push(name.clone());
                list.push(json!({"name": name, "value": value}));
            }
            if !list.is_empty() {
                out.insert(BB_TYPES[t].into(), Value::Array(list));
            }
        }
        Ok((names, Value::Object(out)))
    }

    fn element(&self, i: usize) -> Result<Value> {
        let o = self.at(6) + i * 0x24;
        let ty = self.r.u16(o)?;
        let body = self.u32(o + 8)? as usize;
        let spec = SPECS.iter().find(|s| s.0 == ty);
        let mut e = Map::new();
        e.insert("index".into(), json!(i));
        e.insert(
            "type".into(),
            json!(spec.map_or_else(|| format!("Type{ty}"), |s| s.1.to_string())),
        );
        let tags = self.str_array(self.u32(o + 4)?)?;
        if !tags.is_empty() {
            e.insert("tags".into(), json!(tags));
        }
        e.insert("guid".into(), json!(self.guid(o + 0x14)?));
        let Some(&(_, _, fixed, fields)) = spec else {
            return Ok(Value::Object(e));
        };
        if body == 0 {
            return Ok(Value::Object(e));
        }
        let mut params = Map::new();
        for &(name, off, k) in fields {
            let v = match k {
                K::U32 => json!(self.u32(body + off)?),
                K::Tags => json!(self.str_array(self.u32(body + off)?)?),
                _ => self.prop(body + off, k)?,
            };
            params.insert(name.into(), v);
        }
        if !params.is_empty() {
            e.insert("params".into(), Value::Object(params));
        }

        // Plugs.
        let p = body + fixed;
        let hdr = self.r.bytes(p, 12)?;
        let mut slot = p + 12;
        let mut next = |n: u8| -> Result<Vec<usize>> {
            let v = (0..n as usize)
                .map(|j| Ok(self.u32(slot + 4 * j)? as usize))
                .collect::<Result<Vec<_>>>()?;
            slot += 4 * n as usize;
            Ok(v)
        };
        let states = next(hdr[0])?;
        let unknown = next(hdr[2])?;
        let children = next(hdr[4])?;
        let exb = next(hdr[6])?;
        let events = next(hdr[8])?;
        let frames = next(hdr[10])?;
        let u32s = |v: &[usize]| -> Result<Vec<u32>> { v.iter().map(|&x| self.u32(x)).collect() };
        if !states.is_empty() {
            e.insert("states".into(), json!(u32s(&states)?));
        }
        if !unknown.is_empty() {
            e.insert("unknown_plugs".into(), json!(u32s(&unknown)?));
        }
        if !children.is_empty() {
            let n = children.len();
            let list = children
                .iter()
                .enumerate()
                .map(|(j, &c)| self.child(ty, c, j, n))
                .collect::<Result<Vec<_>>>()?;
            e.insert("children".into(), Value::Array(list));
        }
        if !exb.is_empty() {
            let list = exb
                .iter()
                .map(|&x| Ok(json!([self.r.i32(x)?, self.u32(x + 4)?])))
                .collect::<Result<Vec<_>>>()?;
            e.insert("exb".into(), Value::Array(list));
        }
        if !events.is_empty() {
            e.insert("events".into(), json!(u32s(&events)?));
        }
        if !frames.is_empty() {
            e.insert("frame_controllers".into(), json!(u32s(&frames)?));
        }
        Ok(Value::Object(e))
    }

    fn child(&self, ty: u16, c: usize, j: usize, n: usize) -> Result<Value> {
        Ok(match ty {
            1 | 17 if j + 1 == n => json!({"default": true, "node": self.u32(c + 16)?}),
            1 | 6 | 17 => json!({
                "min": self.prop(c, K::Float)?,
                "max": self.prop(c + 8, K::Float)?,
                "node": self.u32(c + 16)?,
            }),
            2 => json!({"value": self.prop(c, K::Str)?, "node": self.u32(c + 8)?}),
            8 => json!({"value": self.prop(c, K::Int)?, "node": self.u32(c + 8)?}),
            14 => json!({"weight": self.prop(c, K::Float)?, "node": self.u32(c + 8)?}),
            16 => json!({"tags": self.str_array(self.u32(c)?)?, "node": self.u32(c + 4)?}),
            21 => json!({"condition": j == 0, "node": self.u32(c)?}),
            _ => json!({"node": self.u32(c)?}),
        })
    }

    fn command(&self, i: usize) -> Result<Value> {
        let o = self.at(4) + i * 0x30;
        let mut c = json!({
            "name": self.str(self.u32(o)?)?,
            "node": self.r.u16(o + 0x2C)?,
            "blend_frames": self.prop(o + 8, K::Float)?,
            "interpolation": self.prop(o + 0x14, K::Int)?,
            "guid": self.guid(o + 0x1C)?,
        });
        let tags = self.str_array(self.u32(o + 4)?)?;
        if !tags.is_empty() {
            c["tags"] = json!(tags);
        }
        Ok(c)
    }

    fn partials(&self) -> Result<Value> {
        let skel = |id: usize| -> Result<Value> {
            if id >= self.at(22) {
                return Ok(Value::Null);
            }
            let o = self.at(23) + id * 0x0C;
            let bones = self.u32(o)? as usize;
            let n = self.u32(o + 8)? as usize;
            let list = (0..n)
                .map(|b| {
                    let e = bones + 8 * b;
                    Ok(json!({
                        "bone": self.str(self.u32(e)?)?,
                        "flags": self.r.i16(e + 4)?,
                        "recursive": self.r.u8(e + 6)? != 0,
                    }))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(json!({"name": self.str(self.u32(o + 4)?)?, "bones": list}))
        };
        (0..self.at(9))
            .map(|i| {
                let o = self.at(10) + i * 0x10;
                Ok(json!({
                    "name": self.str(self.u32(o)?)?,
                    "base": self.str(self.u32(o + 8)?)?,
                    "skeleton": skel(self.u32(o + 4)? as usize)?,
                }))
            })
            .collect::<Result<Vec<_>>>()
            .map(Value::Array)
    }

    fn bone_blends(&self) -> Result<Value> {
        (0..self.at(20))
            .map(|i| {
                let o = self.at(21) + i * 0x10;
                let bones = self.u32(o)? as usize;
                let n = self.u32(o + 8)? as usize;
                let list = (0..n)
                    .map(|b| {
                        Ok(json!([
                            self.str(self.u32(bones + 8 * b)?)?,
                            self.r.f32(bones + 8 * b + 4)?
                        ]))
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok(json!({"name": self.str(self.u32(o + 4)?)?, "bones": list}))
            })
            .collect::<Result<Vec<_>>>()
            .map(Value::Array)
    }

    fn states(&self) -> Result<Value> {
        let o = self.at(17);
        if o == 0 {
            return Ok(json!([]));
        }
        let n = self.u32(o)? as usize;
        if n > 0x10000 {
            return Err(Error::Format("ASB: bad state count"));
        }
        let mut out = Vec::new();
        for i in 0..n {
            let r = o + 4 + i * 0x60;
            let raw = self.r.bytes(r, 0x60)?;
            if raw[4..].iter().all(|&b| b == 0) && raw[..4] == [0; 4] {
                continue;
            }
            let conditions = (0..4)
                .map(|k| r + 0x10 + k * 0x14)
                .filter(|&c| {
                    self.r
                        .bytes(c, 0x14)
                        .is_ok_and(|b| b.iter().any(|&x| x != 0))
                })
                .map(|c| {
                    Ok(json!({
                        "kind": self.r.u16(c)?,
                        "op": self.r.u16(c + 2)?,
                        "flags": format!("0x{:08x}", self.u32(c + 4)?),
                        "args": [self.u32(c + 8)?, self.u32(c + 12)?],
                        "value": self.u32(c + 16)?,
                        "value_f32": self.r.f32(c + 16)?,
                    }))
                })
                .collect::<Result<Vec<_>>>()?;
            out.push(json!({
                "index": i,
                "a": self.r.u16(r)?,
                "b": self.r.u16(r + 2)?,
                "n": self.u32(r + 4)?,
                "conditions": conditions,
            }));
        }
        Ok(Value::Array(out))
    }

    fn transitions(&self) -> Result<Value> {
        let o = self.at(25);
        if o == 0 {
            return Ok(json!([]));
        }
        let n = self.u32(o)? as usize;
        if n > 0x10000 {
            return Err(Error::Format("ASB: bad transition count"));
        }
        (0..n)
            .map(|k| {
                let e = o + 8 + 12 * k;
                let (count, group, at) = (
                    self.u32(e)? as usize,
                    self.r.i32(e + 4)?,
                    self.u32(e + 8)? as usize,
                );
                if count > 0x10000 {
                    return Err(Error::Format("ASB: bad transition list"));
                }
                let list = (0..count)
                    .map(|j| {
                        let t = at + 0x20 * j;
                        let kind = self.u32(t + 8)?;
                        let value = if kind & 0xFF == 2 {
                            json!(self.r.f32(t + 0x14)?)
                        } else {
                            json!(self.u32(t + 0x14)?)
                        };
                        Ok(json!({
                            "from": self.u32(t)?,
                            "to": self.u32(t + 4)?,
                            "kind": kind,
                            "property": self.str(self.u32(t + 12)?)?,
                            "flags": format!("0x{:08x}", self.u32(t + 0x10)?),
                            "value": value,
                            "extra": [self.u32(t + 0x18)?, self.u32(t + 0x1C)?],
                        }))
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok(json!({"group": group, "transitions": list}))
            })
            .collect::<Result<Vec<_>>>()
            .map(Value::Array)
    }

    fn float_ex(&self) -> Result<Value> {
        let (o, n) = (self.at(18), self.at(19));
        if o == 0 || n > 0x10000 {
            return Ok(json!([]));
        }
        (0..n)
            .map(|i| {
                (0..8)
                    .map(|k| self.r.f32(o + i * 0x20 + 4 * k))
                    .collect::<Result<Vec<_>>>()
                    .map(|v| json!(v))
            })
            .collect::<Result<Vec<_>>>()
            .map(Value::Array)
    }

    fn transition_groups(&self) -> Result<Value> {
        self.records(30, 4, |p| {
            let at = self.u32(p)? as usize;
            let n = self.u32(at)? as usize;
            if n > 0x10000 {
                return Err(Error::Format("ASB: bad transition group"));
            }
            (0..n)
                .map(|k| self.u32(at + 4 + 4 * k))
                .collect::<Result<Vec<_>>>()
                .map(|v| json!(v))
        })
        .map(Value::Array)
    }

    /// `u32 count` + `count` records of `stride` bytes at header slot `slot`.
    fn records<T>(
        &self,
        slot: usize,
        stride: usize,
        f: impl Fn(usize) -> Result<T>,
    ) -> Result<Vec<T>> {
        let o = self.at(slot);
        if o == 0 {
            return Ok(Vec::new());
        }
        let n = self.u32(o)? as usize;
        if n > 0x10000 {
            return Err(Error::Format("ASB: bad record count"));
        }
        (0..n).map(|i| f(o + 4 + i * stride)).collect()
    }
}

pub fn to_json(d: &[u8]) -> Result<Value> {
    if !is_asb(d) {
        return Err(Error::Format("not an ASB file"));
    }
    let r = Reader::le(d);
    let version = r.u32(4)?;
    if version != VERSION {
        return Err(Error::Format("ASB: only version 0x41B is supported"));
    }
    let mut h = [0u32; 32];
    for (i, v) in h.iter_mut().enumerate() {
        *v = r.u32(4 * i)?;
    }
    let mut a = Asb {
        r,
        h,
        bb: Vec::new(),
    };
    let (bb, blackboard) = a.blackboard()?;
    a.bb = bb;
    let commands = (0..a.at(3))
        .map(|i| a.command(i))
        .collect::<Result<Vec<_>>>()?;
    let elements = (0..a.at(5))
        .map(|i| a.element(i))
        .collect::<Result<Vec<_>>>()?;
    let tags = a.records(27, 4, |o| a.str(a.u32(o)?))?;
    let actions = a.records(28, 12, |o| {
        Ok(json!({"type": a.str(a.u32(o)?)?, "slot": a.str(a.u32(o + 4)?)?, "action": a.str(a.u32(o + 8)?)?}))
    })?;
    let material_blends = a.records(31, 8, |o| Ok(json!([a.str(a.u32(o)?)?, a.r.f32(o + 4)?])))?;
    let exb = if h[29] != 0 {
        crate::ainb::exb_json(d, h[29] as usize)
    } else {
        Value::Null
    };
    Ok(json!({
        "name": a.str(h[2])?,
        "version": format!("0x{version:X}"),
        "commands": commands,
        "elements": elements,
        "blackboard": blackboard,
        "partials": a.partials()?,
        "bone_blends": a.bone_blends()?,
        "material_blends": material_blends,
        "external_actions": actions,
        "tags": tags,
        "states": a.states()?,
        "transitions": a.transitions()?,
        "transition_groups": a.transition_groups()?,
        "float_property_ex": a.float_ex()?,
        "exb": exb,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_other_data() {
        assert!(to_json(b"BFFH\0\0\0\0").is_err());
        let mut d = vec![0u8; 0x80];
        d[..4].copy_from_slice(b"ASB ");
        d[4..8].copy_from_slice(&0x417u32.to_le_bytes());
        assert!(to_json(&d).is_err());
    }

    #[test]
    fn specs_are_unique() {
        let mut seen = std::collections::HashSet::new();
        assert!(SPECS.iter().all(|s| seen.insert(s.0)));
    }
}
