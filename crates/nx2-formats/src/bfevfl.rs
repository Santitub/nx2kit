//! BFEVFL event flows (versions 3 and 4: BotW, TotK, Switch 2 games): the
//! flowchart of an event (actors, events, entry points) and the timeline of
//! a cutscene (clips, one-shots, cuts), as JSON; [`from_json`] writes
//! version 4 flowcharts back (every flowchart of Ocarina of Time reads back
//! the same; only the order of the string pool differs).
//!
//! Layout after leoetlino/zeldamods `evfl`. Pointers are absolute u64
//! offsets; strings are `u16` length + bytes + NUL; name tables are `DIC `
//! radix trees whose nodes are read in order.
//!
//! ```text
//! header  "BFEVFL\0\0", u16 version, .., +0x20 u16 flowcharts, u16 timelines,
//!         +0x28 Flowchart**, DIC*, Timeline**, DIC*
//! EVFL    +0x10 u16 actors, actions, queries, events, entry points;
//!         +0x20 name, actors*, events*, entry-point DIC*, entry points*
//! TLIN    +0x10 f32 duration, u16 actors, actions, clips, oneshots,
//!         subtimelines, cuts; +0x20 name, actors*, clips*, oneshots*,
//!         triggers*, subtimelines*, cuts*, params*
//! Actor   0x38: name, sub name, argument, actions*, queries*, params*,
//!         u16 actions, queries, argument entry point, concurrent clips
//! Event   0x28 (v3) / 0x30 (v4): name, u8 type, type-specific fields
//! ```

use std::cell::Cell;

use serde_json::{json, Map, Value};

use crate::error::{Error, Result};

struct R<'a> {
    d: &'a [u8],
    /// Values (and string bytes / 32) still allowed: containers can be
    /// referenced from many places, and each reference is copied. The
    /// game's own files stay under 0.06 values per byte.
    budget: Cell<usize>,
}

impl R<'_> {
    fn spend(&self, n: usize) -> Result<()> {
        let left = self.budget.get().checked_sub(n).ok_or(Error::Format(
            "BFEVFL: expands too much (containers referenced over and over)",
        ))?;
        self.budget.set(left);
        Ok(())
    }
    fn u8(&self, o: usize) -> Result<u8> {
        self.d
            .get(o)
            .copied()
            .ok_or(Error::Format("BFEVFL: truncated"))
    }
    fn u16(&self, o: usize) -> Result<u16> {
        Ok(u16::from_le_bytes(self.arr(o)?))
    }
    fn u32(&self, o: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.arr(o)?))
    }
    fn f32(&self, o: usize) -> Result<f32> {
        Ok(f32::from_le_bytes(self.arr(o)?))
    }
    fn ptr(&self, o: usize) -> Result<usize> {
        let p = u64::from_le_bytes(self.arr(o)?);
        if p > self.d.len() as u64 {
            return Err(Error::Format("BFEVFL: pointer outside the file"));
        }
        Ok(p as usize)
    }
    fn arr<const N: usize>(&self, o: usize) -> Result<[u8; N]> {
        self.d
            .get(o..o + N)
            .map(|b| b.try_into().unwrap())
            .ok_or(Error::Format("BFEVFL: truncated"))
    }
    /// The Pascal string a pointer at `o` refers to ("" for null).
    fn str_at(&self, o: usize) -> Result<String> {
        self.pstr(self.ptr(o)?)
    }
    fn pstr(&self, p: usize) -> Result<String> {
        if p == 0 {
            return Ok(String::new());
        }
        let n = self.u16(p)? as usize;
        self.spend(n / 32)?;
        let b = self
            .d
            .get(p + 2..p + 2 + n)
            .ok_or(Error::Format("BFEVFL: string outside the file"))?;
        Ok(String::from_utf8_lossy(b).into_owned())
    }
    /// Names of a `DIC ` table, in node order.
    fn dic(&self, p: usize) -> Result<Vec<String>> {
        if p == 0 {
            return Ok(Vec::new());
        }
        let n = self.u32(p + 4)? as usize;
        if n > 0x10000 {
            return Err(Error::Format("BFEVFL: implausible dictionary"));
        }
        (0..n)
            .map(|i| self.str_at(p + 8 + 16 * (i + 1) + 8))
            .collect()
    }
    fn strs(&self, p: usize, n: usize) -> Result<Vec<String>> {
        (0..n).map(|i| self.str_at(p + 8 * i)).collect()
    }
}

pub fn is_bfevfl(d: &[u8]) -> bool {
    d.starts_with(b"BFEVFL\0\0")
}

/// Container parameters as a JSON object (nested containers as objects).
fn container(r: &R, p: usize, depth: usize) -> Result<Value> {
    if p == 0 {
        return Ok(Value::Null);
    }
    if depth > 16 {
        return Err(Error::Format("BFEVFL: containers nested too deeply"));
    }
    let n = r.u16(p + 2)? as usize;
    let names = r.dic(r.ptr(p + 8)?)?;
    let mut out = Map::new();
    for i in 0..n {
        let item = r.ptr(p + 0x10 + 8 * i)?;
        let name = names.get(i).cloned().unwrap_or_else(|| format!("item{i}"));
        out.insert(name, item_value(r, item, depth)?);
    }
    Ok(Value::Object(out))
}

fn item_value(r: &R, p: usize, depth: usize) -> Result<Value> {
    let ty = r.u8(p)?;
    let n = r.u16(p + 2)? as usize;
    let v = p + 0x10;
    if n > 0x10000 {
        return Err(Error::Format("BFEVFL: implausible array"));
    }
    r.spend(1 + n)?;
    Ok(match ty {
        1 => container(r, p, depth + 1)?,
        2 => json!(r.u32(v)? as i32),
        3 => json!(r.u32(v)? != 0),
        4 => json!(r.f32(v)?),
        0 => json!({ "argument": r.str_at(v)? }),
        5 => json!(r.str_at(v)?),
        7 => Value::Array(
            (0..n)
                .map(|i| Ok(json!(r.u32(v + 4 * i)? as i32)))
                .collect::<Result<_>>()?,
        ),
        8 => Value::Array(
            (0..n)
                .map(|i| Ok(json!(r.u32(v + 4 * i)? != 0)))
                .collect::<Result<_>>()?,
        ),
        9 => Value::Array(
            (0..n)
                .map(|i| Ok(json!(r.f32(v + 4 * i)?)))
                .collect::<Result<_>>()?,
        ),
        10 => json!(r.strs(v, n)?),
        12 => json!({ "actor": r.str_at(v)?, "sub_name": r.str_at(v + 8)? }),
        13 => json!({ "custom_key": r.str_at(v)?, "key": r.str_at(v + 8)? }),
        t => json!({ "unsupported_type": t }),
    })
}

struct Actor {
    name: String,
    actions: Vec<String>,
    queries: Vec<String>,
}

fn actors(r: &R, p: usize, n: usize) -> Result<(Vec<Actor>, Vec<Value>)> {
    let mut list = Vec::new();
    let mut json = Vec::new();
    for i in 0..n {
        let a = p + 0x38 * i;
        let name = r.str_at(a)?;
        let sub = r.str_at(a + 8)?;
        let arg = r.str_at(a + 0x10)?;
        let actions = r.strs(r.ptr(a + 0x18)?, r.u16(a + 0x30)? as usize)?;
        let queries = r.strs(r.ptr(a + 0x20)?, r.u16(a + 0x32)? as usize)?;
        let mut o = Map::new();
        o.insert("name".into(), json!(name));
        if !sub.is_empty() {
            o.insert("sub_name".into(), json!(sub));
        }
        if !arg.is_empty() {
            o.insert("argument".into(), json!(arg));
        }
        o.insert("actions".into(), json!(actions));
        o.insert("queries".into(), json!(queries));
        let params = container(r, r.ptr(a + 0x28)?, 0)?;
        if !params.is_null() {
            o.insert("params".into(), params);
        }
        let entry = r.u16(a + 0x34)?;
        if entry != 0xFFFF {
            o.insert("argument_entry".into(), json!(entry));
        }
        let clips = r.u16(a + 0x36)?;
        if clips != 1 {
            o.insert("concurrent_clips".into(), json!(clips));
        }
        json.push(Value::Object(o));
        list.push(Actor {
            name: if sub.is_empty() {
                name
            } else {
                format!("{name}[{sub}]")
            },
            actions,
            queries,
        });
    }
    Ok((list, json))
}

fn pick(v: &[String], i: u16) -> Value {
    v.get(i as usize).map_or(json!(i), |s| json!(s))
}

fn flowchart(r: &R, fc: usize, version: u16) -> Result<Value> {
    if r.d.get(fc..fc + 4) != Some(b"EVFL") {
        return Err(Error::Format("BFEVFL: missing EVFL block"));
    }
    let n_actors = r.u16(fc + 0x10)? as usize;
    let n_events = r.u16(fc + 0x16)? as usize;
    let n_eps = r.u16(fc + 0x18)? as usize;
    let (acts, actors_json) = actors(r, r.ptr(fc + 0x28)?, n_actors)?;
    let ev_base = r.ptr(fc + 0x30)?;
    let ev_size = if version >= 0x0400 { 0x30 } else { 0x28 };
    let names: Vec<String> = (0..n_events)
        .map(|i| r.str_at(ev_base + ev_size * i))
        .collect::<Result<_>>()?;
    let ev_name = |i: u16| -> Value {
        if i == 0xFFFF {
            Value::Null
        } else {
            names.get(i as usize).map_or(json!(i), |s| json!(s))
        }
    };
    let actor = |i: u16| acts.get(i as usize);
    // `{"value": event}`, or `[[value, event]]` when a value repeats.
    let cases = |p: usize, n: usize| -> Result<Value> {
        let list: Vec<(u32, Value)> = (0..n)
            .map(|i| Ok((r.u32(p + 8 * i)?, ev_name(r.u16(p + 8 * i + 4)?))))
            .collect::<Result<_>>()?;
        let mut m = Map::new();
        for (v, e) in &list {
            m.insert(v.to_string(), e.clone());
        }
        Ok(if m.len() == list.len() {
            Value::Object(m)
        } else {
            Value::Array(list.into_iter().map(|(v, e)| json!([v, e])).collect())
        })
    };
    let mut events = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let e = ev_base + ev_size * i;
        let ty = r.u8(e + 8)?;
        let a = r.u16(e + 0x0A)?;
        let b = r.u16(e + 0x0C)?;
        let c = r.u16(e + 0x0E)?;
        let mut o = Map::new();
        o.insert("name".into(), json!(name));
        let params = |o: &mut Map<String, Value>| -> Result<()> {
            let p = container(r, r.ptr(e + 0x10)?, 0)?;
            if !p.is_null() {
                o.insert("params".into(), p);
            }
            Ok(())
        };
        match ty {
            0 => {
                o.insert("type".into(), json!("action"));
                let act = actor(b);
                o.insert("actor".into(), act.map_or(json!(b), |x| json!(x.name)));
                o.insert(
                    "action".into(),
                    act.map_or(json!(c), |x| pick(&x.actions, c)),
                );
                params(&mut o)?;
                o.insert("next".into(), ev_name(a));
            }
            1 => {
                o.insert("type".into(), json!("switch"));
                let act = actor(b);
                o.insert("actor".into(), act.map_or(json!(b), |x| json!(x.name)));
                o.insert(
                    "query".into(),
                    act.map_or(json!(c), |x| pick(&x.queries, c)),
                );
                params(&mut o)?;
                o.insert("cases".into(), cases(r.ptr(e + 0x18)?, a as usize)?);
            }
            2 => {
                o.insert("type".into(), json!("fork"));
                let p = r.ptr(e + 0x10)?;
                let forks: Vec<Value> = (0..a as usize)
                    .map(|k| Ok(ev_name(r.u16(p + 2 * k)?)))
                    .collect::<Result<_>>()?;
                o.insert("forks".into(), Value::Array(forks));
                o.insert("join".into(), ev_name(b));
            }
            3 => {
                o.insert("type".into(), json!("join"));
                o.insert("next".into(), ev_name(a));
            }
            4 => {
                o.insert("type".into(), json!("subflow"));
                o.insert("flowchart".into(), json!(r.str_at(e + 0x18)?));
                o.insert("entry_point".into(), json!(r.str_at(e + 0x20)?));
                params(&mut o)?;
                o.insert("next".into(), ev_name(a));
            }
            5 => {
                o.insert("type".into(), json!("subflow_switch"));
                o.insert("flowchart".into(), json!(r.str_at(e + 0x20)?));
                o.insert("entry_point".into(), json!(r.str_at(e + 0x28)?));
                params(&mut o)?;
                o.insert("cases".into(), cases(r.ptr(e + 0x18)?, a as usize)?);
            }
            6 => {
                o.insert("type".into(), json!("return"));
                o.insert("value".into(), json!(r.u32(e + 0x0C)?));
            }
            t => {
                o.insert("type".into(), json!(t));
            }
        }
        events.push(Value::Object(o));
    }
    let ep_names = r.dic(r.ptr(fc + 0x38)?)?;
    let ep_base = r.ptr(fc + 0x40)?;
    let mut eps = Map::new();
    for i in 0..n_eps {
        let p = ep_base + 0x20 * i;
        let subs_p = r.ptr(p)?;
        let n_subs = r.u16(p + 0x18)? as usize;
        let subs: Vec<Value> = (0..n_subs)
            .map(|k| Ok(ev_name(r.u16(subs_p + 2 * k)?)))
            .collect::<Result<_>>()?;
        let mut o = Map::new();
        o.insert("main_event".into(), ev_name(r.u16(p + 0x1C)?));
        if !subs.is_empty() {
            o.insert("subflow_events".into(), Value::Array(subs));
        }
        let n_vars = r.u16(p + 0x1A)? as usize;
        if n_vars > 0 {
            let names = r.dic(r.ptr(p + 8)?)?;
            let defs = r.ptr(p + 0x10)?;
            let mut vars = Map::new();
            for k in 0..n_vars {
                let v = defs + 0x10 * k;
                let value = match r.u16(v + 0x0A)? {
                    2 => json!(r.u32(v)? as i32),
                    3 => json!(r.u32(v)? != 0),
                    4 => json!(r.f32(v)?),
                    t => json!({ "unsupported_type": t }),
                };
                let name = names.get(k).cloned().unwrap_or_else(|| format!("var{k}"));
                vars.insert(name, value);
            }
            o.insert("variables".into(), Value::Object(vars));
        }
        let name = ep_names
            .get(i)
            .cloned()
            .unwrap_or_else(|| format!("entry{i}"));
        eps.insert(name, Value::Object(o));
    }
    Ok(json!({
        "name": r.str_at(fc + 0x20)?,
        "actors": actors_json,
        "entry_points": eps,
        "events": events,
    }))
}

fn timeline(r: &R, t: usize) -> Result<Value> {
    if r.d.get(t..t + 4) != Some(b"TLIN") {
        return Err(Error::Format("BFEVFL: missing TLIN block"));
    }
    let n_actors = r.u16(t + 0x14)? as usize;
    let n_clips = r.u16(t + 0x18)? as usize;
    let n_oneshots = r.u16(t + 0x1A)? as usize;
    let n_subs = r.u16(t + 0x1C)? as usize;
    let n_cuts = r.u16(t + 0x1E)? as usize;
    let (acts, actors_json) = actors(r, r.ptr(t + 0x28)?, n_actors)?;
    let who = |a: u16, b: u16| -> (Value, Value) {
        match acts.get(a as usize) {
            Some(x) => (json!(x.name), pick(&x.actions, b)),
            None => (json!(a), json!(b)),
        }
    };
    let with_params = |mut o: Map<String, Value>, p: usize| -> Result<Value> {
        let v = container(r, p, 0)?;
        if !v.is_null() {
            o.insert("params".into(), v);
        }
        Ok(Value::Object(o))
    };
    let clips_p = r.ptr(t + 0x30)?;
    let mut clips = Vec::new();
    for i in 0..n_clips {
        let c = clips_p + 0x18 * i;
        let (actor, action) = who(r.u16(c + 8)?, r.u16(c + 0x0A)?);
        let mut o = Map::new();
        o.insert("start".into(), json!(r.f32(c)?));
        o.insert("duration".into(), json!(r.f32(c + 4)?));
        o.insert("actor".into(), actor);
        o.insert("action".into(), action);
        clips.push(with_params(o, r.ptr(c + 0x10)?)?);
    }
    let one_p = r.ptr(t + 0x38)?;
    let mut oneshots = Vec::new();
    for i in 0..n_oneshots {
        let c = one_p + 0x18 * i;
        let (actor, action) = who(r.u16(c + 4)?, r.u16(c + 6)?);
        let mut o = Map::new();
        o.insert("time".into(), json!(r.f32(c)?));
        o.insert("actor".into(), actor);
        o.insert("action".into(), action);
        oneshots.push(with_params(o, r.ptr(c + 0x10)?)?);
    }
    let trig_p = r.ptr(t + 0x40)?;
    let mut triggers = Vec::new();
    if trig_p != 0 {
        for i in 0..2 * n_clips {
            let c = trig_p + 4 * i;
            let kind = match r.u8(c + 2)? {
                1 => "enter",
                2 => "leave",
                _ => continue,
            };
            triggers.push(json!({ "clip": r.u16(c)?, "type": kind }));
        }
    }
    let subs_p = r.ptr(t + 0x48)?;
    let subtimelines = r.strs(subs_p, n_subs)?;
    let cuts_p = r.ptr(t + 0x50)?;
    let mut cuts = Vec::new();
    for i in 0..n_cuts {
        let c = cuts_p + 0x18 * i;
        let mut o = Map::new();
        o.insert("start".into(), json!(r.f32(c)?));
        o.insert("name".into(), json!(r.str_at(c + 8)?));
        cuts.push(with_params(o, r.ptr(c + 0x10)?)?);
    }
    let mut o = Map::new();
    o.insert("name".into(), json!(r.str_at(t + 0x20)?));
    o.insert("duration".into(), json!(r.f32(t + 0x10)?));
    o.insert("actors".into(), Value::Array(actors_json));
    o.insert("clips".into(), Value::Array(clips));
    o.insert("oneshots".into(), Value::Array(oneshots));
    o.insert("triggers".into(), Value::Array(triggers));
    o.insert("subtimelines".into(), json!(subtimelines));
    o.insert("cuts".into(), Value::Array(cuts));
    with_params(o, r.ptr(t + 0x58)?)
}

/// The whole file as JSON: `{"name", "version", "flowchart"?, "timeline"?}`.
pub fn to_json(d: &[u8]) -> Result<Value> {
    if !is_bfevfl(d) {
        return Err(Error::Format("not a BFEVFL file"));
    }
    let r = R {
        d,
        budget: Cell::new((1 << 20) + 2 * d.len()),
    };
    let version = r.u16(8)?;
    if d.get(0x0C..0x0E) != Some(&[0xFF, 0xFE]) {
        return Err(Error::Format("BFEVFL: big-endian files are not supported"));
    }
    let name_off = r.u32(0x10)? as usize;
    let name = d
        .get(name_off..)
        .and_then(|b| b.split(|&c| c == 0).next())
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let mut out = Map::new();
    out.insert("name".into(), json!(name));
    out.insert("version".into(), json!(version >> 8));
    if r.u16(0x20)? > 0 {
        let fc = r.ptr(r.ptr(0x28)?)?;
        out.insert("flowchart".into(), flowchart(&r, fc, version)?);
    }
    if r.u16(0x22)? > 0 {
        let tl = r.ptr(r.ptr(0x38)?)?;
        out.insert("timeline".into(), timeline(&r, tl)?);
    }
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// Writing (v4 flowcharts): the JSON of `to_json` back to a file.
//
// Blocks go in Nintendo's order: header, flowchart array and DIC, empty
// timeline DIC, EVFL, actors, events, entry-point DIC and entry points, the
// data of each event (parameters, cases, forks), of each actor (parameters,
// actions, queries) and of each entry point (subflow events, variables),
// then the `STR ` pool and the `RELT` table of every pointer slot.
// Container strings are stored right after their item, names in the pool.

/// Bit `n` of a DIC key (bits counted from the last byte, low bit first).
fn key_bit(key: &[u8], n: i64) -> bool {
    let i = (n >> 3) as usize;
    i < key.len() && (key[key.len() - 1 - i] >> (n & 7)) & 1 == 1
}

/// The nodes of a `DIC ` radix tree (root first): (bit, left, right).
fn dic_tree(keys: &[&[u8]]) -> Vec<(i64, u16, u16)> {
    let mut nodes: Vec<(i64, usize, usize)> = vec![(-1, 0, 0)];
    let key_of = |i: usize| -> &[u8] {
        if i == 0 {
            b""
        } else {
            keys[i - 1]
        }
    };
    for (k, key) in keys.iter().enumerate() {
        let new = k + 1;
        let child = |nodes: &[(i64, usize, usize)], n: usize| {
            if key_bit(key, nodes[n].0) {
                nodes[n].2
            } else {
                nodes[n].1
            }
        };
        let (mut prev, mut node) = (0, nodes[0].1);
        while nodes[prev].0 < nodes[node].0 {
            prev = node;
            node = child(&nodes, node);
        }
        let other = key_of(node);
        let len = key.len().max(other.len()) as i64 * 8;
        let bit = (0..len)
            .find(|&b| key_bit(key, b) != key_bit(other, b))
            .unwrap_or(len);
        let (mut prev, mut node) = (0, nodes[0].1);
        while nodes[prev].0 < nodes[node].0 && nodes[node].0 < bit {
            prev = node;
            node = child(&nodes, node);
        }
        nodes.push(if key_bit(key, bit) {
            (bit, node, new)
        } else {
            (bit, new, node)
        });
        if prev == 0 || !key_bit(key, nodes[prev].0) {
            nodes[prev].1 = new;
        } else {
            nodes[prev].2 = new;
        }
    }
    nodes
        .into_iter()
        .map(|(b, l, r)| (b, l as u16, r as u16))
        .collect()
}

#[derive(Default)]
struct W {
    b: Vec<u8>,
    /// Slots holding a non-null pointer (for `RELT`).
    ptrs: Vec<usize>,
    /// Slots pointing at a pool string (patched when the pool is written),
    /// and whether they point past its length (the header's file name).
    pool_refs: Vec<(usize, String, bool)>,
}

fn bad(msg: impl Into<String>) -> Error {
    Error::Invalid(format!("BFEVFL JSON: {}", msg.into()))
}

impl W {
    fn pos(&self) -> usize {
        self.b.len()
    }
    fn align(&mut self, a: usize) {
        while !self.b.len().is_multiple_of(a) {
            self.b.push(0);
        }
    }
    fn zeros(&mut self, n: usize) -> usize {
        let at = self.pos();
        self.b.resize(at + n, 0);
        at
    }
    fn set16(&mut self, o: usize, v: u16) {
        self.b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn set32(&mut self, o: usize, v: u32) {
        self.b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn set64(&mut self, o: usize, v: u64) {
        self.b[o..o + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn ptr(&mut self, slot: usize, target: usize) {
        self.set64(slot, target as u64);
        self.ptrs.push(slot);
    }
    fn name(&mut self, slot: usize, s: &str) {
        self.pool_refs.push((slot, s.to_string(), false));
        self.ptrs.push(slot);
    }
    /// A string stored in place (u16 length, bytes, NUL, 2-aligned).
    fn inline_str(&mut self, s: &str) -> usize {
        self.align(2);
        let at = self.pos();
        self.b.extend_from_slice(&(s.len() as u16).to_le_bytes());
        self.b.extend_from_slice(s.as_bytes());
        self.b.push(0);
        at
    }
    /// A `DIC ` table of `keys` (in order); returns its offset.
    fn dic(&mut self, keys: &[String]) -> usize {
        self.align(8);
        let at = self.zeros(8 + 16 * (keys.len() + 1));
        self.b[at..at + 4].copy_from_slice(b"DIC ");
        self.set32(at + 4, keys.len() as u32);
        let raw: Vec<&[u8]> = keys.iter().map(|k| k.as_bytes()).collect();
        for (i, (bit, l, r)) in dic_tree(&raw).into_iter().enumerate() {
            let n = at + 8 + 16 * i;
            self.set32(n, bit as u32);
            self.set16(n + 4, l);
            self.set16(n + 6, r);
            self.name(n + 8, if i == 0 { "" } else { &keys[i - 1] });
        }
        at
    }
}

fn obj<'a>(v: &'a Value, what: &str) -> Result<&'a Map<String, Value>> {
    v.as_object()
        .ok_or_else(|| bad(format!("{what} must be an object")))
}

fn text<'a>(o: &'a Map<String, Value>, key: &str) -> &'a str {
    o.get(key).and_then(Value::as_str).unwrap_or("")
}

fn int(v: &Value, what: &str) -> Result<u64> {
    v.as_u64()
        .or_else(|| v.as_i64().map(|i| i as u64))
        .ok_or_else(|| bad(format!("{what} must be a number")))
}

/// Writes a container (header, DIC, items) and returns its offset.
fn write_container(w: &mut W, m: &Map<String, Value>, depth: usize) -> Result<usize> {
    if depth > 16 {
        return Err(bad("containers nested too deeply"));
    }
    w.align(8);
    let at = w.zeros(0x10 + 8 * m.len());
    w.b[at] = 1;
    w.set16(at + 2, m.len() as u16);
    let keys: Vec<String> = m.keys().cloned().collect();
    let dic = w.dic(&keys);
    w.ptr(at + 8, dic);
    for (i, v) in m.values().enumerate() {
        let item = write_item(w, v, depth)?;
        w.ptr(at + 0x10 + 8 * i, item);
    }
    Ok(at)
}

fn write_item(w: &mut W, v: &Value, depth: usize) -> Result<usize> {
    let float = |v: &Value| v.as_f64().map(|f| f as f32);
    let scalar = |v: &Value| -> Result<(u8, u32)> {
        Ok(match v {
            Value::Bool(b) => (3, if *b { 0x8000_0001 } else { 0 }),
            Value::Number(n) if n.is_f64() => (4, float(v).unwrap().to_bits()),
            Value::Number(n) => (
                2,
                n.as_i64()
                    .ok_or_else(|| bad("integer parameter out of range"))? as u32,
            ),
            _ => return Err(bad("unexpected parameter value")),
        })
    };
    // (type, count, strings stored after the item)
    let strings = |o: &Map<String, Value>, keys: &[&str]| -> Option<Vec<String>> {
        (o.len() == keys.len() && keys.iter().all(|k| o.get(*k).is_some_and(Value::is_string)))
            .then(|| keys.iter().map(|k| text(o, k).to_string()).collect())
    };
    w.align(8);
    match v {
        Value::Object(o) => {
            let (ty, strs) = if let Some(s) = strings(o, &["argument"]) {
                (0, s)
            } else if let Some(s) = strings(o, &["actor", "sub_name"]) {
                (12, s)
            } else if let Some(s) = strings(o, &["custom_key", "key"]) {
                (13, s)
            } else if o.contains_key("unsupported_type") {
                return Err(bad("a parameter of an unsupported type"));
            } else {
                return write_container(w, o, depth + 1);
            };
            write_strings_item(w, ty, &strs)
        }
        Value::String(s) => write_strings_item(w, 5, std::slice::from_ref(s)),
        Value::Array(a) => {
            if a.first().is_some_and(Value::is_string) {
                let strs: Vec<String> = a
                    .iter()
                    .map(|s| s.as_str().map(str::to_string))
                    .collect::<Option<_>>()
                    .ok_or_else(|| bad("mixed string array"))?;
                return write_strings_item(w, 10, &strs);
            }
            let vals: Vec<(u8, u32)> = a.iter().map(scalar).collect::<Result<_>>()?;
            // An integer in a float array (hand-written JSON) stays a float.
            let ty = if vals.iter().any(|v| v.0 == 4) {
                4
            } else {
                vals.first().map_or(2, |v| v.0)
            };
            let at = w.zeros(0x10);
            w.b[at] = ty + 5;
            w.set16(at + 2, a.len() as u16);
            for (x, (t, bits)) in a.iter().zip(vals) {
                let bits = if ty == 4 && t != 4 {
                    float(x).unwrap_or(0.0).to_bits()
                } else if t != ty {
                    return Err(bad("mixed array"));
                } else {
                    bits
                };
                w.b.extend_from_slice(&bits.to_le_bytes());
            }
            Ok(at)
        }
        _ => {
            let (ty, bits) = scalar(v)?;
            let at = w.zeros(0x10);
            w.b[at] = ty;
            w.set16(at + 2, 1);
            w.b.extend_from_slice(&bits.to_le_bytes());
            Ok(at)
        }
    }
}

fn write_strings_item(w: &mut W, ty: u8, strs: &[String]) -> Result<usize> {
    let at = w.zeros(0x10 + 8 * strs.len());
    w.b[at] = ty;
    w.set16(
        at + 2,
        if ty == 0 || ty == 5 {
            1
        } else {
            strs.len() as u16
        },
    );
    for (i, s) in strs.iter().enumerate() {
        let p = w.inline_str(s);
        w.ptr(at + 0x10 + 8 * i, p);
    }
    Ok(at)
}

/// Optional container: offset or 0.
fn params(w: &mut W, o: &Map<String, Value>) -> Result<usize> {
    match o.get("params") {
        None | Some(Value::Null) => Ok(0),
        Some(v) => write_container(w, obj(v, "params")?, 0),
    }
}

struct Names {
    events: std::collections::HashMap<String, u16>,
}

impl Names {
    /// An event reference: name, index, or null (none).
    fn event(&self, v: Option<&Value>) -> Result<u16> {
        match v {
            None | Some(Value::Null) => Ok(0xFFFF),
            Some(Value::String(s)) => self
                .events
                .get(s)
                .copied()
                .ok_or_else(|| bad(format!("no event named {s:?}"))),
            Some(v) => Ok(int(v, "event index")? as u16),
        }
    }
}

/// Index of `v` (a name or a number) in `list`.
fn index_in(list: &[String], v: Option<&Value>, what: &str) -> Result<u16> {
    match v {
        Some(Value::String(s)) => list
            .iter()
            .position(|x| x == s)
            .map(|i| i as u16)
            .ok_or_else(|| bad(format!("unknown {what} {s:?}"))),
        Some(v) => Ok(int(v, what)? as u16),
        None => Err(bad(format!("missing {what}"))),
    }
}

fn write_flowchart(w: &mut W, fc: &Map<String, Value>) -> Result<usize> {
    let empty = Vec::new();
    let actors = fc.get("actors").and_then(Value::as_array).unwrap_or(&empty);
    let events = fc.get("events").and_then(Value::as_array).unwrap_or(&empty);
    let eps_v = Value::Object(Map::new());
    let eps = obj(fc.get("entry_points").unwrap_or(&eps_v), "entry_points")?;

    struct A<'a> {
        o: &'a Map<String, Value>,
        key: String,
        actions: Vec<String>,
        queries: Vec<String>,
    }
    let strs = |o: &Map<String, Value>, k: &str| -> Vec<String> {
        o.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    let acts: Vec<A> = actors
        .iter()
        .map(|a| {
            let o = obj(a, "an actor")?;
            let (name, sub) = (text(o, "name"), text(o, "sub_name"));
            Ok(A {
                o,
                key: if sub.is_empty() {
                    name.to_string()
                } else {
                    format!("{name}[{sub}]")
                },
                actions: strs(o, "actions"),
                queries: strs(o, "queries"),
            })
        })
        .collect::<Result<_>>()?;
    let evs: Vec<&Map<String, Value>> = events
        .iter()
        .map(|e| obj(e, "an event"))
        .collect::<Result<_>>()?;
    let names = Names {
        events: evs
            .iter()
            .enumerate()
            .map(|(i, e)| (text(e, "name").to_string(), i as u16))
            .collect(),
    };
    let actor_of = |e: &Map<String, Value>| -> Result<(u16, &A)> {
        let i = match e.get("actor") {
            Some(Value::String(s)) => acts
                .iter()
                .position(|a| &a.key == s)
                .ok_or_else(|| bad(format!("unknown actor {s:?}")))?,
            v => int(v.unwrap_or(&Value::Null), "actor")? as usize,
        };
        let a = acts.get(i).ok_or_else(|| bad("actor index out of range"))?;
        Ok((i as u16, a))
    };

    w.align(8);
    let evfl = w.zeros(0x48);
    w.b[evfl..evfl + 4].copy_from_slice(b"EVFL");
    w.set16(evfl + 0x10, acts.len() as u16);
    w.set16(
        evfl + 0x12,
        acts.iter().map(|a| a.actions.len()).sum::<usize>() as u16,
    );
    w.set16(
        evfl + 0x14,
        acts.iter().map(|a| a.queries.len()).sum::<usize>() as u16,
    );
    w.set16(evfl + 0x16, evs.len() as u16);
    w.set16(evfl + 0x18, eps.len() as u16);
    w.name(evfl + 0x20, text(fc, "name"));

    let actor_base = w.zeros(0x38 * acts.len());
    w.ptr(evfl + 0x28, actor_base);
    let ev_base = w.zeros(0x30 * evs.len());
    w.ptr(evfl + 0x30, ev_base);
    let ep_names: Vec<String> = eps.keys().cloned().collect();
    let ep_dic = w.dic(&ep_names);
    w.ptr(evfl + 0x38, ep_dic);
    w.align(8);
    let ep_base = w.zeros(0x20 * eps.len());
    w.ptr(evfl + 0x40, ep_base);

    // Events.
    for (i, e) in evs.iter().enumerate() {
        let s = ev_base + 0x30 * i;
        w.name(s, text(e, "name"));
        let ty = text(e, "type");
        let cases = |w: &mut W, slot: usize| -> Result<u16> {
            let list: Vec<(u32, &Value)> = match e.get("cases") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(a)) => a
                    .iter()
                    .map(|c| match c.as_array().map(Vec::as_slice) {
                        Some([v, t]) => Ok((int(v, "case value")? as u32, t)),
                        _ => Err(bad("a case must be [value, event]")),
                    })
                    .collect::<Result<_>>()?,
                Some(v) => obj(v, "cases")?
                    .iter()
                    .map(|(value, t)| {
                        let v = value
                            .parse()
                            .map_err(|_| bad(format!("case {value:?} is not a number")))?;
                        Ok((v, t))
                    })
                    .collect::<Result<_>>()?,
            };
            if list.is_empty() {
                return Ok(0);
            }
            w.align(8);
            let at = w.zeros(8 * list.len());
            for (k, (v, target)) in list.iter().enumerate() {
                w.set32(at + 8 * k, *v);
                let t = names.event(Some(target))?;
                w.set16(at + 8 * k + 4, t);
            }
            w.ptr(slot, at);
            Ok(list.len() as u16)
        };
        let set_params = |w: &mut W| -> Result<()> {
            let p = params(w, e)?;
            if p != 0 {
                w.ptr(s + 0x10, p);
            }
            Ok(())
        };
        let code = match ty {
            "action" => {
                let (ai, a) = actor_of(e)?;
                w.set16(s + 0x0A, names.event(e.get("next"))?);
                w.set16(s + 0x0C, ai);
                w.set16(s + 0x0E, index_in(&a.actions, e.get("action"), "action")?);
                set_params(w)?;
                0
            }
            "switch" => {
                let (ai, a) = actor_of(e)?;
                w.set16(s + 0x0C, ai);
                w.set16(s + 0x0E, index_in(&a.queries, e.get("query"), "query")?);
                set_params(w)?;
                let n = cases(w, s + 0x18)?;
                w.set16(s + 0x0A, n);
                1
            }
            "fork" => {
                let forks = e.get("forks").and_then(Value::as_array).unwrap_or(&empty);
                w.set16(s + 0x0A, forks.len() as u16);
                w.set16(s + 0x0C, names.event(e.get("join"))?);
                if !forks.is_empty() {
                    w.align(8);
                    let at = w.zeros(2 * forks.len());
                    for (k, f) in forks.iter().enumerate() {
                        let t = names.event(Some(f))?;
                        w.set16(at + 2 * k, t);
                    }
                    w.ptr(s + 0x10, at);
                }
                2
            }
            "join" => {
                w.set16(s + 0x0A, names.event(e.get("next"))?);
                3
            }
            "subflow" => {
                w.set16(s + 0x0A, names.event(e.get("next"))?);
                set_params(w)?;
                w.name(s + 0x18, text(e, "flowchart"));
                w.name(s + 0x20, text(e, "entry_point"));
                4
            }
            "subflow_switch" => {
                set_params(w)?;
                let n = cases(w, s + 0x18)?;
                w.set16(s + 0x0A, n);
                w.name(s + 0x20, text(e, "flowchart"));
                w.name(s + 0x28, text(e, "entry_point"));
                5
            }
            "return" => {
                let v = e.get("value").map_or(Ok(0), |v| int(v, "return value"))?;
                w.set32(s + 0x0C, v as u32);
                6
            }
            t => return Err(bad(format!("unknown event type {t:?}"))),
        };
        w.b[s + 8] = code;
    }

    // Actors.
    for (i, a) in acts.iter().enumerate() {
        let s = actor_base + 0x38 * i;
        w.name(s, text(a.o, "name"));
        w.name(s + 8, text(a.o, "sub_name"));
        w.name(s + 0x10, text(a.o, "argument"));
        let p = params(w, a.o)?;
        if p != 0 {
            w.ptr(s + 0x28, p);
        }
        for (slot, list) in [(s + 0x18, &a.actions), (s + 0x20, &a.queries)] {
            if !list.is_empty() {
                w.align(8);
                let at = w.zeros(8 * list.len());
                for (k, n) in list.iter().enumerate() {
                    w.name(at + 8 * k, n);
                }
                w.ptr(slot, at);
            }
        }
        w.set16(s + 0x30, a.actions.len() as u16);
        w.set16(s + 0x32, a.queries.len() as u16);
        let entry =
            a.o.get("argument_entry")
                .map_or(Ok(0xFFFF), |v| int(v, "argument_entry"))?;
        w.set16(s + 0x34, entry as u16);
        let clips =
            a.o.get("concurrent_clips")
                .map_or(Ok(1), |v| int(v, "concurrent_clips"))?;
        w.set16(s + 0x36, clips as u16);
    }

    // Entry points.
    for (i, ep) in eps.values().enumerate() {
        let s = ep_base + 0x20 * i;
        let ep = obj(ep, "an entry point")?;
        w.set16(s + 0x1C, names.event(ep.get("main_event"))?);
        let subs = ep
            .get("subflow_events")
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        if !subs.is_empty() {
            w.align(8);
            let at = w.zeros(2 * subs.len());
            for (k, v) in subs.iter().enumerate() {
                let t = names.event(Some(v))?;
                w.set16(at + 2 * k, t);
            }
            w.ptr(s, at);
            w.set16(s + 0x18, subs.len() as u16);
        }
        if let Some(vars) = ep.get("variables") {
            let vars = obj(vars, "variables")?;
            let keys: Vec<String> = vars.keys().cloned().collect();
            let dic = w.dic(&keys);
            w.ptr(s + 8, dic);
            w.align(8);
            let at = w.zeros(0x10 * vars.len());
            for (k, v) in vars.values().enumerate() {
                let d = at + 0x10 * k;
                let (ty, bits) = match v {
                    Value::Bool(b) => (3, *b as u32),
                    Value::Number(n) if n.is_f64() => (4, (n.as_f64().unwrap() as f32).to_bits()),
                    Value::Number(n) => (2, n.as_i64().unwrap_or(0) as u32),
                    _ => return Err(bad("unsupported entry point variable")),
                };
                w.set32(d, bits);
                w.set16(d + 8, 1);
                w.set16(d + 0x0A, ty);
            }
            w.ptr(s + 0x10, at);
            w.set16(s + 0x1A, vars.len() as u16);
        }
    }
    Ok(evfl)
}

/// A BFEVFL file (version 4, one flowchart) from the JSON of [`to_json`].
pub fn from_json(v: &Value) -> Result<Vec<u8>> {
    let root = obj(v, "the document")?;
    if root.get("version").and_then(Value::as_u64).unwrap_or(4) != 4 {
        return Err(Error::Unsupported(
            "BFEVFL: only version 4 is written".into(),
        ));
    }
    if root.get("timeline").is_some_and(|t| !t.is_null()) {
        return Err(Error::Unsupported(
            "BFEVFL: timelines are not written yet".into(),
        ));
    }
    let fc = obj(
        root.get("flowchart").ok_or_else(|| bad("no flowchart"))?,
        "flowchart",
    )?;
    let fc_name = text(fc, "name").to_string();
    let file_name = root
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&fc_name)
        .to_string();

    let mut w = W::default();
    w.zeros(0x48);
    w.b[..8].copy_from_slice(b"BFEVFL\0\0");
    w.set16(8, 0x0400);
    w.b[0x0C..0x0F].copy_from_slice(&[0xFF, 0xFE, 3]);
    w.set16(0x20, 1);
    w.pool_refs.push((0x10, file_name, true));
    let fc_array = w.zeros(8);
    w.ptr(0x28, fc_array);
    let fc_dic = w.dic(std::slice::from_ref(&fc_name));
    w.ptr(0x30, fc_dic);
    let tl_dic = w.dic(&[]);
    w.ptr(0x40, tl_dic);
    let evfl = write_flowchart(&mut w, fc)?;
    w.ptr(fc_array, evfl);
    w.set16(0x16, evfl as u16);

    // String pool: the empty string first (DIC roots), then the others in
    // order of first use.
    w.align(8);
    let pool = w.zeros(0x18);
    w.b[pool..pool + 4].copy_from_slice(b"STR ");
    let mut at = std::collections::HashMap::new();
    at.insert(String::new(), pool + 0x14);
    let refs = std::mem::take(&mut w.pool_refs);
    for (_, s, _) in &refs {
        if !at.contains_key(s) {
            let o = w.inline_str(s);
            at.insert(s.clone(), o);
        }
    }
    w.set32(pool + 0x10, at.len() as u32 - 1);
    for (slot, s, header) in refs {
        let o = at[&s];
        if header {
            w.set32(slot, o as u32 + 2);
        } else {
            w.set64(slot, o as u64);
        }
    }
    w.set32(evfl + 4, (pool - evfl) as u32);

    // Relocation table.
    w.align(8);
    let relt = w.pos();
    let mut slots = std::mem::take(&mut w.ptrs);
    slots.retain(|&s| w.b[s..s + 8] != [0; 8]);
    slots.sort_unstable();
    slots.dedup();
    let mut entries: Vec<(u32, u32)> = Vec::new();
    for s in slots {
        match entries.last_mut() {
            Some((base, mask)) if s < *base as usize + 32 * 8 => {
                *mask |= 1 << ((s - *base as usize) / 8);
            }
            _ => entries.push((s as u32, 1)),
        }
    }
    w.zeros(0x28);
    w.b[relt..relt + 4].copy_from_slice(b"RELT");
    w.set32(relt + 4, relt as u32);
    w.set32(relt + 8, 1);
    w.set32(relt + 0x18 + 4, relt as u32);
    w.set32(relt + 0x18 + 0xC, entries.len() as u32);
    for (base, mask) in entries {
        w.b.extend_from_slice(&base.to_le_bytes());
        w.b.extend_from_slice(&mask.to_le_bytes());
    }
    w.set32(0x18, relt as u32);
    let size = w.pos() as u32;
    w.set32(0x1C, size);
    Ok(w.b)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Containers of 8 items that all point at the next one, 15 levels
    /// deep: 8^15 copies from 2 KB unless the budget stops it.
    #[test]
    fn shared_containers_do_not_explode() {
        let levels = 15;
        let size = 0x10 + 8 * 8;
        let base = 0x10; // offset 0 is the null pointer
        let mut d = vec![0u8; base + levels * size + 0x10];
        for k in 0..levels {
            let p = base + k * size;
            let next = p + size;
            d[p] = 1;
            d[p + 2] = 8;
            for i in 0..8 {
                let o = p + 0x10 + 8 * i;
                d[o..o + 8].copy_from_slice(&(next as u64).to_le_bytes());
            }
        }
        d[base + levels * size] = 1; // last: an empty container
        let r = R {
            d: &d,
            budget: Cell::new((1 << 20) + 2 * d.len()),
        };
        let e = container(&r, base, 0).unwrap_err().to_string();
        assert!(e.contains("expands too much"), "{e}");
    }

    /// A tiny v4 flowchart: one actor with one action, two events, one
    /// entry point.
    fn sample() -> Vec<u8> {
        let mut d = vec![0u8; 0x400];
        let put16 =
            |d: &mut Vec<u8>, o: usize, v: u16| d[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let put64 =
            |d: &mut Vec<u8>, o: usize, v: u64| d[o..o + 8].copy_from_slice(&v.to_le_bytes());
        let mut pool = 0x300;
        let mut s = |d: &mut Vec<u8>, text: &str| -> u64 {
            let at = pool;
            d[at..at + 2].copy_from_slice(&(text.len() as u16).to_le_bytes());
            d[at + 2..at + 2 + text.len()].copy_from_slice(text.as_bytes());
            pool += (2 + text.len() + 2) & !1;
            at as u64
        };
        d[..8].copy_from_slice(b"BFEVFL\0\0");
        put16(&mut d, 8, 0x0400);
        d[0x0C..0x0E].copy_from_slice(&[0xFF, 0xFE]);
        put16(&mut d, 0x20, 1);
        put64(&mut d, 0x28, 0x50);
        put64(&mut d, 0x50, 0x60);
        let fc = 0x60;
        d[fc..fc + 4].copy_from_slice(b"EVFL");
        put16(&mut d, fc + 0x10, 1);
        put16(&mut d, fc + 0x16, 2);
        put16(&mut d, fc + 0x18, 1);
        let n = s(&mut d, "Talk");
        put64(&mut d, fc + 0x20, n);
        put64(&mut d, fc + 0x28, 0xB0);
        put64(&mut d, fc + 0x30, 0x100);
        put64(&mut d, fc + 0x38, 0x180);
        put64(&mut d, fc + 0x40, 0x1C0);
        // Actor with one action.
        let n = s(&mut d, "Npc");
        put64(&mut d, 0xB0, n);
        put64(&mut d, 0xB0 + 0x18, 0xF0);
        put16(&mut d, 0xB0 + 0x30, 1);
        let n = s(&mut d, "Say");
        put64(&mut d, 0xF0, n);
        // Event0: action -> Event1; Event1: join, end.
        let n = s(&mut d, "Event0");
        put64(&mut d, 0x100, n);
        put16(&mut d, 0x10A, 1);
        let n = s(&mut d, "Event1");
        put64(&mut d, 0x130, n);
        d[0x138] = 3;
        put16(&mut d, 0x13A, 0xFFFF);
        // Entry point DIC with one name, entry point -> Event0.
        d[0x180..0x184].copy_from_slice(b"DIC ");
        d[0x184] = 1;
        let n = s(&mut d, "Start");
        put64(&mut d, 0x180 + 8 + 16 + 8, n);
        d
    }

    #[test]
    fn reads_flowchart() {
        let v = to_json(&sample()).unwrap();
        let fc = &v["flowchart"];
        assert_eq!(fc["name"], "Talk");
        assert_eq!(fc["actors"][0]["actions"][0], "Say");
        assert_eq!(fc["events"][0]["type"], "action");
        assert_eq!(fc["events"][0]["actor"], "Npc");
        assert_eq!(fc["events"][0]["action"], "Say");
        assert_eq!(fc["events"][0]["next"], "Event1");
        assert_eq!(fc["events"][1]["type"], "join");
        assert_eq!(fc["entry_points"]["Start"]["main_event"], "Event0");
    }

    #[test]
    fn writes_what_it_reads() {
        let v = to_json(&sample()).unwrap();
        let out = from_json(&v).unwrap();
        assert_eq!(to_json(&out).unwrap(), v);
    }

    /// Entry points of OpeningEvent: the game's own DIC nodes.
    #[test]
    fn dic_matches_the_game() {
        let keys: [&[u8]; 2] = [b"Opening_LoadingKokiriForest", b"Opening_Introduction"];
        assert_eq!(dic_tree(&keys), vec![(-1, 2, 0), (2, 0, 1), (1, 1, 2)]);
    }

    /// Every flowchart of a game: `NX2_BFEVFL_DIR=dir cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn round_trip_game_files() {
        let Ok(dir) = std::env::var("NX2_BFEVFL_DIR") else {
            return;
        };
        let mut stack = vec![std::path::PathBuf::from(dir)];
        let (mut ok, mut skipped) = (0, 0);
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if p.extension().is_none_or(|x| x != "bfevfl") {
                    continue;
                }
                let data = std::fs::read(&p).unwrap();
                let v = to_json(&data).unwrap();
                if v.get("flowchart").is_none() {
                    skipped += 1;
                    continue;
                }
                let out = from_json(&v).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
                let back = to_json(&out).unwrap();
                assert!(back == v, "{} changed", p.display());
                if let Ok(o) = std::env::var("NX2_BFEVFL_OUT") {
                    std::fs::write(format!("{o}/{}", e.file_name().to_string_lossy()), &out)
                        .unwrap();
                }
                ok += 1;
            }
        }
        eprintln!("{ok} flowcharts round-trip, {skipped} timelines skipped");
    }
}
