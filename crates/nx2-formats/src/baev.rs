//! BAEV animation events (`AnimationEventArchiveResData` in a [`bffh`]
//! container): which events (IK on/off, face changes, sounds, effects...)
//! run on which frames of an animation (`AnimationEvent/Animation/*.anim.baev`,
//! keyed by animation) or of an AS node (`AnimationEvent/AsNode/*.root.baev`,
//! keyed by the node of the `.asb`).
//!
//! ```text
//! root   +0x08 version, +0x10 u64 string pool,
//!        +0x18 array of hash entries (0x18), +0x28 array of nodes (0x18)
//! hash   u32 hash, u32 pad, array of u32 node indices
//! node   array of events (0x30), u32 hash, u32 length (frames + 1 for
//!        animations)
//! event  u64 name, array of triggers (0x18), array of holds (0x18),
//!        u32 is_hold, u32 event id
//! range  array of u64 parameter pointers, f32 start frame, f32 end frame
//!        (holds only)
//! param  u32 type (0 int, 1 float, 3 vec3, 5 string, 7 bool), u32 pad, value
//! ```
//!
//! Layout after dt-12345's `asb` tools (TotK); OoT adds the bool type.
//! OoT's hashes are not the FNV-1a of TotK: the key behind them is unknown,
//! so animation names are matched by length instead
//! ([`Archive::name_animations`]).

use serde_json::{json, Value};

use crate::bffh::{self, array, string};
use crate::bytes::Reader;
use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    Int(i32),
    Float(f32),
    Vec3([f32; 3]),
    Str(String),
    Bool(bool),
    Unknown(u32, u32),
}

#[derive(Debug, Clone)]
pub struct Range {
    pub start: f32,
    /// End frame of a hold (-1 = until the animation ends).
    pub end: Option<f32>,
    pub params: Vec<Param>,
}

#[derive(Debug, Clone)]
pub struct Event {
    pub name: String,
    pub id: u32,
    pub triggers: Vec<Range>,
    pub holds: Vec<Range>,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub hash: u32,
    pub length: u32,
    /// Animation name, when the length identifies it.
    pub name: Option<String>,
    /// Animations of the same length, when several match.
    pub candidates: Vec<String>,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone)]
pub struct Archive {
    pub version: [u8; 4],
    pub nodes: Vec<Node>,
}

pub fn is_baev(d: &[u8]) -> bool {
    bffh::is_bffh(d)
        && Reader::le(d)
            .cstr(0x28)
            .is_some_and(|c| c.ends_with("AnimationEventArchiveResData"))
}

fn param(r: &Reader, p: usize) -> Result<Param> {
    Ok(match r.u32(p)? {
        0 => Param::Int(r.i32(p + 8)?),
        1 => Param::Float(r.f32(p + 8)?),
        3 => Param::Vec3([r.f32(p + 8)?, r.f32(p + 12)?, r.f32(p + 16)?]),
        5 => Param::Str(string(r, p + 8)?),
        7 => Param::Bool(r.u32(p + 8)? != 0),
        t => Param::Unknown(t, r.u32(p + 8)?),
    })
}

fn ranges(r: &Reader, o: usize, hold: bool) -> Result<Vec<Range>> {
    let (off, n, size) = array(r, o)?;
    (0..n)
        .map(|i| {
            let e = off + i * size;
            let (po, pn, ps) = array(r, e)?;
            let params = (0..pn)
                .map(|k| param(r, r.u64(po + k * ps)? as usize))
                .collect::<Result<_>>()?;
            Ok(Range {
                start: r.f32(e + 0x10)?,
                end: if hold { Some(r.f32(e + 0x14)?) } else { None },
                params,
            })
        })
        .collect()
}

pub fn parse(d: &[u8]) -> Result<Archive> {
    let c = bffh::parse(d)?;
    if !c.class.ends_with("AnimationEventArchiveResData") {
        return Err(Error::Format("BFFH: not an animation event archive"));
    }
    let r = Reader::le(d);
    let root = c.root;
    let version = r.array::<4>(root + 8)?;
    let (off, n, size) = array(&r, root + 0x28)?;
    let mut nodes = Vec::with_capacity(n);
    for i in 0..n {
        let e = off + i * size;
        let (eo, en, es) = array(&r, e)?;
        let events = (0..en)
            .map(|j| {
                let v = eo + j * es;
                Ok(Event {
                    name: string(&r, v)?,
                    triggers: ranges(&r, v + 0x08, false)?,
                    holds: ranges(&r, v + 0x18, true)?,
                    id: r.u32(v + 0x2C)?,
                })
            })
            .collect::<Result<_>>()?;
        nodes.push(Node {
            hash: r.u32(e + 0x10)?,
            length: r.u32(e + 0x14)?,
            name: None,
            candidates: Vec::new(),
            events,
        });
    }
    Ok(Archive { version, nodes })
}

/// Longer candidate lists are left out.
const MAX_CANDIDATES: usize = 8;

impl Archive {
    /// Matches the nodes of an animation archive with the animations of
    /// its `.anim.bfres` (`(name, frames)`) by length: a node stores the
    /// frame count or the frame count + 1. The node order does not follow
    /// the names and OoT's hashes are not the FNV-1a of TotK, so this is
    /// the only link: unique matches set `name`, the rest get candidates.
    /// Returns the number of nodes named.
    pub fn name_animations(&mut self, anims: &[(String, u32)]) -> usize {
        let mut named = 0;
        for n in &mut self.nodes {
            let mut c: Vec<String> = anims
                .iter()
                .filter(|(_, f)| *f == n.length || f + 1 == n.length)
                .map(|(name, _)| name.clone())
                .collect();
            c.sort();
            if c.len() == 1 {
                n.name = c.pop();
                named += 1;
            } else if c.len() <= MAX_CANDIDATES {
                n.candidates = c;
            }
        }
        named
    }
}

fn param_json(p: &Param) -> Value {
    match p {
        Param::Int(v) => json!(v),
        Param::Float(v) => json!(v),
        Param::Vec3(v) => json!(v),
        Param::Str(v) => json!(v),
        Param::Bool(v) => json!(v),
        Param::Unknown(t, v) => json!({"type": t, "value": v}),
    }
}

fn range_json(r: &Range) -> Value {
    let mut o = json!({"start": r.start});
    if let Some(e) = r.end {
        o["end"] = json!(e);
    }
    if !r.params.is_empty() {
        o["params"] = Value::Array(r.params.iter().map(param_json).collect());
    }
    o
}

pub fn to_json(a: &Archive) -> Value {
    let nodes: Vec<Value> = a
        .nodes
        .iter()
        .map(|n| {
            let events: Vec<Value> = n
                .events
                .iter()
                .map(|e| {
                    let mut o = json!({"name": e.name, "id": e.id});
                    if !e.triggers.is_empty() {
                        o["triggers"] = Value::Array(e.triggers.iter().map(range_json).collect());
                    }
                    if !e.holds.is_empty() {
                        o["holds"] = Value::Array(e.holds.iter().map(range_json).collect());
                    }
                    o
                })
                .collect();
            let mut o = json!({"hash": format!("{:08x}", n.hash), "length": n.length});
            if let Some(name) = &n.name {
                o["animation"] = json!(name);
            } else if !n.candidates.is_empty() {
                o["candidates"] = json!(n.candidates);
            }
            o["events"] = Value::Array(events);
            o
        })
        .collect();
    json!({
        "version": format!("{}.{}.{}", a.version[2], a.version[1], a.version[0]),
        "nodes": nodes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(length: u32) -> Node {
        Node {
            hash: 0,
            length,
            name: None,
            candidates: Vec::new(),
            events: Vec::new(),
        }
    }

    #[test]
    fn names_by_length() {
        let anims: Vec<(String, u32)> =
            [("Angry", 30), ("Angry_St", 160), ("Walk", 48), ("Run", 48)]
                .iter()
                .map(|(n, f)| (n.to_string(), *f))
                .collect();
        let mut a = Archive {
            version: [0; 4],
            nodes: vec![node(161), node(30), node(49), node(7)],
        };
        assert_eq!(a.name_animations(&anims), 2);
        assert_eq!(a.nodes[0].name.as_deref(), Some("Angry_St"));
        assert_eq!(a.nodes[1].name.as_deref(), Some("Angry"));
        assert_eq!(a.nodes[2].candidates, ["Run", "Walk"]);
        assert!(a.nodes[3].name.is_none() && a.nodes[3].candidates.is_empty());
    }

    #[test]
    fn rejects_other_data() {
        assert!(parse(b"BFFH").is_err());
        assert!(!is_baev(b"ASB "));
    }
}
