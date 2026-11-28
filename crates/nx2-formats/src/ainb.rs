//! AINB (AI Node Binary): the behaviour, logic and sequence graphs of
//! Nintendo's module system (versions 0x404, 0x407 and 0x408).
//!
//! The parser turns the whole file into a JSON document: header, commands
//! (graph roots), elements (nodes, with their properties, inputs, outputs
//! and plugs), blackboard, attachments, child replacements, enum
//! relocations, the EXB expression bytecode (disassembled and rebuilt into
//! a nested AST) and the node tree. The layout follows the public reverse
//! engineering on the EPD wiki (epd.zeldamods.org).
//!
//! ```text
//! header (0x74)   +0x04 version   +0x08 file name   +0x0C..0x1C counts:
//!                 commands, elements, query elements, attachments,
//!                 output elements   +0x20.. section offsets   +0x24 string
//!                 pool   +0x60 category name   +0x64 category id
//! command (0x18)  name, GUID, u16 main element, u16 secondary element + 1
//! element (0x3C)  u16 type, u16 id, u8 flags @6, class name @8 (type 0),
//!                 hash @0xC, params @0x14, u16 EXB functions @0x18,
//!                 u16 multi-inputs @0x1C, GUID @0x2C
//! ```
//!
//! Strings are u32 offsets into the string pool; other pointers are
//! absolute.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

use serde_json::{json, Map, Value};

use crate::error::{Error, Result};

pub const MAGIC: &[u8; 4] = b"AIB ";

/// Parameter types, in the order of the property and I/O tables.
const PTYPES: [&str; 6] = ["s32", "bool", "f32", "string", "vec3f", "pointer"];

const MAX_COMMANDS: usize = 4096;
const MAX_ELEMENTS: usize = 8192;
const MAX_PROPS: usize = 256;
const MAX_PARAMS: usize = 512;
const MAX_PLUGS: usize = 256;

pub fn element_type(t: u16) -> Option<&'static str> {
    Some(match t {
        0x00 => "ApplicationDefined",
        0x01 => "Element_S32Selector",
        0x02 => "Element_Sequential",
        0x03 => "Element_Simultaneous",
        0x04 => "Element_F32Selector",
        0x05 => "Element_StringSelector",
        0x06 => "Element_RandomSelector",
        0x07 => "Element_BoolSelector",
        0x08 => "Element_Fork",
        0x09 => "Element_Join",
        0x0A => "Element_Alert",
        0x14 => "Element_Expression",
        0x64 => "Element_ModuleIF_Input_S32",
        0x65 => "Element_ModuleIF_Input_F32",
        0x66 => "Element_ModuleIF_Input_Vec3f",
        0x67 => "Element_ModuleIF_Input_String",
        0x68 => "Element_ModuleIF_Input_Bool",
        0x69 => "Element_ModuleIF_Input_Ptr",
        0xC8 => "Element_ModuleIF_Output_S32",
        0xC9 => "Element_ModuleIF_Output_F32",
        0xCA => "Element_ModuleIF_Output_Vec3f",
        0xCB => "Element_ModuleIF_Output_String",
        0xCC => "Element_ModuleIF_Output_Bool",
        0xCD => "Element_ModuleIF_Output_Ptr",
        0x012C => "Element_ModuleIF_Child",
        0x0190 => "Element_StateEnd",
        0x01F4 => "Element_SplitTiming",
        _ => return None,
    })
}

fn category(id: u32) -> Option<&'static str> {
    ["AI", "Logic", "Sequence"].get(id as usize).copied()
}

/// Known attachment classes and the properties they take (from Mario Kart
/// World; OoT uses no attachments).
fn attachment_schema(name: &str) -> Option<&'static [(&'static str, &'static str)]> {
    Some(match name {
        "SoundDuckingAttachmnt" => &[
            ("IsForceStop", "bool"),
            ("IsStartOnEnter", "bool"),
            ("IsStopOnEnter", "bool"),
            ("IsStopOnLeave", "bool"),
            ("OverrideEndDelayTime", "f32"),
            ("DuckingName", "string"),
        ],
        "AtomicStatusAttachment" => &[("type", "s32")],
        "ControllerSilentAttachment" => &[("controller_id", "s32")],
        "ErrorDialogProhibitionAttachment" => &[("section_type", "s32")],
        "FastLoadAttachment" => &[("sectionType", "s32")],
        "SoundNotifySeqStateAttachment" => &[("State", "string")],
        "AppletAttach"
        | "DisableJugemRecoverAttachment"
        | "FastTravelAttachment"
        | "GhostRankingAttachment"
        | "MainMenuAttachment"
        | "OnlineLobbyAttachment"
        | "PhotoModeAttachment"
        | "ReturnFromRaceCoreAttachment"
        | "StartGroupGameAttachment"
        | "TitleMainMenuAttachment" => &[],
        _ => return None,
    })
}

fn exb_dtype(t: u16) -> Value {
    match t {
        0 => Value::Null,
        1 => "user".into(),
        2 => "bool".into(),
        3 => "int".into(),
        4 => "float".into(),
        5 => "string".into(),
        // 7 is what EXB v3 (OoT) uses for vectors.
        6 | 7 => "vector3f".into(),
        _ => format!("{t:#x}").into(),
    }
}

fn exb_opcode(op: u8) -> String {
    const NAMES: [&str; 29] = [
        "Terminator",
        "Store",
        "Negate",
        "NegateBool",
        "Add",
        "Subtract",
        "Multiply",
        "Divide",
        "Modulus",
        "Increment",
        "Decrement",
        "ScalarMultiplyVec3f",
        "ScalarDivideVec3f",
        "LeftShift",
        "RightShift",
        "LessThan",
        "LessThanEqual",
        "GreaterThan",
        "GreaterThanEqual",
        "Equal",
        "NotEqual",
        "AND",
        "XOR",
        "OR",
        "LogicalAND",
        "LogicalOR",
        "UserFunction",
        "JumpIfLHSZero",
        "Jump",
    ];
    match op {
        1..=29 => NAMES[op as usize - 1].to_string(),
        _ => format!("op_{op:#x}"),
    }
}

const BINARY_OPS: [&str; 20] = [
    "Add",
    "Subtract",
    "Multiply",
    "Divide",
    "Modulus",
    "ScalarMultiplyVec3f",
    "ScalarDivideVec3f",
    "LeftShift",
    "RightShift",
    "LessThan",
    "LessThanEqual",
    "GreaterThan",
    "GreaterThanEqual",
    "Equal",
    "NotEqual",
    "AND",
    "XOR",
    "OR",
    "LogicalAND",
    "LogicalOR",
];
const UNARY_OPS: [&str; 4] = ["Negate", "NegateBool", "Increment", "Decrement"];

fn f32_value(v: f32) -> Value {
    json!(f64::from(v))
}

/// The EXB block (`EXB ` magic) at `base` of any file (ASB embeds one
/// too) as JSON: functions, commands, instructions and rebuilt ASTs.
/// `Null` when there is no EXB block there.
pub fn exb_json(d: &[u8], base: usize) -> Value {
    Reader {
        d,
        version: 0,
        pool: 0,
        counts: [0; 5],
        sections: vec![("exb", base)],
        props: Vec::new(),
        inputs: Vec::new(),
        outputs: Vec::new(),
    }
    .exb()
}

struct Reader<'a> {
    d: &'a [u8],
    version: u32,
    pool: usize,
    counts: [usize; 5],
    sections: Vec<(&'static str, usize)>,
    props: Vec<usize>,
    inputs: Vec<usize>,
    outputs: Vec<usize>,
}

impl<'a> Reader<'a> {
    fn u8(&self, o: usize) -> u8 {
        self.d.get(o).copied().unwrap_or(0)
    }
    fn u16(&self, o: usize) -> u16 {
        self.d
            .get(o..o + 2)
            .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn s16(&self, o: usize) -> i16 {
        self.u16(o) as i16
    }
    fn u32(&self, o: usize) -> u32 {
        self.d
            .get(o..o + 4)
            .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    fn uz(&self, o: usize) -> usize {
        self.u32(o) as usize
    }
    fn f32(&self, o: usize) -> Value {
        f32_value(f32::from_bits(self.u32(o)))
    }
    fn vec3(&self, o: usize) -> Value {
        Value::Array((0..3).map(|k| self.f32(o + 4 * k)).collect())
    }
    fn section(&self, name: &str) -> usize {
        self.sections
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(0, |s| s.1)
    }

    /// NUL-terminated UTF-8 at `o` (at most 256 bytes when unterminated).
    fn cstr(&self, o: usize) -> Value {
        if o >= self.d.len() {
            return Value::Null;
        }
        let rest = &self.d[o..];
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(rest.len().min(256));
        String::from_utf8_lossy(&rest[..end]).into_owned().into()
    }
    fn s(&self, off: u32) -> Value {
        self.cstr(self.pool + off as usize)
    }

    fn new(d: &'a [u8]) -> Result<Self> {
        if !d.starts_with(MAGIC) {
            return Err(Error::Format("not an AINB file"));
        }
        let mut r = Reader {
            d,
            version: 0,
            pool: 0,
            counts: [0; 5],
            sections: Vec::new(),
            props: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
        };
        r.version = r.u32(4);
        r.pool = r.uz(0x24);
        if r.pool == 0 || r.pool >= d.len() {
            return Err(Error::Format("AINB without a valid string pool"));
        }
        for (i, c) in r.counts.iter_mut().enumerate() {
            *c = u32::from_le_bytes(d[0x0C + 4 * i..0x10 + 4 * i].try_into().unwrap()) as usize;
        }
        const SECTIONS: [(&str, usize); 14] = [
            ("blackboard", 0x20),
            ("enum_relocation", 0x28),
            ("property_table", 0x2C),
            ("jump_table", 0x30),
            ("io_table", 0x34),
            ("multi_input", 0x38),
            ("attachments", 0x3C),
            ("attachment_ids", 0x40),
            ("exb", 0x44),
            ("child_replacement", 0x48),
            ("query_ids", 0x4C),
            ("module_callers", 0x5C),
            ("external_actions", 0x68),
            ("module_caller_link", 0x70),
        ];
        r.sections = SECTIONS.iter().map(|&(n, o)| (n, r.uz(o))).collect();
        let pt = r.section("property_table");
        if pt != 0 && pt + 0x18 <= d.len() {
            r.props = (0..6).map(|t| r.uz(pt + 4 * t)).collect();
        }
        let io = r.section("io_table");
        if io != 0 && io + 0x30 <= d.len() {
            r.inputs = (0..6).map(|t| r.uz(io + 8 * t)).collect();
            r.outputs = (0..6).map(|t| r.uz(io + 8 * t + 4)).collect();
        }
        Ok(r)
    }

    fn header(&self, out: &mut Map<String, Value>) {
        let cat = self.u32(0x64);
        out.insert("version".into(), json!(self.version));
        out.insert("filename".into(), self.s(self.u32(8)));
        out.insert(
            "category".into(),
            json!({"name": self.s(self.u32(0x60)), "id": cat, "name_std": category(cat)}),
        );
        let names = [
            "commands",
            "elements",
            "query_elements",
            "attachments",
            "output_elements",
        ];
        let counts: Map<_, _> = names
            .iter()
            .zip(self.counts)
            .map(|(n, c)| (n.to_string(), json!(c)))
            .collect();
        out.insert("counts".into(), Value::Object(counts));
        let secs: Map<_, _> = self
            .sections
            .iter()
            .map(|(n, o)| (n.to_string(), json!(o)))
            .collect();
        out.insert("sections".into(), Value::Object(secs));
    }

    fn commands(&self) -> Vec<Value> {
        (0..self.counts[0].min(MAX_COMMANDS))
            .map(|i| 0x74 + 0x18 * i)
            .take_while(|c| c + 0x18 <= self.d.len())
            .map(|c| {
                let sec = self.u16(c + 0x16);
                json!({
                    "name": self.s(self.u32(c)),
                    "guid": hex(&self.d[c + 4..c + 0x14]),
                    "main_element": self.u16(c + 0x14),
                    "secondary_element": if sec == 0 { -1 } else { i32::from(sec) - 1 },
                })
            })
            .collect()
    }

    fn property(&self, t: usize, idx: usize) -> Option<Value> {
        let base = *self.props.get(t)?;
        if base == 0 {
            return None;
        }
        let size = if PTYPES[t] == "vec3f" { 0x18 } else { 0xC };
        let p = base + size * idx;
        if p + size > self.d.len() {
            return None;
        }
        let value = match t {
            0 => json!(self.u32(p + 8) as i32),
            1 => json!(self.u32(p + 8) != 0),
            2 => self.f32(p + 8),
            3 => self.s(self.u32(p + 8)),
            4 => self.vec3(p + 8),
            _ => Value::Null,
        };
        Some(
            json!({"name": self.s(self.u32(p)), "type": PTYPES[t], "flags": self.u32(p + 4), "value": value}),
        )
    }

    fn input(&self, t: usize, idx: usize) -> Option<Value> {
        let base = *self.inputs.get(t)?;
        if base == 0 {
            return None;
        }
        let size = match PTYPES[t] {
            "vec3f" => 0x18,
            "pointer" => 0x14,
            _ => 0x10,
        };
        let p = base + size * idx;
        if p + size > self.d.len() {
            return None;
        }
        let elem = self.s16(p + 4);
        let value = match t {
            0 => json!(self.u32(p + 0xC) as i32),
            1 => json!(self.u32(p + 0xC) != 0),
            2 => self.f32(p + 0xC),
            3 => self.s(self.u32(p + 0xC)),
            4 => self.vec3(p + 0xC),
            _ => Value::Null,
        };
        Some(json!({
            "name": self.s(self.u32(p)),
            "type": PTYPES[t],
            "element": (elem >= 0).then_some(elem),
            "multi_input": (elem < -100).then(|| -100 - i32::from(elem)),
            "output_plug": self.s16(p + 6),
            "value": value,
        }))
    }

    fn output(&self, t: usize, idx: usize) -> Option<Value> {
        let base = *self.outputs.get(t)?;
        if base == 0 {
            return None;
        }
        let size = if PTYPES[t] == "pointer" { 8 } else { 4 };
        let p = base + size * idx;
        if p + size > self.d.len() {
            return None;
        }
        Some(json!({"name": self.s(self.u32(p)), "type": PTYPES[t]}))
    }

    fn elements(&self) -> Vec<Value> {
        let first = 0x74 + 0x18 * self.counts[0];
        let mut out = Vec::new();
        for i in 0..self.counts[1].min(MAX_ELEMENTS) {
            let e = first + 0x3C * i;
            if e + 0x3C > self.d.len() {
                break;
            }
            let t = self.u16(e);
            let flags = self.u8(e + 6);
            let type_name = if t == 0 {
                self.s(self.u32(e + 8))
            } else {
                element_type(t)
                    .map_or_else(|| format!("type_{t:#x}"), str::to_string)
                    .into()
            };
            let mut node = json!({
                "id": self.u16(e + 2),
                "type": t,
                "type_name": type_name,
                "flags": flags,
                "name_hash": self.u32(e + 0xC),
                "guid": hex(&self.d[e + 0x2C..e + 0x3C]),
                "is_query": flags & 1 != 0,
                "is_module_caller": flags & 2 != 0,
                "exb_function_count": self.u16(e + 0x18),
                "multi_input_count": self.u16(e + 0x1C),
                "properties": [], "inputs": [], "outputs": [],
                "children": [], "jump_plugs": [], "input_plugs": [],
            });
            let params = self.uz(e + 0x14);
            if params != 0 && params + 0xA4 <= self.d.len() {
                self.element_params(params, node.as_object_mut().unwrap());
            }
            out.push(node);
        }
        out
    }

    fn element_params(&self, prm: usize, node: &mut Map<String, Value>) {
        let push = |node: &mut Map<String, Value>, key: &str, v: Value| {
            node[key].as_array_mut().unwrap().push(v);
        };
        for t in 0..6 {
            let (base, count) = (self.uz(prm + 8 * t), self.uz(prm + 8 * t + 4));
            for k in 0..count.min(MAX_PROPS) {
                if let Some(p) = self.property(t, base + k) {
                    push(node, "properties", p);
                }
            }
        }
        for t in 0..6 {
            let e = prm + 0x30 + 0x10 * t;
            let (ib, ic, ob, oc) = (self.uz(e), self.uz(e + 4), self.uz(e + 8), self.uz(e + 12));
            for k in 0..ic.min(MAX_PROPS) {
                if let Some(v) = self.input(t, ib + k) {
                    push(node, "inputs", v);
                }
            }
            for k in 0..oc.min(MAX_PROPS) {
                if let Some(v) = self.output(t, ob + k) {
                    push(node, "outputs", v);
                }
            }
        }
        // Plug table: 10 x {u8 count, u8 base} at +0x90, pointers at +0xA4.
        let total: usize = (0..10).map(|k| self.u8(prm + 0x90 + 2 * k) as usize).sum();
        if prm + 0xA4 + 4 * total > self.d.len() {
            return;
        }
        let plugs: Vec<Option<Value>> = (0..total)
            .map(|k| {
                let p = self.uz(prm + 0xA4 + 4 * k);
                (p != 0 && p + 8 <= self.d.len())
                    .then(|| json!({"element": self.u32(p), "link": self.s(self.u32(p + 4))}))
            })
            .collect();
        // [2] children (the tree), [3] jump plugs, [0, 1, 4, 5] data sources.
        for (slots, key) in [
            (&[2][..], "children"),
            (&[3][..], "jump_plugs"),
            (&[0, 1, 4, 5][..], "input_plugs"),
        ] {
            for &slot in slots {
                let count = self.u8(prm + 0x90 + 2 * slot) as usize;
                let base = self.u8(prm + 0x91 + 2 * slot) as usize;
                for k in 0..count.min(MAX_PLUGS) {
                    if let Some(Some(p)) = plugs.get(base + k) {
                        push(node, key, p.clone());
                    }
                }
            }
        }
    }

    /// One header entry per type (seven in 0x408, which adds u32).
    fn blackboard(&self) -> Vec<Value> {
        let bb = self.section("blackboard");
        let mut out = Vec::new();
        if bb == 0 || bb + 0x30 > self.d.len() {
            return out;
        }
        let types: &[&str] = if self.version >= 0x408 {
            &["string", "int", "u32", "float", "bool", "vec3f", "pointer"]
        } else {
            &PTYPES
        };
        let counts: Vec<usize> = (0..types.len())
            .map(|t| self.u16(bb + 8 * t) as usize)
            .collect();
        let total: usize = counts.iter().sum();
        let params = bb + 8 * types.len();
        if total == 0 || params + 8 * total > self.d.len() {
            return out;
        }
        let mut g = 0;
        for (t, &count) in counts.iter().enumerate() {
            for _ in 0..count.min(MAX_PARAMS) {
                let p = params + 8 * g;
                if p + 8 > self.d.len() {
                    break;
                }
                let v = self.u32(p);
                out.push(json!({"name": self.s(v & 0x3F_FFFF), "type": types[t], "has_file_ref": v & (1 << 23) == 0}));
                g += 1;
            }
        }
        out
    }

    fn attachments(&self) -> Vec<Value> {
        let at = self.section("attachments");
        let count = self.counts[3].min(MAX_ELEMENTS);
        let mut out = Vec::new();
        if at == 0 {
            return out;
        }
        for i in 0..count {
            let a = at + 0x10 * i;
            if a + 0x10 > self.d.len() {
                break;
            }
            let name = self.s(self.u32(a));
            let mut entry = json!({
                "name": name,
                "exb_function_count": self.u16(a + 8),
                "exb_io_field_size": self.u16(a + 0xA),
                "name_hash": self.u32(a + 0xC),
                "properties": [],
            });
            let prm = self.uz(a + 4);
            let mut props = Vec::new();
            if prm != 0 && prm + 0x34 <= self.d.len() {
                let mut entries = Vec::new();
                for t in 0..6 {
                    let (base, n) = (self.uz(prm + 4 + 8 * t), self.uz(prm + 8 + 8 * t));
                    entries.push(json!([base, n]));
                    props.extend((0..n.min(MAX_PROPS)).filter_map(|k| self.property(t, base + k)));
                }
                entry["param_entries"] = Value::Array(entries);
            }
            if let Some(schema) = name.as_str().and_then(attachment_schema) {
                let got: Map<String, Value> = props
                    .iter()
                    .map(|p| {
                        (
                            p["name"].as_str().unwrap_or("null").to_string(),
                            p["type"].clone(),
                        )
                    })
                    .collect();
                let expected: Map<String, Value> = schema
                    .iter()
                    .map(|(n, t)| (n.to_string(), json!(t)))
                    .collect();
                entry["schema"] = if got == expected {
                    json!("ok")
                } else {
                    json!({"expected": expected, "got": got})
                };
            }
            entry["properties"] = Value::Array(props);
            out.push(entry);
        }
        out
    }

    fn child_replacements(&self) -> Value {
        let at = self.section("child_replacement");
        if at == 0 || at + 8 > self.d.len() {
            return json!([]);
        }
        let header = json!({
            "initialized": self.u8(at) != 0,
            "override_element_count": self.s16(at + 4),
            "override_attachment_param_count": self.s16(at + 6),
        });
        let mut entries = Vec::new();
        for i in 0..(self.u16(at + 2) as usize).min(MAX_ELEMENTS) {
            let e = at + 8 + 8 * i;
            if e + 8 > self.d.len() {
                break;
            }
            let t = self.u8(e);
            let kind = match t {
                0 => "remove_child_element".to_string(),
                1 => "replace_child_element".to_string(),
                2 => "remove_attachment".to_string(),
                _ => format!("type_{t}"),
            };
            entries.push(json!({
                "type": kind,
                "element": self.u16(e + 2),
                "child_or_attachment": self.u16(e + 4),
                "new_element": (t == 1).then(|| self.u16(e + 6)),
            }));
        }
        json!({"header": header, "entries": entries})
    }

    /// AinbArray: pointer to {u32 count, T[count]}.
    fn array(&self, ptr: usize) -> Option<(usize, usize)> {
        (ptr != 0 && ptr + 4 <= self.d.len()).then(|| (ptr + 4, self.uz(ptr)))
    }

    fn enum_relocations(&self) -> Vec<Value> {
        let Some((at, count)) = self.array(self.section("enum_relocation")) else {
            return Vec::new();
        };
        (0..count.min(MAX_PARAMS))
            .map(|k| at + 0xC * k)
            .take_while(|p| p + 0xC <= self.d.len())
            .map(|p| {
                let (v, c, n) = (self.u32(p), self.u32(p + 4), self.u32(p + 8));
                json!({"value": self.s(v), "class": self.s(c), "name": self.s(n), "raw": [v, c, n]})
            })
            .collect()
    }

    fn module_callers(&self) -> Vec<Value> {
        let Some((at, count)) = self.array(self.section("module_callers")) else {
            return Vec::new();
        };
        (0..count.min(256))
            .map(|k| at + 0xC * k)
            .take_while(|p| p + 0xC <= self.d.len())
            .map(|p| {
                json!({"path": self.s(self.u32(p)), "category": self.s(self.u32(p + 4)), "file_count": self.u32(p + 8)})
            })
            .collect()
    }

    fn exb(&self) -> Value {
        let base = self.section("exb");
        let d = self.d;
        if base == 0 || base + 0x2C > d.len() || &d[base..base + 4] != b"EXB " {
            return Value::Null;
        }
        let f = |i: usize| self.uz(base + 4 + 4 * i);
        let (version, static_mem) = (f(0), f(1));
        let (commands_at, instrs_at, sigs_at, params_at, strings_at) =
            (f(5), f(6), f(7), f(8), f(9));
        let xs = |off: usize| {
            if strings_at != 0 {
                self.cstr(base + strings_at + off)
            } else {
                Value::Null
            }
        };

        let mut sigs = Vec::new();
        if sigs_at != 0 && base + sigs_at + 4 <= d.len() {
            for k in 0..self.uz(base + sigs_at).min(1024) {
                let p = base + sigs_at + 4 + 4 * k;
                if p + 4 > d.len() {
                    break;
                }
                sigs.push(xs(self.uz(p)));
            }
        }
        let mut out = Map::new();
        out.insert("version".into(), json!(version));
        out.insert("static_memory".into(), json!(static_mem));
        out.insert("functions".into(), Value::Array(sigs.clone()));
        if params_at != 0 && sigs_at > params_at {
            out.insert("parameter_region_size".into(), json!(sigs_at - params_at));
        }

        let mut cmds = Vec::new();
        if commands_at != 0 && base + commands_at + 4 <= d.len() {
            for k in 0..self.uz(base + commands_at).min(1024) {
                let p = base + commands_at + 4 + 0x1C * k;
                if p + 0x1C > d.len() {
                    break;
                }
                cmds.push((
                    self.uz(p + 8),
                    self.uz(p + 12),
                    exb_dtype(self.u16(p + 0x18)),
                    exb_dtype(self.u16(p + 0x1A)),
                ));
            }
        }
        out.insert("command_count".into(), json!(cmds.len()));

        let mut instrs = Vec::new();
        if instrs_at != 0 && base + instrs_at + 4 <= d.len() {
            for k in 0..self.uz(base + instrs_at).min(8192) {
                let p = base + instrs_at + 4 + 8 * k;
                if p + 8 > d.len() {
                    break;
                }
                instrs.push(self.instruction(p, base, &xs, &sigs));
            }
        }
        out.insert("instruction_count".into(), json!(instrs.len()));
        let commands: Vec<Value> = cmds
            .into_iter()
            .map(|(first, count, out_t, in_t)| {
                let lo = first.min(instrs.len());
                let hi = (first + count).min(instrs.len());
                let list = &instrs[lo..hi];
                json!({
                    "instruction_base": first,
                    "instruction_count": count,
                    "output_dtype": out_t,
                    "input_dtype": in_t,
                    "instructions": list.iter().map(Instr::to_json).collect::<Vec<_>>(),
                    "ast": build_ast(list, 64),
                })
            })
            .collect();
        out.insert("commands".into(), Value::Array(commands));
        Value::Object(out)
    }

    fn instruction(
        &self,
        p: usize,
        base: usize,
        xs: &dyn Fn(usize) -> Value,
        sigs: &[Value],
    ) -> Instr {
        let (op, dtype, lsrc, rsrc) = (self.u8(p), self.u8(p + 1), self.u8(p + 2), self.u8(p + 3));
        let (lhs, rhs) = (self.u16(p + 4), self.u16(p + 6));
        let operand = |src: u8, v: u16| -> String {
            match src {
                0 => format!("imm {v}"),
                1 => format!("imm \"{}\"", xs(v as usize).as_str().unwrap_or("None")),
                2 => format!("s[{v}]"),
                3 => format!("p[{v}]"),
                4 => format!("p[str:{v}]"),
                7 => format!("t32[{v}]"),
                8 => format!("t64[{v}]"),
                9 => format!("uout[{v}]"),
                10 => format!("uin[{v}]"),
                _ => {
                    let kind = match src {
                        5 => "output".to_string(),
                        6 => "input".to_string(),
                        _ => format!("src{src}"),
                    };
                    if v != 0 {
                        format!("{kind} {v}")
                    } else {
                        kind
                    }
                }
            }
        };
        let mut ins = Instr {
            op: exb_opcode(op),
            dtype: exb_dtype(u16::from(dtype)),
            lhs: operand(lsrc, lhs),
            rhs: operand(rsrc, rhs),
            offset: p - base,
            user: None,
        };
        if op == 0x1B {
            // UserFunction: u16 static index at +2, u32 signature at +4.
            let static_index = self.u16(p + 2);
            let sig = self.u32(p + 4);
            ins.lhs = format!("s[{static_index}]");
            ins.rhs = format!("sig[{sig}]");
            ins.user = Some((
                static_index,
                sigs.get(sig as usize).cloned().unwrap_or(Value::Null),
            ));
        }
        ins
    }
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .fold(String::with_capacity(b.len() * 2), |mut s, x| {
            let _ = write!(s, "{x:02x}");
            s
        })
}

/// One decoded EXB instruction: `lhs = lhs OP rhs`.
#[derive(Debug, Clone)]
struct Instr {
    op: String,
    dtype: Value,
    lhs: String,
    rhs: String,
    offset: usize,
    /// UserFunction: static index and signature.
    user: Option<(u16, Value)>,
}

impl Instr {
    fn to_json(&self) -> Value {
        let mut v = json!({"op": self.op, "dtype": self.dtype, "lhs": self.lhs, "rhs": self.rhs, "offset": self.offset});
        if let Some((s, f)) = &self.user {
            v["static_index"] = json!(s);
            v["function"] = f.clone();
        }
        v
    }
    fn jump_target(&self) -> Option<usize> {
        self.rhs.strip_prefix("imm ")?.parse().ok()
    }
}

/// Bracketed index: `s[3]` with prefix `s` gives 3.
fn indexed(s: &str, prefix: &str) -> Option<i64> {
    s.strip_prefix(prefix)?
        .strip_prefix('[')?
        .strip_suffix(']')?
        .parse()
        .ok()
}

/// An operand as an AST node; static slots resolve to their current value.
fn operand_node(s: &str, env: &BTreeMap<String, Value>) -> Value {
    if indexed(s, "s").is_some() {
        return env.get(s).cloned().unwrap_or_else(|| json!({"slot": s}));
    }
    if let Some(lit) = s.strip_prefix("imm \"").and_then(|r| r.strip_suffix('"')) {
        return json!({"lit_str": lit});
    }
    if let Some(n) = s.strip_prefix("imm ").and_then(|r| r.parse::<i64>().ok()) {
        return json!({"lit": n});
    }
    if let Some(n) =
        indexed(s, "p").or_else(|| s.strip_prefix("p[str:")?.strip_suffix(']')?.parse().ok())
    {
        return json!({"param": n});
    }
    for (prefix, key) in [
        ("t32", "scratch32"),
        ("t64", "scratch64"),
        ("uout", "uout"),
        ("uin", "uin"),
    ] {
        if let Some(n) = indexed(s, prefix) {
            return json!({key: n});
        }
    }
    if s == "input" {
        return json!({"input": 0});
    }
    if let Some(n) = s.strip_prefix("input ").and_then(|r| r.parse::<i64>().ok()) {
        return json!({"input": n});
    }
    if s.starts_with("output") {
        return json!({"output": 0});
    }
    json!({"raw": s})
}

type Env = BTreeMap<String, Value>;

struct Structurer<'a> {
    ins: &'a [Instr],
    leaders: HashSet<usize>,
    structured: bool,
    max_depth: usize,
}

impl Structurer<'_> {
    /// Rebuilds the block starting at `start`. Returns the statements, the
    /// slot values and where control stopped (a join, a terminator or the
    /// end). Inside a branch, a final Jump returns its target instead of
    /// emitting a goto.
    fn block(
        &mut self,
        start: usize,
        mut env: Env,
        stops: &HashSet<usize>,
        branch: bool,
        depth: usize,
    ) -> (Vec<Value>, Env, usize) {
        let n = self.ins.len();
        let mut stmts = Vec::new();
        let mut idx = start;
        while idx < n {
            if idx != start && self.leaders.contains(&idx) && stops.contains(&idx) {
                return (stmts, env, idx);
            }
            let ins = &self.ins[idx];
            match ins.op.as_str() {
                "Terminator" => return (stmts, env, idx),
                "Jump" => {
                    let Some(t) = ins.jump_target() else {
                        self.structured = false;
                        stmts.push(json!({"goto": idx}));
                        return (stmts, env, idx);
                    };
                    if stops.contains(&t) || (branch && self.leaders.contains(&t)) {
                        return (stmts, env, t);
                    }
                    self.structured = false;
                    stmts.push(json!({"goto": t}));
                    return (stmts, env, idx);
                }
                "JumpIfLHSZero" => {
                    let t = match ins.jump_target() {
                        Some(t) if t < n && t != idx => t,
                        _ => {
                            self.structured = false;
                            return (stmts, env, idx);
                        }
                    };
                    if depth + 1 > self.max_depth {
                        self.structured = false;
                        stmts.push(json!({"goto": idx}));
                        return (stmts, env, idx);
                    }
                    let cond =
                        json!({"op": "Equal", "args": [operand_node(&ins.lhs, &env), {"lit": 0}]});
                    let mut else_stops = stops.clone();
                    else_stops.insert(idx + 1);
                    let (else_s, else_e, j_else) =
                        self.block(idx + 1, env.clone(), &else_stops, true, depth + 1);
                    let mut then_stops = else_stops;
                    then_stops.insert(j_else);
                    let (then_s, then_e, j_then) =
                        self.block(t, env.clone(), &then_stops, true, depth + 1);
                    let stmt = json!({"if": cond, "then": then_s, "else": else_s});
                    if j_then != j_else || !(idx < j_else && j_else <= n) {
                        self.structured = false;
                        stmts.push(stmt);
                        return (stmts, env, idx);
                    }
                    let keys: std::collections::BTreeSet<&String> =
                        then_e.keys().chain(else_e.keys()).collect();
                    for k in keys {
                        match (then_e.get(k), else_e.get(k)) {
                            (Some(tv), Some(ev)) if tv != ev => {
                                env.insert(k.clone(), json!({"if": cond, "then": tv, "else": ev}));
                            }
                            (Some(tv), _) if !env.contains_key(k) => {
                                env.insert(k.clone(), tv.clone());
                            }
                            _ => {}
                        }
                    }
                    stmts.push(stmt);
                    idx = j_else;
                    if stops.contains(&idx) {
                        return (stmts, env, idx);
                    }
                    continue;
                }
                op => {
                    let node = if op == "Store" {
                        Some(operand_node(&ins.rhs, &env))
                    } else if UNARY_OPS.contains(&op) {
                        Some(json!({"op": op, "args": [operand_node(&ins.lhs, &env)]}))
                    } else if BINARY_OPS.contains(&op) {
                        Some(
                            json!({"op": op, "args": [operand_node(&ins.lhs, &env), operand_node(&ins.rhs, &env)]}),
                        )
                    } else if op == "UserFunction" {
                        let f = ins.user.as_ref().map_or(Value::Null, |u| u.1.clone());
                        Some(json!({"call": f, "args": [operand_node(&ins.lhs, &env)]}))
                    } else {
                        None
                    };
                    match node {
                        Some(node) => {
                            env.insert(ins.lhs.clone(), node.clone());
                            stmts.push(json!({"assign": ins.lhs, "value": node}));
                        }
                        None => self.structured = false,
                    }
                }
            }
            idx += 1;
        }
        (stmts, env, n)
    }
}

/// Rebuilds one EXB command into nested statements. The bytecode is
/// two-address (`lhs = lhs OP rhs`); the only branch shape the compiler
/// emits is `JumpIfLHSZero T; <else> Jump J; T: <then> J:`, rebuilt as an
/// `if` whose differing slot values merge into conditional expressions.
/// Returns `{structured, program, outputs}`, or null for no instructions.
fn build_ast(ins: &[Instr], max_depth: usize) -> Value {
    let n = ins.len();
    if n == 0 {
        return Value::Null;
    }
    let mut leaders = HashSet::from([0]);
    for (i, x) in ins.iter().enumerate() {
        if x.op == "Jump" || x.op == "JumpIfLHSZero" {
            if let Some(t) = x.jump_target().filter(|&t| t < n) {
                leaders.insert(t);
            }
            if i + 1 < n {
                leaders.insert(i + 1);
            }
        }
    }
    let mut st = Structurer {
        ins,
        leaders,
        structured: true,
        max_depth,
    };
    let (program, env, _) = st.block(0, Env::new(), &HashSet::new(), false, 0);
    let outputs: Map<String, Value> = env
        .into_iter()
        .filter(|(k, _)| k == "output" || k.starts_with("uout["))
        .collect();
    json!({"structured": st.structured, "program": program, "outputs": outputs})
}

/// An EXB AST node or statement list as readable text.
pub fn ast_text(node: &Value, depth: usize) -> String {
    let pad = "  ".repeat(depth);
    let o = match node {
        Value::Array(list) => {
            let lines: Vec<String> = list.iter().map(|s| ast_text(s, depth)).collect();
            return if lines.is_empty() {
                "{}".into()
            } else {
                lines.join("\n")
            };
        }
        Value::Object(o) => o,
        _ => return "?".into(),
    };
    let t = |v: &Value| ast_text(v, 0);
    if let Some(a) = o.get("assign") {
        return format!("{pad}{} = {}", a.as_str().unwrap_or("?"), t(&o["value"]));
    }
    if let Some(g) = o.get("goto") {
        return format!("{pad}goto {g}");
    }
    if let Some(c) = o.get("if") {
        if o["then"].is_array() {
            return format!(
                "{pad}if {}:\n{}\n{pad}else:\n{}",
                t(c),
                ast_text(&o["then"], depth + 1),
                ast_text(&o["else"], depth + 1)
            );
        }
        return format!("({} ? {} : {})", t(c), t(&o["then"]), t(&o["else"]));
    }
    let num = |k: &str| o.get(k).map(|v| v.to_string());
    if let Some(v) = num("lit") {
        return v;
    }
    if let Some(v) = o.get("lit_str") {
        return format!("'{}'", v.as_str().unwrap_or(""));
    }
    for (key, label) in [
        ("param", "p"),
        ("scratch32", "t32"),
        ("scratch64", "t64"),
        ("uin", "uin"),
        ("uout", "uout"),
    ] {
        if let Some(v) = num(key) {
            return format!("{label}[{v}]");
        }
    }
    if let Some(v) = o.get("input") {
        return if v.as_i64() == Some(0) {
            "input".into()
        } else {
            format!("input{v}")
        };
    }
    if o.contains_key("output") {
        return "output".into();
    }
    if let Some(s) = o.get("slot").and_then(Value::as_str) {
        return s.into();
    }
    if let Some(sig) = o.get("call") {
        // `Name( Float )` or `(Vector3F).Length( Float )`: the name is
        // everything before the last parenthesis.
        let sig = sig.as_str().unwrap_or("?");
        let name = sig.rsplit_once('(').map_or(sig, |(n, _)| n).trim();
        let args: Vec<String> = o["args"].as_array().into_iter().flatten().map(t).collect();
        return format!(
            "{}({})",
            if name.is_empty() { "?" } else { name },
            args.join(", ")
        );
    }
    if let Some(s) = o.get("raw").and_then(Value::as_str) {
        return s.into();
    }
    if let Some(op) = o.get("op").and_then(Value::as_str) {
        let args: Vec<String> = o["args"].as_array().into_iter().flatten().map(t).collect();
        return match args.as_slice() {
            [a] => format!("({a} {op})"),
            [a, b, ..] => format!("({a} {op} {b})"),
            [] => "?".into(),
        };
    }
    "?".into()
}

/// The node tree from the commands (roots) along the child plugs, plus the
/// ids of elements no command reaches.
fn tree(commands: &[Value], elements: &[Value]) -> Value {
    let by_id: HashMap<u64, &Value> = elements
        .iter()
        .map(|e| (e["id"].as_u64().unwrap(), e))
        .collect();
    fn node(
        id: u64,
        depth: usize,
        by_id: &HashMap<u64, &Value>,
        seen: &mut HashSet<u64>,
    ) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("id".into(), json!(id));
        let Some(e) = by_id
            .get(&id)
            .filter(|_| depth <= 64 && !seen.contains(&id))
        else {
            m.insert("type".into(), json!("…"));
            m.insert("children".into(), json!([]));
            return m;
        };
        seen.insert(id);
        m.insert("type".into(), e["type_name"].clone());
        m.insert("name".into(), e["type_name"].clone());
        let kids: Vec<Value> = e["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| Value::Object(node(c["element"].as_u64().unwrap(), depth + 1, by_id, seen)))
            .collect();
        m.insert("children".into(), Value::Array(kids));
        m
    }
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    for c in commands {
        let main = c["main_element"].as_u64().unwrap();
        if by_id.contains_key(&main) {
            let mut r = Map::new();
            r.insert("command".into(), c["name"].clone());
            r.extend(node(main, 0, &by_id, &mut seen));
            roots.push(Value::Object(r));
        }
    }
    let unlinked: Vec<Value> = elements
        .iter()
        .map(|e| e["id"].clone())
        .filter(|id| !seen.contains(&id.as_u64().unwrap()))
        .collect();
    json!({"roots": roots, "unlinked": unlinked})
}

/// Parses an AINB file into its JSON document.
pub fn parse(data: &[u8]) -> Result<Value> {
    let r = Reader::new(data)?;
    let mut out = Map::new();
    r.header(&mut out);
    let commands = r.commands();
    let elements = r.elements();
    let tree = tree(&commands, &elements);
    out.insert("commands".into(), Value::Array(commands));
    out.insert("elements".into(), Value::Array(elements));
    out.insert("blackboard".into(), Value::Array(r.blackboard()));
    out.insert("attachments".into(), Value::Array(r.attachments()));
    out.insert("child_replacements".into(), r.child_replacements());
    out.insert(
        "enum_relocations".into(),
        Value::Array(r.enum_relocations()),
    );
    out.insert("exb".into(), r.exb());
    out.insert("module_callers".into(), Value::Array(r.module_callers()));
    out.insert("tree".into(), tree);
    Ok(Value::Object(out))
}

fn type_color(name: &str) -> &'static str {
    let is = |types: &[u16]| types.iter().any(|&t| element_type(t) == Some(name));
    if is(&[1, 4, 5, 6, 7]) {
        "\x1b[36m"
    } else if is(&[8, 9]) {
        "\x1b[33m"
    } else if is(&[20]) {
        "\x1b[35m"
    } else if is(&[100, 101, 102, 103, 104, 105, 106, 300]) {
        "\x1b[34m"
    } else {
        "\x1b[32m"
    }
}

/// The node tree as indented text; with `color`, game classes are green,
/// selectors cyan, Fork/Join yellow, expressions magenta and module
/// interfaces blue.
pub fn render_tree(doc: &Value, max_depth: usize, color: bool) -> String {
    fn walk(
        node: &Value,
        own: &str,
        cont: &str,
        depth: usize,
        max: usize,
        color: bool,
        out: &mut Vec<String>,
    ) {
        if depth > max {
            out.push(format!("{own}…"));
            return;
        }
        let t = node["type"].as_str().unwrap_or("?");
        let mut label = t.to_string();
        if let Some(c) = node.get("command").and_then(Value::as_str) {
            label = format!("[{c}] {label}");
        }
        if color {
            label = format!("{}{label}\x1b[0m", type_color(t));
        }
        out.push(format!("{own}{label}"));
        let kids = node["children"].as_array().map_or(&[][..], Vec::as_slice);
        for (k, kid) in kids.iter().enumerate() {
            let last = k + 1 == kids.len();
            let own = format!("{cont}{}", if last { "└─ " } else { "├─ " });
            let cont = format!("{cont}{}", if last { "   " } else { "│  " });
            walk(kid, &own, &cont, depth + 1, max, color, out);
        }
    }
    let mut lines = Vec::new();
    let roots = doc["tree"]["roots"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    for r in roots {
        walk(r, "", "", 0, max_depth, color, &mut lines);
    }
    if roots.is_empty() {
        lines.push("(no commands)".into());
    }
    let unlinked = doc["tree"]["unlinked"].as_array().map_or(0, Vec::len);
    if unlinked > 0 {
        lines.push(format!(
            "({unlinked} elements not reachable from a command)"
        ));
    }
    lines.join("\n")
}

fn dot_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The node graph in Graphviz DOT: one box per element, edges along the
/// child plugs (labelled with the plug name) and an ellipse per command.
pub fn to_dot(doc: &Value, name: &str) -> String {
    let mut s = format!(
        "digraph \"{}\" {{\n  rankdir=LR;\n  node [shape=box, fontname=\"sans-serif\"];\n",
        dot_escape(name)
    );
    let elements = doc["elements"].as_array().map_or(&[][..], Vec::as_slice);
    for e in elements {
        let label = dot_escape(e["type_name"].as_str().unwrap_or("?"));
        let style = if e["type"] == 0 {
            " style=filled, fillcolor=\"#e8f5e9\","
        } else {
            ""
        };
        let _ = writeln!(s, "  n{} [{style} label=\"{label}\"];", e["id"]);
    }
    let mut seen = HashSet::new();
    for e in elements {
        for c in e["children"].as_array().into_iter().flatten() {
            let link = c["link"].as_str().unwrap_or("");
            if !seen.insert((
                e["id"].to_string(),
                c["element"].to_string(),
                link.to_string(),
            )) {
                continue;
            }
            let label = if link.is_empty() {
                String::new()
            } else {
                format!(", label=\"{}\"", dot_escape(link))
            };
            let _ = writeln!(
                s,
                "  n{} -> n{} [color=\"#666666\"{label}];",
                e["id"], c["element"]
            );
        }
    }
    for (i, r) in doc["tree"]["roots"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let cmd = r["command"]
            .as_str()
            .map_or_else(|| format!("root{i}"), str::to_string);
        let _ = writeln!(
            s,
            "  cmd{i} [shape=ellipse, style=filled, fillcolor=\"#fff3e0\", label=\"{}\"];",
            dot_escape(&cmd)
        );
        let _ = writeln!(s, "  cmd{i} -> n{};", r["id"]);
    }
    s.push_str("}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ins(op: &str, lhs: &str, rhs: &str) -> Instr {
        Instr {
            op: op.into(),
            dtype: Value::Null,
            lhs: lhs.into(),
            rhs: rhs.into(),
            offset: 0,
            user: None,
        }
    }

    #[test]
    fn rebuilds_if_else() {
        // if uin[0] == 0 { out = 2 } else { out = 1 }
        let prog = [
            ins("Store", "s[0]", "uin[0]"),
            ins("JumpIfLHSZero", "s[0]", "imm 4"),
            ins("Store", "uout[0]", "imm 1"),
            ins("Jump", "imm 0", "imm 5"),
            ins("Store", "uout[0]", "imm 2"),
            ins("Terminator", "imm 0", "imm 0"),
        ];
        let ast = build_ast(&prog, 64);
        assert_eq!(ast["structured"], true);
        let out = ast_text(&ast["outputs"]["uout[0]"], 0);
        assert_eq!(out, "((uin[0] Equal 0) ? 2 : 1)");
    }

    #[test]
    fn rejects_other_files() {
        assert!(parse(b"FRES\0\0\0\0").is_err());
    }
}
