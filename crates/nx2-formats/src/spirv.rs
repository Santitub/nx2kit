//! Minimal SPIR-V introspection: header, entry point, local size, the
//! descriptor interface and, for the convolution layers of NDVE models,
//! the weight indexing formula of `load_weights`.
//!
//! Opcodes used: 5 Name, 15 EntryPoint, 16 ExecutionMode, 21 TypeInt,
//! 22 TypeFloat, 23 TypeVector, 28 TypeArray, 29 TypeRuntimeArray,
//! 30 TypeStruct, 32 TypePointer, 33 TypeFunction, 43 Constant,
//! 54 Function, 56 FunctionEnd, 59 Variable, 61 Load, 65/66 AccessChain,
//! 71 Decorate, 72 MemberDecorate, 124 Bitcast, 128 IAdd, 130 ISub,
//! 132 IMul, 134/135 Div, 137 SMod, 177 SLessThan, 4456 TypeCooperativeMatrixKHR.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Map, Value};

use crate::error::{Error, Result};

pub const MAGIC: u32 = 0x0723_0203;

fn storage_name(sc: u32) -> String {
    match sc {
        0 => "UniformConstant".into(),
        1 => "Input".into(),
        2 => "Uniform".into(),
        4 => "Workgroup".into(),
        6 => "Private".into(),
        7 => "Function".into(),
        9 => "PushConstant".into(),
        12 => "StorageBuffer".into(),
        n => n.to_string(),
    }
}

/// An interface variable (sampler, buffer, image, push constants).
#[derive(Debug, Clone)]
pub struct Interface {
    pub id: u32,
    pub name: String,
    pub storage: String,
    pub set: Option<u32>,
    pub binding: Option<u32>,
    pub ty: String,
}

/// `(mode, operands)` of an OpExecutionMode.
pub type ExecMode = (u32, Vec<u32>);
type Function<'a> = (u32, Vec<(u32, &'a [u32])>);

#[derive(Debug, Default)]
pub struct Module {
    pub version: (u8, u8),
    pub generator: u32,
    pub bound: u32,
    pub names: HashMap<u32, String>,
    /// result id -> (type id, value)
    pub constants: BTreeMap<u32, (u32, u32)>,
    pub types: HashMap<u32, String>,
    pub arrays: HashMap<u32, (u32, Option<u32>)>,
    pub pointers: HashMap<u32, (u32, u32)>,
    /// (result, storage class, type)
    pub variables: Vec<(u32, u32, u32)>,
    pub decorations: Vec<(u32, u32, Vec<u32>)>,
    /// (execution model, function id, name)
    pub entry: Option<(u32, u32, String)>,
    /// function id -> [(mode, operands)], in declaration order
    pub exec_modes: Vec<(u32, Vec<ExecMode>)>,
    words: Vec<u32>,
}

fn words(blob: &[u8]) -> Result<Vec<u32>> {
    if !blob.len().is_multiple_of(4) {
        return Err(Error::Format("SPIR-V module length is not a multiple of 4"));
    }
    Ok(blob
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect())
}

fn read_str(w: &[u32], i: usize) -> Option<String> {
    let mut bytes = Vec::new();
    for word in w.get(i..)? {
        let b = word.to_le_bytes();
        if let Some(z) = b.iter().position(|&x| x == 0) {
            bytes.extend_from_slice(&b[..z]);
            return Some(String::from_utf8_lossy(&bytes).into_owned());
        }
        bytes.extend_from_slice(&b);
    }
    None
}

pub fn parse(blob: &[u8]) -> Result<Module> {
    let w = words(blob)?;
    if w.len() < 5 || w[0] != MAGIC {
        return Err(Error::Format("not a SPIR-V module"));
    }
    let mut m = Module {
        version: ((w[1] >> 16) as u8, (w[1] >> 8) as u8),
        generator: w[2],
        bound: w[3],
        ..Default::default()
    };
    let mut i = 5;
    while i < w.len() {
        let (wc, op) = ((w[i] >> 16) as usize, w[i] & 0xFFFF);
        if wc < 1 || i + wc > w.len() {
            return Err(Error::Invalid(format!(
                "truncated SPIR-V instruction at word {i} (op {op})"
            )));
        }
        let b = &w[i + 1..i + wc];
        match (op, wc) {
            (5, 2..) => {
                if let Some(s) = read_str(&w[..i + wc], i + 2) {
                    m.names.insert(b[0], s);
                }
            }
            (15, 3..) => {
                if let Some(s) = read_str(&w[..i + wc], i + 3) {
                    m.entry = Some((b[0], b[1], s));
                }
            }
            (16, 3..) => {
                let entry = (b[1], b[2..].to_vec());
                match m.exec_modes.iter_mut().find(|e| e.0 == b[0]) {
                    Some(e) => e.1.push(entry),
                    None => m.exec_modes.push((b[0], vec![entry])),
                }
            }
            (21, 4) => {
                m.types.insert(
                    b[0],
                    format!("i{}{}", b[1], if b[2] != 0 { "" } else { ":u" }),
                );
            }
            (22, 3) => {
                m.types.insert(b[0], format!("f{}", b[1]));
            }
            (23, 4) => {
                let el = m
                    .types
                    .get(&b[1])
                    .cloned()
                    .unwrap_or_else(|| b[1].to_string());
                m.types.insert(b[0], format!("v{}×{el}", b[2]));
            }
            (28, 4) => {
                m.arrays.insert(b[0], (b[1], Some(b[2])));
            }
            (29, 3) => {
                m.arrays.insert(b[0], (b[1], None));
            }
            (30, 2..) => {
                let members: Vec<String> = b[1..].iter().map(u32::to_string).collect();
                m.types
                    .insert(b[0], format!("struct({})", members.join(",")));
            }
            (32, 4) => {
                m.pointers.insert(b[0], (b[1], b[2]));
            }
            (33, 2..) => {
                let args: Vec<String> = b[1..].iter().map(u32::to_string).collect();
                m.types.insert(b[0], format!("fn({})", args.join(",")));
            }
            (43, 4) => {
                m.constants.insert(b[1], (b[0], b[2]));
            }
            (4456, 7) => {
                let ct = m
                    .types
                    .get(&b[1])
                    .cloned()
                    .unwrap_or_else(|| b[1].to_string());
                m.types.insert(
                    b[0],
                    format!("coopmat({ct}<{}><{}><{}><{}>)", b[2], b[3], b[4], b[5]),
                );
            }
            (59, 4..) => m.variables.push((b[1], b[2], b[0])),
            (71, 3..) => m.decorations.push((b[0], b[1], b[2..].to_vec())),
            _ => {}
        }
        i += wc;
    }
    m.words = w;
    Ok(m)
}

impl Module {
    pub fn constant(&self, id: u32) -> Option<u32> {
        self.constants.get(&id).map(|c| c.1)
    }

    pub fn type_str(&self, id: u32) -> String {
        self.type_str_seen(id, &mut Vec::new())
    }

    fn type_str_seen(&self, id: u32, seen: &mut Vec<u32>) -> String {
        if seen.contains(&id) || id > self.bound {
            return format!("%{id}");
        }
        seen.push(id);
        if let Some(n) = self.names.get(&id) {
            if n.len() > 3 && (n.contains('<') || n.contains('[')) {
                return n.clone(); // glslang names carry the shape
            }
        }
        if let Some(t) = self.types.get(&id) {
            return t.clone();
        }
        if let Some(&(el, n)) = self.arrays.get(&id) {
            let len = n
                .map(|n| self.constant(n).unwrap_or(n).to_string())
                .unwrap_or_else(|| "None".into());
            return format!("{}[{len}]", self.type_str_seen(el, &mut seen.clone()));
        }
        if let Some(&(sc, t)) = self.pointers.get(&id) {
            return format!(
                "*{}:{}",
                storage_name(sc),
                self.type_str_seen(t, &mut seen.clone())
            );
        }
        format!("%{id}")
    }

    /// `LocalSize` of the entry point.
    pub fn local_size(&self) -> Option<[u32; 3]> {
        self.entry.as_ref()?;
        self.exec_modes
            .iter()
            .flat_map(|e| &e.1)
            .find(|(mode, extra)| *mode == 17 && extra.len() == 3)
            .map(|(_, e)| [e[0], e[1], e[2]])
    }

    fn binding_of(&self, decoration: u32) -> HashMap<u32, Option<u32>> {
        let mut out = HashMap::new();
        for (target, d, extra) in &self.decorations {
            if *d == decoration {
                out.insert(*target, extra.first().copied());
            }
        }
        out
    }

    /// Interface variables of the storage classes UniformConstant, Input,
    /// Uniform, PushConstant and StorageBuffer.
    pub fn interface(&self) -> Vec<Interface> {
        let (binding, set) = (self.binding_of(33), self.binding_of(34));
        self.variables
            .iter()
            .filter(|v| [0, 1, 2, 9, 12].contains(&v.1))
            .map(|&(id, sc, ty)| Interface {
                id,
                name: self.names.get(&id).cloned().unwrap_or_default(),
                storage: storage_name(sc),
                set: set.get(&id).copied().flatten(),
                binding: binding.get(&id).copied().flatten(),
                ty: self.type_str(ty),
            })
            .collect()
    }

    /// `(function id, body instructions)` in order.
    fn functions(&self) -> Vec<Function<'_>> {
        let w = &self.words;
        let (mut out, mut cur, mut body) = (Vec::new(), None, Vec::new());
        let mut i = 5;
        while i < w.len() {
            let (wc, op) = ((w[i] >> 16) as usize, w[i] & 0xFFFF);
            if wc < 1 || i + wc > w.len() {
                break;
            }
            let b = &w[i + 1..i + wc];
            if op == 54 && wc >= 4 {
                cur = Some(b[1]);
                body = Vec::new();
            } else if op == 56 {
                if let Some(f) = cur.take() {
                    out.push((f, std::mem::take(&mut body)));
                }
            } else if cur.is_some() {
                body.push((op, b));
            }
            i += wc;
        }
        out
    }
}

// ───────────────────────── weight indexing formula ─────────────────────────
//
// The generator (glslang -> NVN2) emits a regular pattern: up to four loops
// bounded by OpSLessThan and an index into the weight buffer that is linear
// in the loop variables. The index is rebuilt by walking the SSA graph
// backwards from the AccessChain, folding the compiler's idioms
// (X*c1*c2 -> X*(c1*c2), (X*c)/c -> X, X%1 -> 0).

#[derive(Debug, Clone)]
enum Expr {
    Const(i64),
    Var(String),
    MulC(i64, Box<Expr>),
    DivC(i64, Box<Expr>),
    AddC(i64, Box<Expr>),
    Bin(char, Box<Expr>, Box<Expr>),
}

fn floor_div(a: i64, b: i64) -> i64 {
    if b == 0 {
        0
    } else {
        a.div_euclid(b) - if b < 0 && a.rem_euclid(b) != 0 { 1 } else { 0 }
    }
}
fn floor_mod(a: i64, b: i64) -> i64 {
    if b == 0 {
        0
    } else {
        a - b * floor_div(a, b)
    }
}

fn bin(op: char, a: Expr, b: Expr) -> Expr {
    use Expr::*;
    if let (Const(x), Const(y)) = (&a, &b) {
        let (x, y) = (*x, *y);
        match op {
            '+' => return Const(x + y),
            '-' => return Const(x - y),
            '*' => return Const(x * y),
            '/' => return Const(floor_div(x, y)),
            '%' => return Const(floor_mod(x, y)),
            _ => {}
        }
    }
    let (a, b) = if op == '*' && matches!(a, Const(_)) {
        (b, a)
    } else {
        (a, b)
    };
    match (op, a, b) {
        ('*', MulC(c1, x), Const(c2)) => MulC(c1 * c2, x),
        ('*', DivC(c1, x), Const(c2)) if c1 != 0 && c2 % c1 == 0 => MulC(c2 / c1, x),
        ('*', a, Const(c)) => MulC(c, Box::new(a)),
        ('/', MulC(c1, x), Const(c2)) if c2 != 0 && c1 % c2 == 0 => MulC(c1 / c2, x),
        ('/', Const(c1), Const(c2)) => Const(floor_div(c1, c2)),
        ('/', a, Const(c)) => DivC(c, Box::new(a)),
        ('%', _, Const(1)) => Const(0),
        ('+', a, b) => {
            let (a, b) = if matches!(a, Const(_)) {
                (b, a)
            } else {
                (a, b)
            };
            match (a, b) {
                (AddC(c1, x), Const(c2)) => AddC(c1 + c2, x),
                (a, Const(c)) => AddC(c, Box::new(a)),
                (a, b) => Bin('+', Box::new(a), Box::new(b)),
            }
        }
        (op, a, b) => Bin(op, Box::new(a), Box::new(b)),
    }
}

fn show(e: &Expr) -> String {
    match e {
        Expr::Const(c) => c.to_string(),
        Expr::Var(v) => v.clone(),
        Expr::MulC(c, x) => format!("({}*{c})", show(x)),
        Expr::DivC(c, x) => format!("({}/{c})", show(x)),
        Expr::AddC(c, x) => format!("({}+{c})", show(x)),
        Expr::Bin(op, a, b) => format!("({} {op} {})", show(a), show(b)),
    }
}

fn eval(e: &Expr, env: &HashMap<&str, i64>) -> i64 {
    match e {
        Expr::Const(c) => *c,
        Expr::Var(v) => env.get(v.as_str()).copied().unwrap_or(0),
        Expr::MulC(c, x) => eval(x, env) * c,
        Expr::DivC(c, x) => floor_div(eval(x, env), *c),
        Expr::AddC(c, x) => eval(x, env) + c,
        Expr::Bin(op, a, b) => {
            let (a, b) = (eval(a, env), eval(b, env));
            match op {
                '+' => a + b,
                '-' => a - b,
                '*' => a * b,
                '/' => floor_div(a, b),
                '%' => floor_mod(a, b),
                _ => 0,
            }
        }
    }
}

fn symbols<'a>(e: &'a Expr, acc: &mut BTreeSet<&'a str>) {
    match e {
        Expr::Var(v) => {
            acc.insert(v);
        }
        Expr::MulC(_, x) | Expr::DivC(_, x) | Expr::AddC(_, x) => symbols(x, acc),
        Expr::Bin(_, a, b) => {
            symbols(a, acc);
            symbols(b, acc);
        }
        Expr::Const(_) => {}
    }
}

fn max_over<'a>(
    e: &Expr,
    ranges: &[(&'a str, i64)],
    env: &mut HashMap<&'a str, i64>,
    best: &mut Option<i64>,
) {
    let Some((&(s, n), rest)) = ranges.split_first() else {
        let v = eval(e, env);
        *best = Some(best.map_or(v, |b| b.max(v)));
        return;
    };
    for v in 0..n {
        env.insert(s, v);
        max_over(e, rest, env, best);
    }
}

struct Ssa<'a> {
    m: &'a Module,
    defs: HashMap<u32, (u32, &'a [u32])>,
    chains: HashMap<u32, &'a [u32]>,
    builtin: HashMap<u32, &'static str>,
}

impl Ssa<'_> {
    fn eval(&self, id: u32, depth: usize) -> Expr {
        if depth > 256 {
            return Expr::Const(0);
        }
        if let Some(c) = self.m.constant(id) {
            return Expr::Const(c.into());
        }
        let arg = |k: usize, b: &[u32]| {
            b.get(k)
                .map_or(Expr::Const(0), |&x| self.eval(x, depth + 1))
        };
        if let Some(&(op, b)) = self.defs.get(&id) {
            return match op {
                128 => bin('+', arg(2, b), arg(3, b)),
                130 => bin('-', arg(2, b), arg(3, b)),
                132 => bin('*', arg(2, b), arg(3, b)),
                134 | 135 => bin('/', arg(2, b), arg(3, b)),
                137 => bin('%', arg(2, b), arg(3, b)),
                124 => arg(2, b), // bitcasts are transparent
                _ => match self.m.names.get(&b[2]) {
                    Some(n) => Expr::Var(n.clone()), // y, x, ci, i, ...
                    None => arg(2, b),
                },
            };
        }
        if let Some(b) = self.chains.get(&id) {
            if let Some(kind) = b.get(2).and_then(|base| self.builtin.get(base)) {
                let k = b.get(3).map_or(0, |&k| self.m.constant(k).unwrap_or(k));
                return Expr::Var(format!("{kind}[{k}]"));
            }
            return arg(2, b);
        }
        Expr::Const(0)
    }
}

/// The weight indexing formula of `load_weights`, for modules that read
/// a storage buffer at binding 2: `{loops, index, elems, bytes,
/// local_size}`, where `elems` is the exact index span (max + 1) over all
/// loop iterations and local invocations and `bytes` assumes 16-byte
/// (`uvec4`) elements. `None` for modules without a weight layer.
pub fn weight_layer(m: &Module) -> Option<Value> {
    let bindings = m.binding_of(33);
    let weights = m
        .variables
        .iter()
        .find(|v| v.1 == 12 && bindings.get(&v.0) == Some(&Some(2)))?
        .0;
    let ls = m.local_size().unwrap_or([32, 1, 1]);
    let builtin: HashMap<u32, &'static str> = m
        .decorations
        .iter()
        .filter(|d| d.1 == 11 && !d.2.is_empty())
        .map(|d| (d.0, if d.2[0] == 27 { "lid" } else { "wgid" }))
        .collect();
    for (f, body) in m.functions() {
        if !m
            .names
            .get(&f)
            .is_some_and(|n| n.starts_with("load_weights"))
        {
            continue;
        }
        let (mut loads, mut less) = (HashMap::new(), Vec::new());
        let (mut defs, mut chains) = (HashMap::new(), HashMap::new());
        let mut index = None;
        for &(op, b) in &body {
            match op {
                61 if b.len() >= 3 => {
                    loads.insert(b[1], b[2]);
                }
                177 if b.len() >= 4 => less.push((b[2], b[3])),
                _ => {}
            }
            if [128, 130, 132, 134, 135, 137, 124, 61].contains(&op) && b.len() >= 3 {
                defs.entry(b[1]).or_insert((op, b));
            }
            if (op == 65 || op == 66) && b.len() >= 2 {
                chains.entry(b[1]).or_insert(b);
                if b.len() >= 5 && b[2] == weights {
                    index = Some(b[4]);
                }
            }
        }
        let mut loops = Map::new();
        for (a, k) in less {
            if let (Some(c), Some(ptr)) = (m.constant(k), loads.get(&a)) {
                if let Some(n) = m.names.get(ptr) {
                    loops.insert(n.clone(), json!(c));
                }
            }
        }
        let Some(index) = index else { continue };
        let ssa = Ssa {
            m,
            defs,
            chains,
            builtin: builtin.clone(),
        };
        let expr = ssa.eval(index, 0);
        let mut syms = BTreeSet::new();
        symbols(&expr, &mut syms);
        let ranges: Vec<(&str, i64)> = syms
            .iter()
            .map(|&s| {
                let n = if let Some(v) = loops.get(s) {
                    v.as_i64().unwrap_or(1)
                } else if let Some(k) = s.strip_prefix("lid[").and_then(|r| r.strip_suffix(']')) {
                    k.parse::<usize>()
                        .ok()
                        .and_then(|k| ls.get(k))
                        .map_or(1, |&v| v.into())
                } else {
                    1
                };
                (s, n)
            })
            .collect();
        let mut best = None;
        max_over(&expr, &ranges, &mut HashMap::new(), &mut best);
        let span = best.unwrap_or(0) + 1;
        return Some(json!({
            "loops": loops,
            "index": show(&expr),
            "elems": span,
            "bytes": span * 16,
            "local_size": ls,
        }));
    }
    None
}
