//! Ampere SASS (the text `nvdisasm -b SM86` prints) to pseudo-GLSL.
//!
//! - Registers stay untyped 32-bit variables (`r12`, predicates `p0`,
//!   uniform registers `ur4`); float and integer operations are written
//!   with GLSL/C operators and functions.
//! - Constants `c[bank][offset]` take the uniform names of the program,
//!   texture handles the sampler names, and `a[...]` attribute offsets the
//!   standard NVIDIA layout (position, generic attributes as `attrN` in the
//!   vertex stage and `vN` between stages, vertex and instance ids...).
//! - Fragment outputs come from the program header (SPH): the enabled
//!   components of each render target are read from consecutive registers
//!   at `EXIT`.
//! - Values used once in the same basic block are inlined into their use;
//!   branches become `if`/`else` and `do`/`while` where the region is
//!   self-contained, and `goto` elsewhere.
//!
//! Operand layouts follow what nvdisasm prints and what the game's code
//! shows: a 2D `TEX` reads u from its first source register and v from the
//! second, and writes the components of its write mask to the pair of the
//! first destination, then to the second one. Other texture forms keep
//! their packed source registers. The result is meant to be read, not
//! compiled.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;

/// The pipeline stage of the code, for attribute names and outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Fragment,
    Other,
}

/// Names for constants and textures.
pub trait Names {
    fn constant(&self, bank: usize, offset: usize) -> Option<String>;
    fn texture(&self, handle: usize) -> Option<String>;
}

/// No names: `cb3[0x10]`, `tex_0x8`.
pub struct NoNames;

impl Names for NoNames {
    fn constant(&self, _: usize, _: usize) -> Option<String> {
        None
    }
    fn texture(&self, _: usize) -> Option<String> {
        None
    }
}

impl Names for crate::shader_archive::ResourceNames<'_> {
    fn constant(&self, bank: usize, offset: usize) -> Option<String> {
        crate::shader_archive::ResourceNames::constant(self, bank, offset)
    }
    fn texture(&self, handle: usize) -> Option<String> {
        crate::shader_archive::ResourceNames::texture(self, handle).map(str::to_string)
    }
}

/// Fragment outputs from a shader program header (0x80 bytes): the
/// register of each enabled render target component, then the sample
/// mask and depth registers.
pub fn fragment_outputs(sph: &[u8]) -> Vec<(String, u32)> {
    let word = |o: usize| {
        sph.get(o..o + 4)
            .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
    };
    let (target, flags) = (word(0x48), word(0x4C));
    let mut out = Vec::new();
    let mut reg = 0;
    for rt in 0..8 {
        for (c, name) in COMPONENTS.iter().enumerate() {
            if target >> (4 * rt + c) & 1 != 0 {
                out.push((format!("out_color{rt}.{name}"), reg));
                reg += 1;
            }
        }
    }
    if flags & 1 != 0 {
        out.push(("gl_SampleMask[0]".into(), reg));
    }
    if flags & 2 != 0 {
        out.push(("gl_FragDepth".into(), reg + 1));
    }
    out
}

const COMPONENTS: [&str; 4] = ["x", "y", "z", "w"];

// Precedence levels: lower binds tighter.
const ATOM: u8 = 0;
const UNARY: u8 = 1;
const MUL: u8 = 2;
const ADD: u8 = 3;
const SHIFT: u8 = 4;
const CMP: u8 = 5;
const EQ: u8 = 6;
const BAND: u8 = 7;
const BXOR: u8 = 8;
const BOR: u8 = 9;
const LAND: u8 = 10;
const LOR: u8 = 11;
const TERN: u8 = 12;

/// A rendered expression and the variables it reads.
#[derive(Debug, Clone)]
struct Ex {
    s: String,
    prec: u8,
    deps: BTreeSet<String>,
}

impl Ex {
    fn atom(s: impl Into<String>) -> Ex {
        Ex {
            s: s.into(),
            prec: ATOM,
            deps: BTreeSet::new(),
        }
    }

    fn var(name: &str) -> Ex {
        let mut e = Ex::atom(name);
        e.deps.insert(name.to_string());
        e
    }

    /// The expression as an operand of an operator of level `p`.
    fn at(&self, p: u8) -> String {
        if self.prec > p {
            format!("({})", self.s)
        } else {
            self.s.clone()
        }
    }

    fn join(parts: &[&Ex], s: String, prec: u8) -> Ex {
        let mut deps = BTreeSet::new();
        for p in parts {
            deps.extend(p.deps.iter().cloned());
        }
        Ex { s, prec, deps }
    }

    fn call(f: &str, args: &[&Ex]) -> Ex {
        let s = format!(
            "{f}({})",
            args.iter()
                .map(|a| a.s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        Ex::join(args, s, ATOM)
    }

    fn bin(a: &Ex, op: &str, b: &Ex, p: u8) -> Ex {
        let s = format!("{} {op} {}", a.at(p), b.at(p - 1).replace('\u{0}', ""));
        // Right operands of the same level need parentheses (a - (b + c)).
        let s = if b.prec >= p && b.prec != ATOM {
            format!("{} {op} ({})", a.at(p), b.s)
        } else {
            s
        };
        Ex::join(&[a, b], s, p)
    }

    fn neg(&self) -> Ex {
        if let Some(rest) = self.s.strip_prefix('-').filter(|_| self.prec <= UNARY) {
            return Ex {
                s: rest.to_string(),
                ..self.clone()
            };
        }
        Ex {
            s: format!("-{}", self.at(UNARY)),
            prec: UNARY,
            deps: self.deps.clone(),
        }
    }

    fn not(&self) -> Ex {
        match self.s.as_str() {
            "true" => return Ex::atom("false"),
            "false" => return Ex::atom("true"),
            _ => {}
        }
        if let Some(rest) = self.s.strip_prefix('!').filter(|_| self.prec == UNARY) {
            return match wrapped(rest) {
                Some(inner) => Ex {
                    s: inner.to_string(),
                    prec: TERN,
                    deps: self.deps.clone(),
                },
                None => Ex {
                    s: rest.to_string(),
                    prec: ATOM,
                    deps: self.deps.clone(),
                },
            };
        }
        Ex {
            s: format!("!{}", self.at(UNARY)),
            prec: UNARY,
            deps: self.deps.clone(),
        }
    }

    fn is(&self, s: &str) -> bool {
        self.s == s
    }
}

/// The inside of `(...)` when the parentheses enclose all of `s`.
fn wrapped(s: &str) -> Option<&str> {
    let inner = s.strip_prefix('(')?.strip_suffix(')')?;
    let mut depth = 0i32;
    for c in inner.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return None;
        }
    }
    (depth == 0).then_some(inner)
}

/// One operand as nvdisasm prints it.
#[derive(Debug, Clone, PartialEq)]
enum Opd {
    /// General register (`None` = RZ).
    R(Option<u32>, Mods),
    /// Uniform register (`None` = URZ).
    Ur(Option<u32>, Mods),
    /// Predicate (`None` = PT), negated.
    P(Option<u32>, bool),
    /// Uniform predicate (`None` = UPT), negated.
    Up(Option<u32>, bool),
    Imm(String, Mods),
    /// `c[bank][offset]`, or `c[bank][reg + offset]`.
    C(usize, Option<Box<Opd>>, i64, Mods),
    A(usize),
    /// `[...]` memory address.
    Mem(Vec<Opd>, i64),
    Word(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Mods {
    neg: bool,
    abs: bool,
    /// `.H0_H0`, `.B1`, `.U32`...
    sel: String,
}

fn parse_num(s: &str) -> Option<i64> {
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let v = match s.strip_prefix("0x") {
        Some(h) => i64::from_str_radix(h, 16).ok()?,
        None => s.parse().ok()?,
    };
    Some(if neg { -v } else { v })
}

fn parse_reg(s: &str) -> Option<Opd> {
    let (base, sel) = match s.find('.') {
        Some(i) => (&s[..i], s[i + 1..].trim_start_matches("reuse").to_string()),
        None => (s, String::new()),
    };
    let sel = sel.trim_start_matches('.').replace(".reuse", "");
    let mods = Mods {
        sel,
        ..Default::default()
    };
    match base {
        "RZ" => Some(Opd::R(None, mods)),
        "URZ" => Some(Opd::Ur(None, mods)),
        _ => {
            if let Some(n) = base.strip_prefix("UR").and_then(|n| n.parse().ok()) {
                Some(Opd::Ur(Some(n), mods))
            } else {
                base.strip_prefix('R')
                    .and_then(|n| n.parse().ok())
                    .map(|n| Opd::R(Some(n), mods))
            }
        }
    }
}

fn parse_operand(t: &str) -> Opd {
    let t = t.trim();
    let mut mods = Mods::default();
    let mut s = t;
    if let Some(r) = s.strip_prefix('-') {
        if !r.starts_with(|c: char| c.is_ascii_digit()) && !r.starts_with("INF") {
            mods.neg = true;
            s = r;
        }
    }
    if let Some(r) = s.strip_prefix('|').and_then(|r| r.strip_suffix('|')) {
        mods.abs = true;
        s = r;
    }
    if is_dim(s) {
        return Opd::Word(s.to_string());
    }
    if let Some(r) = s.strip_prefix('!') {
        return match parse_operand(r) {
            Opd::P(p, n) => Opd::P(p, !n),
            Opd::Up(p, n) => Opd::Up(p, !n),
            o => o,
        };
    }
    match s {
        "PT" => return Opd::P(None, false),
        "UPT" => return Opd::Up(None, false),
        _ => {}
    }
    if let Some(n) = s.strip_prefix("UP").and_then(|n| n.parse().ok()) {
        return Opd::Up(Some(n), false);
    }
    if let Some(n) = s
        .strip_prefix('P')
        .filter(|n| !n.is_empty())
        .and_then(|n| n.parse().ok())
    {
        return Opd::P(Some(n), false);
    }
    if let Some(mut r) = parse_reg(s) {
        if let Opd::R(_, m) | Opd::Ur(_, m) = &mut r {
            m.neg = mods.neg;
            m.abs = mods.abs;
        }
        return r;
    }
    if let Some(rest) = s.strip_prefix("c[") {
        // c[0x3][0x12c], c[0x6][R7+0x10]
        if let Some((bank, rest)) = rest.split_once("][") {
            let inner = rest.trim_end_matches(']');
            let bank = parse_num(bank).unwrap_or(0) as usize;
            let (reg, off) = match inner.split_once('+') {
                Some((r, o)) => (parse_reg(r).map(Box::new), parse_num(o).unwrap_or(0)),
                None => match parse_num(inner) {
                    Some(o) => (None, o),
                    None => (parse_reg(inner).map(Box::new), 0),
                },
            };
            return Opd::C(bank, reg, off, mods);
        }
    }
    if let Some(rest) = s.strip_prefix("a[").and_then(|r| r.strip_suffix(']')) {
        if let Some(o) = parse_num(rest) {
            return Opd::A(o as usize);
        }
    }
    if let Some(inner) = s.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        let mut regs = Vec::new();
        let mut off = 0;
        for part in inner.split('+') {
            let part = part.trim();
            if let Some(n) = parse_num(part) {
                off += n;
            } else if let Some(r) = parse_reg(part) {
                regs.push(r);
            }
        }
        return Opd::Mem(regs, off);
    }
    if s.starts_with(|c: char| c.is_ascii_digit() || c == '+' || c == '-' || c == '.')
        || s == "INF"
        || s.ends_with("NAN")
    {
        return Opd::Imm(t.to_string(), Mods::default());
    }
    Opd::Word(t.to_string())
}

#[derive(Debug, Clone)]
struct Inst {
    addr: u32,
    /// Guard predicate: (predicate operand).
    guard: Option<Opd>,
    op: String,
    base: String,
    mods: Vec<String>,
    ops: Vec<Opd>,
}

impl Inst {
    fn has(&self, m: &str) -> bool {
        self.mods.iter().any(|x| x == m)
    }

    /// Width in registers of a `.64` / `.96` / `.128` access.
    fn width(&self) -> u32 {
        for m in &self.mods {
            match m.as_str() {
                "64" => return 2,
                "96" => return 3,
                "128" => return 4,
                _ => {}
            }
        }
        1
    }
}

fn parse_line(line: &str) -> Option<Inst> {
    let line = line.trim();
    let rest = line.strip_prefix("/*")?;
    let (addr, rest) = rest.split_once("*/")?;
    let addr = u32::from_str_radix(addr.trim(), 16).ok()?;
    let rest = rest.split(';').next()?.trim();
    let mut words = rest.splitn(2, char::is_whitespace);
    let mut first = words.next()?.to_string();
    let mut tail = words.next().unwrap_or("").trim().to_string();
    let mut guard = None;
    if let Some(g) = first.strip_prefix('@') {
        guard = Some(parse_operand(g));
        let mut w = tail.splitn(2, char::is_whitespace);
        first = w.next()?.to_string();
        tail = w.next().unwrap_or("").trim().to_string();
    }
    let mut parts = first.split('.');
    let base = parts.next()?.to_string();
    let mods = parts.map(str::to_string).collect();
    let ops = if tail.is_empty() {
        Vec::new()
    } else {
        tail.split(',')
            .flat_map(|t| {
                // `BRX R28 -0x40f0`: space-separated operands.
                let t = t.trim();
                if t.starts_with('R') && t.contains(" -") {
                    t.split_whitespace().map(parse_operand).collect::<Vec<_>>()
                } else {
                    vec![parse_operand(t)]
                }
            })
            .collect()
    };
    Some(Inst {
        addr,
        guard,
        op: first,
        base,
        mods,
        ops,
    })
}

fn reg_name(r: u32) -> String {
    format!("r{r}")
}

fn opd_vars(o: &Opd, width: u32, out: &mut Vec<String>) {
    match o {
        Opd::R(Some(r), _) => out.extend((0..width).map(|k| reg_name(r + k))),
        Opd::Ur(Some(r), _) => out.extend((0..width).map(|k| format!("ur{}", r + k))),
        Opd::P(Some(p), _) => out.push(format!("p{p}")),
        Opd::Up(Some(p), _) => out.push(format!("up{p}")),
        Opd::C(_, Some(r), _, _) => opd_vars(r, 1, out),
        Opd::Mem(regs, _) => {
            for r in regs {
                // 64-bit addresses: the register pair.
                opd_vars(r, 2, out);
            }
        }
        _ => {}
    }
}

/// Variables an instruction writes (the destination operands, by count
/// and width) and how many leading operands are destinations.
fn destinations(i: &Inst) -> (Vec<String>, usize) {
    let mut out = Vec::new();
    let reg_dst = |o: &Opd, w: u32, out: &mut Vec<String>| opd_vars(o, w, out);
    let n = match i.base.as_str() {
        "FSETP" | "ISETP" | "PLOP3" | "DSETP" | "HSETP2" | "UISETP" | "UPLOP3" => 2,
        "AST" | "ST" | "STG" | "STS" | "STL" | "RED" | "ATOMG" | "BRA" | "BRX" | "EXIT"
        | "KILL" | "BSSY" | "BSYNC" | "NOP" | "DEPBAR" | "WARPSYNC" | "CALL" | "RET" | "BREAK"
        | "BAR" | "MEMBAR" | "ERRBAR" | "CCTL" | "BMOV" | "YIELD" | "OUT" => 0,
        "TEX" | "TLD" | "TLD4" | "TMML" | "TXQ" | "TXD" => {
            let mask = tex_mask(i);
            let comps = mask.count_ones();
            if let (Some(Opd::R(d0, _)), Some(Opd::R(d1, _))) = (i.ops.first(), i.ops.get(1)) {
                // nvdisasm prints the second destination (z, w) first.
                for v in tex_dest_regs(*d1, *d0, comps) {
                    out.push(reg_name(v));
                }
            }
            return (out, 2);
        }
        _ => 1,
    };
    let w = match i.base.as_str() {
        "CS2R" => 2,
        "IMAD" if i.has("WIDE") => 2,
        "LDC" | "ULDC" | "LDG" | "LDS" | "LDL" | "LD" | "ALD" | "MOV" => i.width(),
        _ => 1,
    };
    // Leading predicate outputs of integer ops (`IADD3 R0, P1, ...`).
    let mut count = n;
    for (k, o) in i.ops.iter().enumerate().take(n) {
        reg_dst(o, w, &mut out);
        if k == 0
            && matches!(
                i.base.trim_start_matches('U'),
                "IADD3" | "LEA" | "IMAD" | "SHFL" | "LOP3"
            )
        {
            let mut j = 1;
            while let Some(Opd::P(..) | Opd::Up(..)) = i.ops.get(j) {
                out.extend(pred_var(i.ops.get(j)));
                j += 1;
            }
            count = j;
        }
    }
    if i.base == "SHFL" || (i.base == "LOP3" && matches!(i.ops.first(), Some(Opd::P(..)))) {
        // `SHFL.BFLY PT, R4, ...` / `LOP3.LUT P1, R2, ...`: predicate, then register.
        out.clear();
        for o in i.ops.iter().take(2) {
            reg_dst(o, 1, &mut out);
        }
        count = 2;
    }
    (out, count)
}

fn tex_mask(i: &Inst) -> u32 {
    let dim = i
        .ops
        .iter()
        .position(|o| matches!(o, Opd::Word(w) if is_dim(w)));
    match dim.and_then(|d| i.ops.get(d + 1)) {
        Some(Opd::Imm(s, _)) => parse_num(s).unwrap_or(0xF) as u32 & 0xF,
        _ => {
            if i.base == "TLD4" || i.has("DC") {
                if i.base == "TLD4" {
                    0xF
                } else {
                    1
                }
            } else {
                0xF
            }
        }
    }
}

/// Registers a texture fetch writes: x and y to the pair of `first`, z
/// and w to the pair of `second` (or all to `second` when `first` is RZ).
fn tex_dest_regs(first: Option<u32>, second: Option<u32>, comps: u32) -> Vec<u32> {
    let mut regs = Vec::new();
    match (first, second) {
        (Some(a), b) => {
            regs.extend((0..comps.min(2)).map(|k| a + k));
            if let Some(b) = b {
                regs.extend((0..comps.saturating_sub(2)).map(|k| b + k));
            }
        }
        (None, Some(b)) => regs.extend((0..comps).map(|k| b + k)),
        (None, None) => {}
    }
    regs
}

/// A plain 2D `TEX` with u and v in its two source registers.
fn tex_simple(i: &Inst) -> bool {
    i.base == "TEX"
        && i.ops.iter().any(|o| matches!(o, Opd::Word(w) if w == "2D"))
        && !i.mods.iter().any(|m| {
            matches!(
                m.as_str(),
                "LL" | "LZ" | "B" | "DC" | "AOFFI" | "LB" | "MS" | "CL"
            )
        })
}

fn is_dim(w: &str) -> bool {
    matches!(
        w,
        "1D" | "2D" | "3D" | "CUBE" | "ARRAY_1D" | "ARRAY_2D" | "ARRAY_CUBE"
    )
}

/// Variables an instruction reads.
fn sources(i: &Inst, stage: Stage, outputs: &[(String, u32)]) -> Vec<String> {
    let (_, nd) = destinations(i);
    let mut out = Vec::new();
    // IPA's multiplier (1/w for perspective correction) is implied by
    // the interpolated value itself.
    let ops = if i.base == "IPA" {
        &i.ops[..(nd + 1).min(i.ops.len())]
    } else {
        &i.ops[..]
    };
    if let Some(g) = &i.guard {
        opd_vars(g, 1, &mut out);
    }
    let w = match i.base.as_str() {
        "AST" | "ST" | "STG" | "STS" | "STL" => i.width(),
        _ => 1,
    };
    let texture = matches!(i.base.as_str(), "TEX" | "TLD" | "TLD4" | "TMML" | "TXD");
    for (k, o) in ops.iter().enumerate().skip(nd) {
        let width = if texture && !tex_simple(i) {
            // Packed sources: over-approximate with the pair.
            2
        } else if i.base == "IMAD" && i.has("WIDE") && k == 3 {
            2
        } else {
            w
        };
        opd_vars(o, width, &mut out);
    }
    if i.base == "EXIT" && stage == Stage::Fragment {
        out.extend(outputs.iter().map(|(_, r)| reg_name(*r)));
    }
    out
}

fn is_branch(i: &Inst) -> bool {
    matches!(
        i.base.as_str(),
        "BRA" | "BRX" | "EXIT" | "CALL" | "RET" | "BREAK" | "JMP" | "JMX"
    )
}

fn branch_target(i: &Inst) -> Option<u32> {
    if !matches!(i.base.as_str(), "BRA" | "CALL" | "BSSY") {
        return None;
    }
    i.ops.iter().rev().find_map(|o| match o {
        Opd::Imm(s, _) | Opd::Word(s) => parse_num(s).map(|v| v as u32),
        _ => None,
    })
}

fn float_lit(s: &str) -> String {
    match s {
        "+INF" | "INF" => return "1.0 / 0.0".into(),
        "-INF" => return "-1.0 / 0.0".into(),
        _ if s.ends_with("NAN") => return "0.0 / 0.0".into(),
        _ => {}
    }
    if let Some(h) = s.strip_prefix("0x") {
        if let Ok(bits) = u32::from_str_radix(h, 16) {
            return fmt_f32(f32::from_bits(bits));
        }
    }
    match s.parse::<f64>() {
        Ok(v) => fmt_f32(v as f32),
        Err(_) => s.to_string(),
    }
}

fn fmt_f32(v: f32) -> String {
    let s = format!("{v}");
    if s.contains(['.', 'e', 'N', 'i']) {
        s
    } else {
        format!("{s}.0")
    }
}

/// A hex immediate that reads as a float (MOV is untyped).
fn looks_float(bits: u32) -> bool {
    let v = f32::from_bits(bits);
    v == 0.0 || (v.is_finite() && (1e-4..=1e6).contains(&v.abs()) && format!("{v}").len() <= 9)
}

fn int_lit(s: &str) -> String {
    match parse_num(s) {
        Some(v) if (-256..256).contains(&v) => v.to_string(),
        Some(v) if v < 0 => format!("-{:#x}", -v),
        Some(v) => format!("{v:#x}"),
        None => s.to_string(),
    }
}

fn attribute(off: usize, stage: Stage, output: bool) -> String {
    let c = COMPONENTS[(off / 4) % 4];
    match off {
        0x64 => "gl_Layer".into(),
        0x68 => "gl_ViewportIndex".into(),
        0x6C => "gl_PointSize".into(),
        0x70..=0x7F if stage == Stage::Fragment => format!("gl_FragCoord.{c}"),
        0x70..=0x7F => format!("gl_Position.{c}"),
        0x80..=0x27F => {
            let n = (off - 0x80) / 16;
            if stage == Stage::Vertex && !output {
                format!("attr{n}.{c}")
            } else {
                format!("v{n}.{c}")
            }
        }
        0x2C0..=0x2DF => format!("gl_ClipDistance[{}]", (off - 0x2C0) / 4),
        0x2E0 => "gl_PointCoord.x".into(),
        0x2E4 => "gl_PointCoord.y".into(),
        0x2F8 => "gl_InstanceID".into(),
        0x2FC => "gl_VertexID".into(),
        0x3FC => "gl_FrontFacing".into(),
        _ => format!("a[{off:#x}]"),
    }
}

/// A 3-input LUT (`a` = 0xF0, `b` = 0xCC, `c` = 0xAA) as an expression;
/// `consts[k]` fixes input k to all zeros or all ones (RZ, PT...). `None`
/// when no simple form fits.
fn lut_expr(lut: u8, x: [&Ex; 3], consts: [Option<bool>; 3], logic: bool) -> Option<Ex> {
    // Truth value for one assignment of the three inputs.
    let f = |v: [bool; 3]| lut >> ((v[0] as u8) << 2 | (v[1] as u8) << 1 | v[2] as u8) & 1 != 0;
    let assign = |free: &[usize], bits: u32| -> [bool; 3] {
        let mut v = [false; 3];
        for k in 0..3 {
            v[k] = consts[k].unwrap_or(false);
        }
        for (j, &k) in free.iter().enumerate() {
            v[k] = bits >> (free.len() - 1 - j) & 1 != 0;
        }
        v
    };
    let free: Vec<usize> = (0..3).filter(|&k| consts[k].is_none()).collect();
    // Inputs the result depends on.
    let live: Vec<usize> = free
        .iter()
        .copied()
        .filter(|&k| {
            (0..1u32 << free.len()).any(|bits| {
                let mut v = assign(&free, bits);
                let a = f(v);
                v[k] = !v[k];
                a != f(v)
            })
        })
        .collect();
    // Truth table over the live inputs (the first one is the high bit).
    let table = |ks: &[usize]| -> u32 {
        (0..1u32 << ks.len())
            .map(|bits| u32::from(f(assign(ks, bits))) << bits)
            .sum()
    };
    let (and, or, xor) = if logic {
        (("&&", LAND), ("||", LOR), ("!=", EQ))
    } else {
        (("&", BAND), ("|", BOR), ("^", BXOR))
    };
    let inv = |e: &Ex| -> Ex {
        if logic {
            e.not()
        } else {
            Ex::join(&[e], format!("~{}", e.at(UNARY)), UNARY)
        }
    };
    let b = |op: (&str, u8), l: &Ex, r: &Ex| Ex::bin(l, op.0, r, op.1);
    match live.len() {
        0 => {
            let v = f(assign(&[], 0));
            Some(Ex::atom(match (logic, v) {
                (true, false) => "false",
                (true, true) => "true",
                (false, false) => "0",
                (false, true) => "~0",
            }))
        }
        1 => {
            let e = x[live[0]];
            match table(&live) {
                0b10 => Some(e.clone()),
                0b01 => Some(inv(e)),
                _ => None,
            }
        }
        2 => {
            let (p, q) = (x[live[0]], x[live[1]]);
            match table(&live) {
                0b1000 => Some(b(and, p, q)),
                0b1110 => Some(b(or, p, q)),
                0b0110 => Some(b(xor, p, q)),
                0b0100 => Some(b(and, p, &inv(q))),
                0b0010 => Some(b(and, &inv(p), q)),
                0b0111 => Some(inv(&b(and, p, q))),
                0b0001 => Some(inv(&b(or, p, q))),
                0b1001 => Some(inv(&b(xor, p, q))),
                0b1101 => Some(b(or, p, &inv(q))),
                0b1011 => Some(b(or, &inv(p), q)),
                _ => None,
            }
        }
        _ => {
            let (p, q, r) = (x[0], x[1], x[2]);
            match lut {
                0x80 => Some(b(and, &b(and, p, q), r)),
                0xFE => Some(b(or, &b(or, p, q), r)),
                0x96 => Some(b(xor, &b(xor, p, q), r)),
                0xF8 => Some(b(or, p, &b(and, q, r))),
                0xEA => Some(b(or, &b(and, p, q), r)),
                0xA8 => Some(b(and, &b(or, p, q), r)),
                0xE0 => Some(b(and, p, &b(or, q, r))),
                0x08 => Some(b(and, &b(and, &inv(p), q), r)),
                0x40 => Some(b(and, &b(and, p, q), &inv(r))),
                0xCA if !logic => Some(Ex::join(
                    &[p, q, r],
                    format!(
                        "({} & {}) | (~{} & {})",
                        p.at(BAND),
                        q.at(BAND),
                        p.at(UNARY),
                        r.at(BAND)
                    ),
                    BOR,
                )),
                _ => None,
            }
        }
    }
}

/// One node of the structured output.
#[derive(Debug, Clone)]
enum Node {
    Stmt(String),
    /// A statement under a predicate: (condition, statement).
    Guarded(String, String),
    Label(u32),
    Goto(Option<Ex>, u32),
    If(Ex, Vec<Node>, Vec<Node>),
    DoWhile(Vec<Node>, Ex),
}

struct Pending {
    ex: Ex,
    /// Never read: dropped instead of written.
    dead: bool,
}

struct Ctx<'a> {
    stage: Stage,
    names: &'a dyn Names,
    outputs: &'a [(String, u32)],
    out: Vec<Node>,
    pending: HashMap<String, Pending>,
    /// Variables holding 1 / gl_FragCoord.w (perspective correction).
    rcp_w: HashSet<String>,
    tex_count: usize,
    used_constants: BTreeSet<String>,
    used_textures: BTreeSet<String>,
    used_inputs: BTreeSet<String>,
    used_outputs: BTreeSet<String>,
    /// Destinations of the current instruction that nothing reads.
    dead: HashSet<String>,
}

impl Ctx<'_> {
    fn emit(&mut self, s: String) {
        self.out.push(Node::Stmt(s));
    }

    /// Writes the pending expressions that read `var` before it changes.
    fn flush_readers(&mut self, var: &str) {
        let readers: Vec<String> = self
            .pending
            .iter()
            .filter(|(k, p)| k.as_str() != var && p.ex.deps.contains(var))
            .map(|(k, _)| k.clone())
            .collect();
        for r in readers {
            self.materialize(&r);
        }
    }

    fn materialize(&mut self, var: &str) {
        if let Some(p) = self.pending.remove(var) {
            if p.dead {
                return;
            }
            self.flush_readers(var);
            self.emit(format!("{var} = {};", p.ex.s));
        }
    }

    fn flush_all(&mut self) {
        let mut keys: Vec<String> = self.pending.keys().cloned().collect();
        keys.sort();
        for k in keys {
            self.materialize(&k);
        }
    }

    /// The current value of a variable.
    fn read(&mut self, var: &str) -> Ex {
        match self.pending.remove(var) {
            Some(p) => p.ex,
            None => Ex::var(var),
        }
    }
}

/// Renders a source operand in float (`f`) or integer context.
fn render(ctx: &mut Ctx, o: &Opd, float: bool) -> Ex {
    let apply = |e: Ex, m: &Mods| -> Ex {
        let mut e = e;
        if !m.sel.is_empty() {
            e = match m.sel.as_str() {
                "H0_H0" => Ex::join(&[&e], format!("unpackHalf2x16({}).x", e.s), ATOM),
                "H1_H1" => Ex::join(&[&e], format!("unpackHalf2x16({}).y", e.s), ATOM),
                "B1" => Ex::join(&[&e], format!("(({} >> 8) & 0xff)", e.s), ATOM),
                "B2" => Ex::join(&[&e], format!("(({} >> 16) & 0xff)", e.s), ATOM),
                "B3" => Ex::join(&[&e], format!("({} >> 24)", e.s), ATOM),
                _ => e,
            };
        }
        if m.abs {
            e = Ex::call("abs", &[&e]);
        }
        if m.neg {
            e = e.neg();
        }
        e
    };
    match o {
        Opd::R(None, _) => Ex::atom(if float { "0.0" } else { "0" }),
        Opd::Ur(None, _) => Ex::atom("0"),
        Opd::R(Some(r), m) => {
            let e = ctx.read(&reg_name(*r));
            apply(e, m)
        }
        Opd::Ur(Some(r), m) => {
            let e = ctx.read(&format!("ur{r}"));
            apply(e, m)
        }
        Opd::P(None, n) | Opd::Up(None, n) => Ex::atom(if *n { "false" } else { "true" }),
        Opd::P(Some(p), n) => {
            let e = ctx.read(&format!("p{p}"));
            if *n {
                e.not()
            } else {
                e
            }
        }
        Opd::Up(Some(p), n) => {
            let e = ctx.read(&format!("up{p}"));
            if *n {
                e.not()
            } else {
                e
            }
        }
        Opd::Imm(s, m) => {
            let lit = if float {
                float_lit(s)
            } else {
                match s
                    .strip_prefix("0x")
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                {
                    Some(bits) if bits > 0xFFFF && looks_float(bits) => float_lit(s),
                    _ => int_lit(s),
                }
            };
            let e = if lit.starts_with('-') {
                Ex {
                    s: lit,
                    prec: UNARY,
                    deps: BTreeSet::new(),
                }
            } else {
                Ex::atom(lit)
            };
            apply(e, m)
        }
        Opd::C(bank, None, off, m) => {
            let name = ctx
                .names
                .constant(*bank, *off as usize)
                .unwrap_or_else(|| format!("cb{bank}[{off:#x}]"));
            ctx.used_constants.insert(name.clone());
            apply(Ex::atom(name), m)
        }
        Opd::C(bank, Some(r), off, m) => {
            let idx = render(ctx, r, false);
            let s = if *off == 0 {
                format!("cb{bank}[{}]", idx.s)
            } else {
                format!("cb{bank}[{} + {off:#x}]", idx.s)
            };
            apply(Ex::join(&[&idx], s, ATOM), m)
        }
        Opd::A(off) => {
            let name = attribute(*off, ctx.stage, false);
            ctx.used_inputs.insert(name.clone());
            Ex::atom(name)
        }
        Opd::Mem(regs, off) => {
            let mut parts: Vec<Ex> = regs.iter().map(|r| render(ctx, r, false)).collect();
            if *off != 0 || parts.is_empty() {
                parts.push(Ex::atom(format!("{off:#x}")));
            }
            let refs: Vec<&Ex> = parts.iter().collect();
            let s = parts
                .iter()
                .map(|p| p.s.clone())
                .collect::<Vec<_>>()
                .join(" + ");
            Ex::join(&refs, s, ADD)
        }
        Opd::Word(w) => Ex::atom(w.clone()),
    }
}

/// Defines `var` with `ex`: inlined later when `inline`, else assigned now.
fn define(ctx: &mut Ctx, var: &str, ex: Ex, inline: bool, guard: Option<&Ex>) {
    ctx.flush_readers(var);
    if let Some(g) = guard {
        ctx.materialize(var);
        ctx.out
            .push(Node::Guarded(g.s.clone(), format!("{var} = {};", ex.s)));
        ctx.rcp_w.remove(var);
        return;
    }
    let is_rcp_w = ex.s == "1.0 / gl_FragCoord.w";
    if inline && ex.s.len() <= 160 {
        let dead = ctx.dead.contains(var);
        ctx.pending.insert(var.to_string(), Pending { ex, dead });
    } else {
        ctx.pending.remove(var);
        ctx.emit(format!("{var} = {};", ex.s));
        ctx.rcp_w.remove(var);
        if is_rcp_w {
            ctx.rcp_w.insert(var.to_string());
        }
    }
}

fn cmp_op(m: &str) -> Option<&'static str> {
    Some(match m {
        "LT" | "LTU" => "<",
        "LE" | "LEU" => "<=",
        "GT" | "GTU" => ">",
        "GE" | "GEU" => ">=",
        "EQ" | "EQU" => "==",
        "NE" | "NEU" => "!=",
        _ => return None,
    })
}

fn combine(cmp: Ex, mode: &str, pc: Ex) -> Ex {
    if pc.is("true") && mode == "AND" {
        return cmp;
    }
    if pc.is("false") && mode == "OR" {
        return cmp;
    }
    match mode {
        "OR" => Ex::bin(&cmp, "||", &pc, LOR),
        "XOR" => Ex::bin(&cmp, "!=", &pc, EQ),
        _ => Ex::bin(&cmp, "&&", &pc, LAND),
    }
}

/// Per-instruction decision: inline the value of each destination?
type Plan = Vec<HashMap<String, bool>>;

/// Per instruction: the destinations nothing reads.
type Dead = Vec<HashSet<String>>;

fn plan(
    insts: &[Inst],
    starts: &HashSet<u32>,
    stage: Stage,
    outputs: &[(String, u32)],
) -> (Plan, Dead) {
    let info: Vec<(Vec<String>, Vec<String>)> = insts
        .iter()
        .map(|i| (destinations(i).0, sources(i, stage, outputs)))
        .collect();
    let live_out = liveness(insts, starts, &info);
    let mut out = Vec::with_capacity(insts.len());
    let mut dead_all = Vec::with_capacity(insts.len());
    for (k, i) in insts.iter().enumerate() {
        let mut m = HashMap::new();
        let mut dead = HashSet::new();
        for d in &info[k].0 {
            let mut uses = 0;
            let mut escapes = true;
            let mut j = k + 1;
            loop {
                if j >= insts.len() || starts.contains(&insts[j].addr) {
                    // End of the block: does the value live on?
                    escapes = live_out[j - 1].contains(d);
                    break;
                }
                uses += info[j].1.iter().filter(|v| *v == d).count();
                if info[j].0.contains(d) {
                    if insts[j].guard.is_none() {
                        escapes = false;
                    } else {
                        uses += 2;
                    }
                    break;
                }
                if is_branch(&insts[j]) {
                    escapes = live_out[j].contains(d);
                    break;
                }
                j += 1;
            }
            let pure = !matches!(
                i.base.as_str(),
                "LDG" | "LDS" | "LDL" | "LD" | "SHFL" | "S2R"
            );
            let inline = !escapes && (uses == 0 || (uses == 1 && pure));
            m.insert(d.clone(), inline);
            if !escapes && uses == 0 {
                dead.insert(d.clone());
            }
        }
        out.push(m);
        dead_all.push(dead);
    }
    (out, dead_all)
}

/// Variables live after each block-ending instruction (indexed by
/// instruction; only block ends are filled).
fn liveness(
    insts: &[Inst],
    starts: &HashSet<u32>,
    info: &[(Vec<String>, Vec<String>)],
) -> Vec<HashSet<String>> {
    // Blocks: [begin, end) ranges split at starts and after branches.
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut b = 0;
    for k in 0..insts.len() {
        let last =
            k + 1 == insts.len() || starts.contains(&insts[k + 1].addr) || is_branch(&insts[k]);
        if last {
            blocks.push((b, k + 1));
            b = k + 1;
        }
    }
    let block_at: HashMap<u32, usize> = blocks
        .iter()
        .enumerate()
        .map(|(n, &(s, _))| (insts[s].addr, n))
        .collect();
    let mut all = HashSet::new();
    for (d, u) in info {
        all.extend(d.iter().cloned());
        all.extend(u.iter().cloned());
    }
    // Successors; `None` = unknown (indirect branch): everything is live.
    let succ: Vec<Option<Vec<usize>>> = blocks
        .iter()
        .enumerate()
        .map(|(n, &(_, e))| {
            let i = &insts[e - 1];
            let next = (n + 1 < blocks.len()).then_some(n + 1);
            let target = branch_target(i).and_then(|t| block_at.get(&t).copied());
            match i.base.as_str() {
                "BRX" | "JMX" | "RET" => None,
                "EXIT" if i.guard.is_none() => Some(Vec::new()),
                "BRA" if i.guard.is_none() => Some(target.into_iter().collect()),
                "BRA" => Some(target.into_iter().chain(next).collect()),
                _ => Some(next.into_iter().collect()),
            }
        })
        .collect();
    // Per block: uses before any (unguarded) definition, and definitions.
    let (mut gen, mut kill) = (Vec::new(), Vec::new());
    for &(s, e) in &blocks {
        let (mut g, mut kl) = (HashSet::new(), HashSet::new());
        for k in s..e {
            for u in &info[k].1 {
                if !kl.contains(u) {
                    g.insert(u.clone());
                }
            }
            if insts[k].guard.is_none() {
                kl.extend(info[k].0.iter().cloned());
            }
        }
        gen.push(g);
        kill.push(kl);
    }
    let mut live_in: Vec<HashSet<String>> = vec![HashSet::new(); blocks.len()];
    let mut live_out: Vec<HashSet<String>> = vec![HashSet::new(); blocks.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for n in (0..blocks.len()).rev() {
            let lo: HashSet<String> = match &succ[n] {
                None => all.clone(),
                Some(v) => v.iter().flat_map(|&m| live_in[m].iter().cloned()).collect(),
            };
            let li: HashSet<String> = gen[n]
                .iter()
                .cloned()
                .chain(lo.iter().filter(|v| !kill[n].contains(*v)).cloned())
                .collect();
            if li.len() != live_in[n].len() || lo.len() != live_out[n].len() {
                changed = true;
            }
            live_in[n] = li;
            live_out[n] = lo;
        }
    }
    let mut out = vec![HashSet::new(); insts.len()];
    for (n, &(_, e)) in blocks.iter().enumerate() {
        out[e - 1] = std::mem::take(&mut live_out[n]);
    }
    out
}

/// Translates a SASS listing to pseudo-GLSL. `outputs` are the fragment
/// outputs ([`fragment_outputs`]); empty for other stages.
pub fn decompile(
    listing: &str,
    stage: Stage,
    names: &dyn Names,
    outputs: &[(String, u32)],
) -> String {
    let insts: Vec<Inst> = listing.lines().filter_map(parse_line).collect();
    // Basic block starts: branch targets and instructions after branches.
    let mut starts: HashSet<u32> = insts.iter().filter_map(branch_target).collect();
    let mut targets: HashSet<u32> = insts
        .iter()
        .filter(|i| i.base != "BSSY")
        .filter_map(branch_target)
        .collect();
    for w in insts.windows(2) {
        if is_branch(&w[0]) {
            starts.insert(w[1].addr);
        }
    }
    let (plan, mut dead) = plan(&insts, &starts, stage, outputs);
    let mut ctx = Ctx {
        stage,
        names,
        outputs,
        out: Vec::new(),
        pending: HashMap::new(),
        rcp_w: HashSet::new(),
        tex_count: 0,
        used_constants: BTreeSet::new(),
        used_textures: BTreeSet::new(),
        used_inputs: BTreeSet::new(),
        used_outputs: BTreeSet::new(),
        dead: HashSet::new(),
    };
    for (k, i) in insts.iter().enumerate() {
        if starts.contains(&i.addr) {
            ctx.flush_all();
            if targets.contains(&i.addr) {
                ctx.out.push(Node::Label(i.addr));
            }
        }
        // `BRA` to itself after the last `EXIT` is padding.
        if i.base == "BRA" && branch_target(i) == Some(i.addr) {
            targets.remove(&i.addr);
            continue;
        }
        ctx.dead = std::mem::take(&mut dead[k]);
        translate(&mut ctx, i, &plan[k]);
        if is_branch(i) {
            ctx.flush_all();
        }
    }
    ctx.flush_all();
    let nodes = structure(std::mem::take(&mut ctx.out));
    let mut gotos = HashSet::new();
    collect_gotos(&nodes, &mut gotos);

    let mut s = String::new();
    let stage_name = match stage {
        Stage::Vertex => "vertex",
        Stage::Fragment => "fragment",
        Stage::Other => "shader",
    };
    writeln!(
        s,
        "// Pseudo-GLSL of a {stage_name} stage, decompiled from Ampere SASS by nx2."
    )
    .unwrap();
    writeln!(
        s,
        "// rN: untyped 32-bit registers; pN: predicates; urN: uniform registers."
    )
    .unwrap();
    let list = |s: &mut String, title: &str, set: &BTreeSet<String>| {
        if !set.is_empty() {
            writeln!(s, "// {title}:").unwrap();
            for n in set {
                writeln!(s, "//   {n}").unwrap();
            }
        }
    };
    let named: BTreeSet<String> = ctx
        .used_constants
        .iter()
        .filter(|n| !n.starts_with("cb"))
        .cloned()
        .collect();
    list(&mut s, "uniforms", &named);
    list(&mut s, "textures", &ctx.used_textures);
    list(&mut s, "inputs", &ctx.used_inputs);
    list(&mut s, "outputs", &ctx.used_outputs);
    s.push_str("\nvoid main() {\n");
    print(&nodes, 1, &gotos, &mut s);
    s.push_str("}\n");
    s
}

fn translate(ctx: &mut Ctx, i: &Inst, plan: &HashMap<String, bool>) {
    let guard = i.guard.as_ref().map(|g| render(ctx, g, false));
    let guard_ref = guard.as_ref();
    let inl = |v: &str| plan.get(v).copied().unwrap_or(false);
    let (dsts, nd) = destinations(i);
    let src: Vec<Opd> = i.ops.iter().skip(nd).cloned().collect();
    let base = i.base.trim_start_matches('U');
    let base = if i.base.starts_with('U') && i.base != "UMOV" {
        base
    } else if i.base == "UMOV" {
        "MOV"
    } else {
        i.base.as_str()
    };
    let sat = i.has("SAT");
    let finish = |ctx: &mut Ctx, ex: Ex| -> Ex {
        let mut ex = ex;
        for (m, f) in [("D2", "/ 2.0"), ("D4", "/ 4.0"), ("D8", "/ 8.0")] {
            if i.has(m) {
                ex = Ex::join(&[&ex], format!("{} {f}", ex.at(MUL)), MUL);
            }
        }
        for (m, f) in [("M2", "* 2.0"), ("M4", "* 4.0"), ("M8", "* 8.0")] {
            if i.has(m) {
                ex = Ex::join(&[&ex], format!("{} {f}", ex.at(MUL)), MUL);
            }
        }
        let _ = ctx;
        if sat {
            Ex::call("saturate", &[&ex])
        } else {
            ex
        }
    };
    let one = |ctx: &mut Ctx, ex: Ex| {
        if let Some(d) = dsts.first() {
            let ex = finish(ctx, ex);
            define(ctx, d, ex, inl(d), guard_ref);
        }
    };
    let f = |ctx: &mut Ctx, k: usize| render(ctx, &src[k.min(src.len().saturating_sub(1))], true);
    let n = |ctx: &mut Ctx, k: usize| render(ctx, &src[k.min(src.len().saturating_sub(1))], false);
    if src.is_empty()
        && !matches!(
            base,
            "EXIT" | "KILL" | "RET" | "NOP" | "BSYNC" | "WARPSYNC" | "BREAK" | "DEPBAR"
        )
    {
        return;
    }
    match base {
        "FADD" => {
            let (a, b) = (f(ctx, 0), f(ctx, 1));
            one(ctx, add(&a, &b));
        }
        "FMUL" => {
            let (a, b) = (f(ctx, 0), f(ctx, 1));
            let mut ex = mul(&a, &b);
            if let (true, Some(attr)) = (ctx.stage == Stage::Fragment, perspective(ctx, i, &a, &b))
            {
                ex = attr;
            }
            one(ctx, ex);
        }
        "FFMA" => {
            let (a, b, c) = (f(ctx, 0), f(ctx, 1), f(ctx, 2));
            one(ctx, add(&mul(&a, &b), &c));
        }
        "FMNMX" | "IMNMX" | "FMNMX64" => {
            let float = base == "FMNMX";
            let a = render(ctx, &src[0], float);
            let b = render(ctx, &src[1], float);
            let p = render(ctx, &src[2], false);
            let ex = match p.s.as_str() {
                "true" => Ex::call("min", &[&a, &b]),
                "false" => Ex::call("max", &[&a, &b]),
                _ => Ex::join(
                    &[&p, &a, &b],
                    format!(
                        "{} ? min({}, {}) : max({}, {})",
                        p.at(TERN - 1),
                        a.s,
                        b.s,
                        a.s,
                        b.s
                    ),
                    TERN,
                ),
            };
            one(ctx, ex);
        }
        "MUFU" => {
            let a = f(ctx, 0);
            let one_ = Ex::atom("1.0");
            let ex = match i.mods.first().map(String::as_str) {
                Some("RCP") => Ex::bin(&one_, "/", &a, MUL),
                Some("RSQ") => Ex::call("inversesqrt", &[&a]),
                Some("SQRT") => Ex::call("sqrt", &[&a]),
                Some("EX2") => exp2(&a),
                Some("LG2") => Ex::call("log2", &[&a]),
                Some("SIN") => Ex::call("sin", &[&mul(&Ex::atom("6.2831855"), &a)]),
                Some("COS") => Ex::call("cos", &[&mul(&Ex::atom("6.2831855"), &a)]),
                Some("TANH") => Ex::call("tanh", &[&a]),
                Some(m) => Ex::call(&format!("mufu_{}", m.to_lowercase()), &[&a]),
                None => a,
            };
            one(ctx, ex);
        }
        "MOV" | "R2UR" | "S2UR" => {
            let a = n(ctx, 0);
            for (k, d) in dsts.iter().enumerate() {
                let v = if k == 0 {
                    a.clone()
                } else {
                    Ex::atom(format!("hi{k}({})", a.s))
                };
                define(ctx, d, v, inl(d), guard_ref);
            }
        }
        "CS2R" => {
            let v = match &src[0] {
                Opd::Word(w) if w == "SRZ" => Ex::atom("0"),
                Opd::Word(w) => Ex::atom(w.to_lowercase()),
                _ => Ex::atom("0"),
            };
            for d in &dsts {
                define(ctx, d, v.clone(), inl(d), guard_ref);
            }
        }
        "S2R" => {
            let name = match &src[0] {
                Opd::Word(w) => match w.as_str() {
                    "SR_TID.X" => "gl_LocalInvocationID.x".to_string(),
                    "SR_TID.Y" => "gl_LocalInvocationID.y".to_string(),
                    "SR_TID.Z" => "gl_LocalInvocationID.z".to_string(),
                    "SR_CTAID.X" => "gl_WorkGroupID.x".to_string(),
                    "SR_CTAID.Y" => "gl_WorkGroupID.y".to_string(),
                    "SR_CTAID.Z" => "gl_WorkGroupID.z".to_string(),
                    "SR_LANEID" => "gl_SubgroupInvocationID".to_string(),
                    w => w.to_lowercase(),
                },
                _ => "sr".to_string(),
            };
            one(ctx, Ex::atom(name));
        }
        "IPA" => {
            let a = n(ctx, 0);
            one(ctx, a);
        }
        "ALD" => {
            if let Opd::A(off) = &src[0] {
                for (k, d) in dsts.iter().enumerate() {
                    let name = attribute(off + 4 * k, ctx.stage, false);
                    ctx.used_inputs.insert(name.clone());
                    define(ctx, d, Ex::atom(name), inl(d), guard_ref);
                }
            }
        }
        "AST" => {
            if let (Some(Opd::A(off)), Some(Opd::R(Some(r), _))) = (i.ops.first(), i.ops.get(1)) {
                for k in 0..i.width() {
                    let name = attribute(off + 4 * k as usize, ctx.stage, true);
                    let v = ctx.read(&reg_name(r + k));
                    ctx.used_outputs.insert(name.clone());
                    stmt(ctx, guard_ref, format!("{name} = {};", v.s));
                }
            }
        }
        "LDC" | "ULDC" | "LDG" | "LDS" | "LDL" | "LD" => {
            let w = dsts.len();
            // A wide load from an indexed bank reads the index once per
            // component: keep it in its variable.
            if let (true, Opd::C(_, Some(r), _, _)) = (w > 1, &src[0]) {
                let mut v = Vec::new();
                opd_vars(r, 1, &mut v);
                for x in v {
                    ctx.materialize(&x);
                }
            }
            let a = n(ctx, 0);
            if w <= 1 {
                let ex = match base {
                    "LDC" | "LDC64" => a,
                    _ => Ex::join(&[&a], format!("load_{}({})", space(base), a.s), ATOM),
                };
                one(ctx, ex);
            } else {
                let k = ctx.tex_count;
                ctx.tex_count += 1;
                let t = format!("m{k}");
                let rhs = match base {
                    "LDC" => format!("{}{}", a.s, "[0..]"),
                    _ => format!("load_{}{}({})", space(base), 32 * w, a.s),
                };
                let rhs = if base == "LDC" {
                    // Consecutive constants: name each one.
                    for (j, d) in dsts.iter().enumerate() {
                        let ex = match &src[0] {
                            Opd::C(bank, None, off, m) => render(
                                ctx,
                                &Opd::C(*bank, None, off + 4 * j as i64, m.clone()),
                                false,
                            ),
                            Opd::C(bank, Some(r), off, m) => render(
                                ctx,
                                &Opd::C(*bank, Some(r.clone()), off + 4 * j as i64, m.clone()),
                                false,
                            ),
                            _ => Ex::join(&[&a], format!("{}[{j}]", a.s), ATOM),
                        };
                        define(ctx, d, ex, inl(d), guard_ref);
                    }
                    let _ = rhs;
                    return;
                } else {
                    rhs
                };
                stmt(ctx, guard_ref, format!("uvec{w} {t} = {rhs};"));
                for (j, d) in dsts.iter().enumerate() {
                    define(
                        ctx,
                        d,
                        Ex::atom(format!("{t}.{}", COMPONENTS[j])),
                        inl(d),
                        None,
                    );
                }
            }
        }
        "ST" | "STG" | "STS" | "STL" => {
            let a = render(ctx, &i.ops[0], false);
            let vals: Vec<String> = match i.ops.get(1) {
                Some(Opd::R(Some(r), _)) => (0..i.width())
                    .map(|k| ctx.read(&reg_name(r + k)).s)
                    .collect(),
                Some(o) => vec![render(ctx, o, false).s],
                None => Vec::new(),
            };
            stmt(
                ctx,
                guard_ref,
                format!("store_{}({}, {});", space(base), a.s, vals.join(", ")),
            );
        }
        "TEX" | "TLD" | "TLD4" | "TMML" | "TXD" => texture(ctx, i, &dsts, guard_ref, plan),
        "FSETP" | "ISETP" | "DSETP" => {
            let float = base != "ISETP";
            let cmp = i
                .mods
                .iter()
                .find_map(|m| cmp_op(m).map(|c| (m.clone(), c)));
            let mode = i
                .mods
                .iter()
                .find(|m| matches!(m.as_str(), "AND" | "OR" | "XOR"))
                .cloned()
                .unwrap_or_else(|| "AND".into());
            let a = render(ctx, &src[0], float);
            let b = render(ctx, &src[1], float);
            let pc = src
                .get(2)
                .map(|o| render(ctx, o, false))
                .unwrap_or(Ex::atom("true"));
            let c = match &cmp {
                Some((_, op)) => Ex::bin(
                    &a,
                    op,
                    &b,
                    if op.contains('=')
                        && op.len() == 2
                        && (op.starts_with('=') || op.starts_with('!'))
                    {
                        EQ
                    } else {
                        CMP
                    },
                ),
                None => Ex::call(
                    &format!("cmp_{}", i.mods.first().map_or("", |s| s).to_lowercase()),
                    &[&a, &b],
                ),
            };
            let c = if i.has("EX") {
                let chain = src
                    .get(3)
                    .map(|o| render(ctx, o, false))
                    .unwrap_or(Ex::atom("true"));
                match cmp.as_ref().map(|c| c.1) {
                    Some("!=") => Ex::bin(&c, "||", &chain, LOR),
                    Some("==") => Ex::bin(&c, "&&", &chain, LAND),
                    _ => Ex::call("cmp64", &[&c, &chain]),
                }
            } else {
                c
            };
            if let Some(d) = pred_var(i.ops.first()) {
                let ex = combine(c.clone(), &mode, pc.clone());
                define(ctx, &d, ex, inl(&d), guard_ref);
            }
            if let Some(d) = pred_var(i.ops.get(1)) {
                let ex = combine(c.not(), &mode, pc);
                define(ctx, &d, ex, inl(&d), guard_ref);
            }
        }
        "FSET" => {
            let cmp = i.mods.iter().find_map(|m| cmp_op(m));
            let (a, b) = (f(ctx, 0), f(ctx, 1));
            let c = match cmp {
                Some(op) => Ex::bin(&a, op, &b, CMP),
                None => Ex::call("cmp", &[&a, &b]),
            };
            let pc = src
                .get(2)
                .map(|o| render(ctx, o, false))
                .unwrap_or(Ex::atom("true"));
            let c = combine(c, "AND", pc);
            let ex = if i.has("BF") {
                Ex::join(&[&c], format!("{} ? 1.0 : 0.0", c.at(TERN - 1)), TERN)
            } else {
                Ex::join(&[&c], format!("{} ? ~0 : 0", c.at(TERN - 1)), TERN)
            };
            one(ctx, ex);
        }
        "FSEL" | "SEL" => {
            let float = base == "FSEL";
            let a = render(ctx, &src[0], float);
            let b = render(ctx, &src[1], float);
            let p = render(ctx, &src[2], false);
            let (p, a, b) = if p.prec == UNARY && p.s.starts_with('!') {
                (p.not(), b, a)
            } else {
                (p, a, b)
            };
            let ex = match p.s.as_str() {
                "true" => a,
                "false" => b,
                _ => Ex::join(
                    &[&p, &a, &b],
                    format!(
                        "{} ? {} : {}",
                        p.at(TERN - 1),
                        a.at(TERN - 1),
                        b.at(TERN - 1)
                    ),
                    TERN,
                ),
            };
            one(ctx, ex);
        }
        "IADD3" | "IADD" => {
            let terms: Vec<Ex> = (0..src.len().min(3)).map(|k| n(ctx, k)).collect();
            let mut acc: Option<Ex> = None;
            for t in terms {
                if t.is("0") {
                    continue;
                }
                acc = Some(match acc {
                    None => t,
                    Some(a) if t.prec == UNARY && t.s.starts_with('-') => {
                        Ex::bin(&a, "-", &t.neg(), ADD)
                    }
                    Some(a) => Ex::bin(&a, "+", &t, ADD),
                });
            }
            one(ctx, acc.unwrap_or(Ex::atom("0")));
        }
        "IMAD" => {
            let (a, b, c) = (n(ctx, 0), n(ctx, 1), n(ctx, 2));
            let ex = if i.has("MOV") {
                c
            } else if i.has("SHL") {
                Ex::bin(&a, "*", &b, MUL)
            } else if i.has("HI") {
                Ex::call("mulhi", &[&a, &b, &c])
            } else {
                let m = if a.is("0") || b.is("0") {
                    Ex::atom("0")
                } else {
                    Ex::bin(&a, "*", &b, MUL)
                };
                if c.is("0") {
                    m
                } else if m.is("0") {
                    c
                } else {
                    Ex::bin(&m, "+", &c, ADD)
                }
            };
            if i.has("WIDE") && dsts.len() == 2 {
                stmt(
                    ctx,
                    guard_ref,
                    format!("{}:{} = {}; // 64-bit", dsts[0], dsts[1], ex.s),
                );
                for d in &dsts {
                    ctx.flush_readers(d);
                    ctx.pending.remove(d);
                }
            } else {
                one(ctx, ex);
            }
        }
        "LEA" => {
            let (a, b) = (n(ctx, 0), n(ctx, 1));
            let s = src
                .last()
                .map(|o| render(ctx, o, false))
                .unwrap_or(Ex::atom("0"));
            let sh = Ex::bin(&a, "<<", &s, SHIFT);
            one(ctx, Ex::bin(&sh, "+", &b, ADD));
        }
        "SHF" => {
            let (a, s, c) = (n(ctx, 0), n(ctx, 1), n(ctx, 2));
            let left = i.has("L");
            let ex = if left && c.is("0") {
                Ex::bin(&a, "<<", &s, SHIFT)
            } else if !left && a.is("0") && i.has("HI") {
                Ex::bin(&c, ">>", &s, SHIFT)
            } else if !left && c.is("0") {
                Ex::bin(&a, ">>", &s, SHIFT)
            } else {
                Ex::call(if left { "shf_l" } else { "shf_r" }, &[&a, &s, &c])
            };
            one(ctx, ex);
        }
        "LOP3" | "PLOP3" => {
            let logic = base == "PLOP3";
            let (x0, x1, x2) = (n(ctx, 0), n(ctx, 1), n(ctx, 2));
            let lut = src
                .get(3)
                .and_then(|o| match o {
                    Opd::Imm(s, _) => parse_num(s),
                    _ => None,
                })
                .unwrap_or(0) as u8;
            let consts = [&x0, &x1, &x2].map(|e| match e.s.as_str() {
                "0" | "false" => Some(false),
                "true" => Some(true),
                _ => None,
            });
            let ex = lut_expr(lut, [&x0, &x1, &x2], consts, logic)
                .unwrap_or_else(|| Ex::call(&format!("lop3_{lut:02x}"), &[&x0, &x1, &x2]));
            if logic {
                if let Some(d) = pred_var(i.ops.first()) {
                    define(ctx, &d, ex, inl(&d), guard_ref);
                }
            } else if matches!(i.ops.first(), Some(Opd::P(..))) {
                // LOP3.LUT P1, R2, ...: predicate = result != 0.
                for (k, o) in i.ops.iter().take(2).enumerate() {
                    match (k, o) {
                        (0, Opd::P(Some(p), _)) => {
                            let d = format!("p{p}");
                            let e = Ex::bin(&ex, "!=", &Ex::atom("0"), EQ);
                            define(ctx, &d, e, inl(&d), guard_ref);
                        }
                        (1, Opd::R(Some(r), _)) => {
                            let d = reg_name(*r);
                            define(ctx, &d, ex.clone(), inl(&d), guard_ref);
                        }
                        _ => {}
                    }
                }
            } else {
                one(ctx, ex);
            }
        }
        "I2FP" | "I2F" => {
            let a = n(ctx, 0);
            let cast = if i.mods.iter().any(|m| m.starts_with('U')) {
                "uint"
            } else {
                "int"
            };
            let inner = Ex::join(&[&a], format!("{cast}({})", a.s), ATOM);
            one(ctx, Ex::call("float", &[&inner]));
        }
        "F2I" => {
            let a = f(ctx, 0);
            let r = if i.has("FLOOR") {
                Ex::call("floor", &[&a])
            } else if i.has("CEIL") {
                Ex::call("ceil", &[&a])
            } else {
                a
            };
            let cast = if i.has("U32") { "uint" } else { "int" };
            one(ctx, Ex::call(cast, &[&r]));
        }
        "FRND" => {
            let a = f(ctx, 0);
            let func = if i.has("FLOOR") {
                "floor"
            } else if i.has("CEIL") {
                "ceil"
            } else if i.has("TRUNC") {
                "trunc"
            } else {
                "roundEven"
            };
            one(ctx, Ex::call(func, &[&a]));
        }
        "HADD2" if i.has("F32") => {
            let (a, b) = (f(ctx, 0), f(ctx, 1));
            let ex = if a.is("0.0") || a.is("-0.0") {
                b
            } else {
                Ex::bin(&a, "+", &b, ADD)
            };
            one(ctx, ex);
        }
        "SGXT" => {
            let a = n(ctx, 0);
            let bits = n(ctx, 1);
            let ex = match parse_num(&bits.s) {
                Some(b) if i.has("U32") => {
                    Ex::bin(&a, "&", &Ex::atom(format!("{:#x}", (1u64 << b) - 1)), BAND)
                }
                _ => Ex::call("bitfieldExtract", &[&a, &Ex::atom("0"), &bits]),
            };
            one(ctx, ex);
        }
        "PRMT" => {
            let a = n(ctx, 0);
            let sel = match src.get(1) {
                Some(Opd::Imm(t, _)) => parse_num(t).map(|v| v as u32),
                _ => None,
            };
            let c = n(ctx, 2);
            let ex = match sel.filter(|_| c.is("0") && i.mods.is_empty()) {
                Some(sel) => prmt_zero(&a, sel),
                None => None,
            };
            let ex = ex.unwrap_or_else(|| {
                let s = Ex::atom(sel.map_or("?".into(), |v| format!("{v:#x}")));
                Ex::call("prmt", &[&a, &s, &c])
            });
            one(ctx, ex);
        }
        "POPC" => {
            let a = n(ctx, 0);
            one(ctx, Ex::call("bitCount", &[&a]));
        }
        "FLO" => {
            let a = n(ctx, 0);
            one(ctx, Ex::call("findMSB", &[&a]));
        }
        "BREV" => {
            let a = n(ctx, 0);
            one(ctx, Ex::call("bitfieldReverse", &[&a]));
        }
        "SHFL" => {
            let a = n(ctx, 0);
            let b = n(ctx, 1);
            let func = match i.mods.first().map(String::as_str) {
                Some("BFLY") => "subgroupShuffleXor",
                Some("UP") => "subgroupShuffleUp",
                Some("DOWN") => "subgroupShuffleDown",
                _ => "subgroupShuffle",
            };
            if let Some(Opd::R(Some(r), _)) = i.ops.get(1) {
                let d = reg_name(*r);
                define(ctx, &d, Ex::call(func, &[&a, &b]), inl(&d), guard_ref);
            }
        }
        "FSWZADD" => {
            let (a, b) = (f(ctx, 0), f(ctx, 1));
            let pat = match src.get(2) {
                Some(Opd::Word(w)) => w.clone(),
                _ => String::new(),
            };
            one(
                ctx,
                Ex::call("fswzadd", &[&a, &b, &Ex::atom(format!("\"{pat}\""))]),
            );
        }
        "VOTE" | "VOTEU" => {
            let p = render(ctx, src.last().unwrap(), false);
            let func = if i.has("ALL") {
                "subgroupAll"
            } else {
                "subgroupAny"
            };
            one(ctx, Ex::call(func, &[&p]));
        }
        "KILL" => stmt(ctx, guard_ref, "discard;".into()),
        "EXIT" => {
            let mut body = Vec::new();
            if ctx.stage == Stage::Fragment {
                for (name, r) in ctx.outputs.iter().cloned() {
                    let v = ctx.read(&reg_name(r));
                    ctx.used_outputs
                        .insert(name.split('.').next().unwrap_or(&name).to_string());
                    body.push(format!("{name} = {};", v.s));
                }
            }
            body.push("return;".into());
            match guard_ref {
                Some(g) => ctx.emit(format!("if ({}) {{ {} }}", g.s, body.join(" "))),
                None => {
                    for b in body {
                        ctx.emit(b);
                    }
                }
            }
        }
        "BRA" => {
            if let Some(t) = branch_target(i) {
                ctx.flush_all();
                ctx.out.push(Node::Goto(guard.clone(), t));
            }
        }
        "BRX" => {
            let r = n(ctx, 0);
            stmt(ctx, guard_ref, format!("goto *({}); // indirect", r.s));
        }
        "CALL" => {
            if let Some(t) = branch_target(i) {
                stmt(ctx, guard_ref, format!("sub_{t:x}();"));
            }
        }
        "RET" => stmt(ctx, guard_ref, "return; // from subroutine".into()),
        "BREAK" => stmt(
            ctx,
            guard_ref,
            format!(
                "// break {}",
                i.ops.first().map_or(String::new(), |o| format!("{o:?}"))
            ),
        ),
        "BAR" => stmt(ctx, guard_ref, "barrier();".into()),
        "NOP" | "BSSY" | "BSYNC" | "DEPBAR" | "WARPSYNC" | "MEMBAR" | "ERRBAR" | "CCTL"
        | "YIELD" | "BMOV" => {}
        _ => {
            // Unknown: an intrinsic named after the instruction.
            let args: Vec<Ex> = (0..src.len()).map(|k| n(ctx, k)).collect();
            let refs: Vec<&Ex> = args.iter().collect();
            let ex = Ex::call(&i.op.to_lowercase().replace('.', "_"), &refs);
            match dsts.as_slice() {
                [] => stmt(ctx, guard_ref, format!("{};", ex.s)),
                [d] => define(ctx, d, ex, inl(d), guard_ref),
                ds => {
                    stmt(ctx, guard_ref, format!("{} = {};", ds.join(":"), ex.s));
                    for d in ds {
                        ctx.flush_readers(d);
                        ctx.pending.remove(d);
                    }
                }
            }
        }
    }
}

/// `PRMT a, sel, RZ` that picks consecutive bytes of `a` from byte k up
/// and zeros the rest: `(a >> 8k) & mask`.
fn prmt_zero(a: &Ex, sel: u32) -> Option<Ex> {
    let nib: Vec<u32> = (0..4).map(|k| sel >> (4 * k) & 0xF).collect();
    let k = nib[0];
    if k > 3 {
        return None;
    }
    let mut n = 0;
    while n < 4 && nib[n as usize] == k + n && k + n < 4 {
        n += 1;
    }
    if nib[n as usize..].iter().any(|&b| b != 7) {
        return None;
    }
    let shifted = if k == 0 {
        a.clone()
    } else {
        Ex::bin(a, ">>", &Ex::atom((8 * k).to_string()), SHIFT)
    };
    if k + n == 4 {
        return Some(shifted);
    }
    let mask = Ex::atom(format!("{:#x}", (1u64 << (8 * n)) - 1));
    Some(Ex::bin(&shifted, "&", &mask, BAND))
}

/// `p3` / `up1` for a predicate destination (`None` for PT).
fn pred_var(o: Option<&Opd>) -> Option<String> {
    match o? {
        Opd::P(Some(p), _) => Some(format!("p{p}")),
        Opd::Up(Some(p), _) => Some(format!("up{p}")),
        _ => None,
    }
}

fn space(base: &str) -> &'static str {
    match base {
        "LDS" | "STS" => "shared",
        "LDL" | "STL" => "local",
        _ => "global",
    }
}

fn stmt(ctx: &mut Ctx, guard: Option<&Ex>, s: String) {
    match guard {
        Some(g) => ctx.out.push(Node::Guarded(g.s.clone(), s)),
        None => ctx.emit(s),
    }
}

fn is_neg(e: &Ex) -> bool {
    e.prec == UNARY && e.s.starts_with('-')
}

/// `a + b`, as `a - x` / `b - x` when one side is a negation.
fn add(a: &Ex, b: &Ex) -> Ex {
    if a.is("0.0") || a.is("-0.0") {
        return b.clone();
    }
    if b.is("0.0") || b.is("-0.0") {
        return a.clone();
    }
    match (is_neg(a), is_neg(b)) {
        (_, true) => Ex::bin(a, "-", &b.neg(), ADD),
        (true, false) => Ex::bin(b, "-", &a.neg(), ADD),
        _ => Ex::bin(a, "+", b, ADD),
    }
}

/// `exp2(log2(x) * k)` as `pow(x, k)`.
fn exp2(a: &Ex) -> Ex {
    if let Some(rest) = a.s.strip_prefix("log2(") {
        let mut depth = 1;
        for (k, c) in rest.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                let (x, tail) = (&rest[..k], &rest[k + 1..]);
                if let Some(e) = tail.strip_prefix(" * ").filter(|e| !e.contains(' ')) {
                    return Ex {
                        s: format!("pow({x}, {e})"),
                        prec: ATOM,
                        deps: a.deps.clone(),
                    };
                }
                break;
            }
        }
    }
    Ex::call("exp2", &[a])
}

fn mul(a: &Ex, b: &Ex) -> Ex {
    if a.is("1.0") {
        return b.clone();
    }
    if b.is("1.0") {
        return a.clone();
    }
    Ex::bin(a, "*", b, MUL)
}

/// `rcp(gl_FragCoord.w) * v` of a pass-through interpolated `v`: the
/// perspective-correct attribute itself.
fn perspective(ctx: &Ctx, _i: &Inst, a: &Ex, b: &Ex) -> Option<Ex> {
    let is_rcp =
        |e: &Ex| e.s == "1.0 / gl_FragCoord.w" || (e.deps.len() == 1 && ctx.rcp_w.contains(&e.s));
    let is_attr = |e: &Ex| {
        e.prec == ATOM
            && e.deps.is_empty()
            && (e.s.starts_with('v') || e.s.starts_with("gl_FragCoord"))
    };
    if is_rcp(a) && is_attr(b) {
        return Some(b.clone());
    }
    if is_rcp(b) && is_attr(a) {
        return Some(a.clone());
    }
    None
}

fn texture(
    ctx: &mut Ctx,
    i: &Inst,
    dsts: &[String],
    guard: Option<&Ex>,
    plan: &HashMap<String, bool>,
) {
    let ops = &i.ops;
    let dim = ops
        .iter()
        .position(|o| matches!(o, Opd::Word(w) if is_dim(w)));
    let Some(dim) = dim else {
        return;
    };
    let dim_name = match &ops[dim] {
        Opd::Word(w) => w.clone(),
        _ => String::new(),
    };
    let handle = match ops.get(dim - 1) {
        Some(Opd::Imm(s, _)) if dim >= 5 => parse_num(s).map(|v| v as usize),
        _ => None,
    };
    let name = match handle {
        Some(h) => ctx
            .names
            .texture(h)
            .unwrap_or_else(|| format!("tex_{h:#x}")),
        None => "bindless_texture".to_string(),
    };
    ctx.used_textures.insert(name.clone());
    let ra = ops.get(2).cloned().unwrap_or(Opd::R(None, Mods::default()));
    let rb = ops.get(3).cloned().unwrap_or(Opd::R(None, Mods::default()));
    let simple = tex_simple(i);
    let pair = |ctx: &mut Ctx, o: &Opd| -> Ex {
        match o {
            Opd::R(Some(r), _) => {
                let a = ctx.read(&reg_name(*r));
                let b = ctx.read(&reg_name(r + 1));
                Ex::join(&[&a, &b], format!("pack({}, {})", a.s, b.s), ATOM)
            }
            o => render(ctx, o, true),
        }
    };
    let call = if simple {
        let u = render(ctx, &ra, true);
        let v = render(ctx, &rb, true);
        let c = Ex::join(&[&u, &v], format!("vec2({}, {})", u.s, v.s), ATOM);
        format!("texture({name}, {})", c.s)
    } else {
        let a = pair(ctx, &ra);
        let b = pair(ctx, &rb);
        let func = match i.base.as_str() {
            "TLD" => "texelFetch",
            "TLD4" => "textureGather",
            "TMML" => "textureQueryLod",
            "TXD" => "textureGrad",
            _ if i.has("LL") => "textureLod",
            _ if i.has("LZ") => "textureLodZero",
            _ => "texture",
        };
        let mut extra = Vec::new();
        if i.has("DC") {
            extra.push("compare");
        }
        if i.has("AOFFI") {
            extra.push("offset");
        }
        let comp = if i.base == "TLD4" {
            match i
                .mods
                .iter()
                .find(|m| matches!(m.as_str(), "R" | "G" | "B" | "A"))
            {
                Some(c) => format!(", {}", "RGBA".find(c.as_str()).unwrap_or(0)),
                None => String::new(),
            }
        } else {
            String::new()
        };
        let note = if extra.is_empty() {
            String::new()
        } else {
            format!(" /* {} */", extra.join(", "))
        };
        format!(
            "{func}({name} /* {dim_name} */, {}, {}{comp}){note}",
            a.s, b.s
        )
    };
    let mask = tex_mask(i);
    let comps: Vec<usize> = (0..4).filter(|c| mask >> c & 1 != 0).collect();
    if dsts.is_empty() {
        return;
    }
    let k = ctx.tex_count;
    ctx.tex_count += 1;
    let t = format!("t{k}");
    let sw: String = comps.iter().map(|&c| COMPONENTS[c]).collect();
    let ty = match comps.len() {
        1 => "float".to_string(),
        n => format!("vec{n}"),
    };
    let swz = if sw == "xyzw" || comps.len() == 1 && sw == "x" {
        String::new()
    } else {
        format!(".{sw}")
    };
    stmt(ctx, guard, format!("{ty} {t} = {call}{swz};"));
    for (j, d) in dsts.iter().enumerate() {
        let v = if comps.len() == 1 {
            Ex::atom(t.clone())
        } else {
            Ex::atom(format!("{t}.{}", COMPONENTS[j]))
        };
        define(ctx, d, v, plan.get(d).copied().unwrap_or(false), None);
    }
}

/// Turns gotos into `if`/`else` and `do`/`while` where the region they
/// skip or repeat has no other entries or exits.
fn structure(items: Vec<Node>) -> Vec<Node> {
    let n = items.len();
    let label_at = |a: u32, from: usize, to: usize| -> Option<usize> {
        (from..to).find(|&j| matches!(items[j], Node::Label(x) if x == a))
    };
    // A region [s, e) is closed when no goto outside targets a label
    // inside it and no goto inside leaves it.
    let closed = |s: usize, e: usize, skip_from: usize| -> bool {
        let inside: HashSet<u32> = items[s..e]
            .iter()
            .filter_map(|x| match x {
                Node::Label(a) => Some(*a),
                _ => None,
            })
            .collect();
        for (j, it) in items.iter().enumerate() {
            if let Node::Goto(_, t) = it {
                let within = j >= s && j < e;
                if within && !inside.contains(t) {
                    return false;
                }
                if !within && j != skip_from && inside.contains(t) {
                    return false;
                }
            }
        }
        true
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        match &items[i] {
            Node::Goto(Some(cond), t) => {
                // Forward: if (!cond) { region }.
                if let Some(l) = label_at(*t, i + 1, n) {
                    if closed(i + 1, l, i) {
                        let body: Vec<Node> = items[i + 1..l].to_vec();
                        // if/else: the body ends with `goto end` past the label.
                        if let Some(Node::Goto(None, end)) = body.last() {
                            if let Some(le) = label_at(*end, l + 1, n) {
                                if closed(l + 1, le, usize::MAX) && closed(i + 1, l - 1, i) {
                                    let then = structure(body[..body.len() - 1].to_vec());
                                    let els = structure(items[l + 1..le].to_vec());
                                    out.push(Node::If(cond.not(), then, els));
                                    out.push(Node::Label(*t));
                                    out.push(Node::Label(*end));
                                    i = le + 1;
                                    continue;
                                }
                            }
                        }
                        out.push(Node::If(cond.not(), structure(body), Vec::new()));
                        i = l;
                        continue;
                    }
                }
                // Backward: do { region } while (cond).
                if let Some(pos) = out
                    .iter()
                    .rposition(|x| matches!(x, Node::Label(a) if a == t))
                {
                    let region: Vec<Node> = out.split_off(pos + 1);
                    let ok = region.iter().all(|x| !matches!(x, Node::Label(_)));
                    if ok {
                        out.push(Node::DoWhile(region, cond.clone()));
                        i += 1;
                        continue;
                    }
                    out.extend(region);
                }
                out.push(items[i].clone());
            }
            it => out.push(it.clone()),
        }
        i += 1;
    }
    out
}

fn collect_gotos(nodes: &[Node], out: &mut HashSet<u32>) {
    for n in nodes {
        match n {
            Node::Goto(_, t) => {
                out.insert(*t);
            }
            Node::If(_, a, b) => {
                collect_gotos(a, out);
                collect_gotos(b, out);
            }
            Node::DoWhile(a, _) => collect_gotos(a, out),
            _ => {}
        }
    }
}

fn print(nodes: &[Node], depth: usize, gotos: &HashSet<u32>, s: &mut String) {
    let pad = "    ".repeat(depth);
    // Labels nothing jumps to are dropped first, so that guarded runs join.
    let nodes: Vec<&Node> = nodes
        .iter()
        .filter(|n| !matches!(n, Node::Label(a) if !gotos.contains(a)))
        .collect();
    let mut k = 0;
    while k < nodes.len() {
        let n = nodes[k];
        k += 1;
        match n {
            Node::Stmt(t) => writeln!(s, "{pad}{t}").unwrap(),
            Node::Guarded(c, t) => {
                // Consecutive statements under the same predicate: one block.
                let mut run = vec![t];
                while let Some(Node::Guarded(c2, t2)) = nodes.get(k) {
                    if c2 != c {
                        break;
                    }
                    run.push(t2);
                    k += 1;
                }
                if run.len() == 1 {
                    writeln!(s, "{pad}if ({c}) {t}").unwrap();
                } else {
                    writeln!(s, "{pad}if ({c}) {{").unwrap();
                    for t in run {
                        writeln!(s, "{pad}    {t}").unwrap();
                    }
                    writeln!(s, "{pad}}}").unwrap();
                }
            }
            Node::Label(a) => {
                if gotos.contains(a) {
                    writeln!(s, "{}L_{a:04x}:", "    ".repeat(depth.saturating_sub(1))).unwrap();
                }
            }
            Node::Goto(c, a) => match c {
                Some(c) => writeln!(s, "{pad}if ({}) goto L_{a:04x};", c.s).unwrap(),
                None => writeln!(s, "{pad}goto L_{a:04x};").unwrap(),
            },
            Node::If(c, a, b) => {
                writeln!(s, "{pad}if ({}) {{", c.s).unwrap();
                print(a, depth + 1, gotos, s);
                if b.is_empty() {
                    writeln!(s, "{pad}}}").unwrap();
                } else {
                    writeln!(s, "{pad}}} else {{").unwrap();
                    print(b, depth + 1, gotos, s);
                    writeln!(s, "{pad}}}").unwrap();
                }
            }
            Node::DoWhile(a, c) => {
                writeln!(s, "{pad}do {{").unwrap();
                print(a, depth + 1, gotos, s);
                writeln!(s, "{pad}}} while ({});", c.s).unwrap();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str, stage: Stage) -> String {
        let outputs = if stage == Stage::Fragment {
            vec![
                ("out_color0.x".to_string(), 0),
                ("out_color0.y".to_string(), 1),
                ("out_color0.z".to_string(), 2),
                ("out_color0.w".to_string(), 3),
            ]
        } else {
            Vec::new()
        };
        decompile(src, stage, &NoNames, &outputs)
    }

    #[test]
    fn inlines_single_use_values() {
        let s = run(
            "/*0000*/ ALD R0, a[0x80] ;\n\
             /*0010*/ FMUL.FTZ R1, R0, c[0x3][0x4] ;\n\
             /*0020*/ FFMA.FTZ R2, R1, 2, -1 ;\n\
             /*0030*/ AST a[0x70], R2 ;\n\
             /*0040*/ EXIT ;\n\
             /*0050*/ BRA 0x50;",
            Stage::Vertex,
        );
        assert!(
            s.contains("gl_Position.x = attr0.x * cb3[0x4] * 2.0 - 1.0;"),
            "{s}"
        );
    }

    #[test]
    fn keeps_values_used_twice() {
        let s = run(
            "/*0000*/ MUFU.RSQ R5, R4 ;\n\
             /*0010*/ FMUL.FTZ R0, R5, R6 ;\n\
             /*0020*/ FMUL.FTZ R1, R5, R7 ;\n\
             /*0030*/ MOV R2, 0x3f000000 ;\n\
             /*0040*/ MOV R3, 0x3f800000 ;\n\
             /*0050*/ EXIT ;",
            Stage::Fragment,
        );
        assert!(s.contains("r5 = inversesqrt(r4);"), "{s}");
        assert!(s.contains("out_color0.x = r5 * r6;"), "{s}");
        assert!(s.contains("out_color0.z = 0.5;"), "{s}");
    }

    #[test]
    fn flushes_before_overwriting_an_input() {
        // r1 = r0 + 1 is used after r0 changes: it must be written first.
        let s = run(
            "/*0000*/ FADD.FTZ R1, R0, 1 ;\n\
             /*0010*/ MOV R0, 0x40000000 ;\n\
             /*0020*/ FMUL.FTZ R2, R1, R0 ;\n\
             /*0030*/ AST a[0x80], R2 ;\n\
             /*0040*/ EXIT ;",
            Stage::Vertex,
        );
        let a = s.find("r1 = r0 + 1.0;").expect(&s);
        assert!(s.contains("v0.x = r1 * 2.0;"), "{s}");
        assert!(a < s.find("v0.x =").unwrap());
    }

    #[test]
    fn texture_and_branches() {
        let s = run(
            "/*0000*/ IPA.PASS R0, a[0x80] ;\n\
             /*0010*/ IPA.PASS R1, a[0x84] ;\n\
             /*0020*/ TEX.SCR RZ, R4, R0, R1, 0x2, 0x8, 2D, 0x3 ;\n\
             /*0030*/ FSETP.GT.FTZ.AND P0, PT, R4, 0.5, PT ;\n\
             /*0040*/ @!P0 BRA 0x60 ;\n\
             /*0050*/ KILL ;\n\
             /*0060*/ MOV R0, R4 ;\n\
             /*0070*/ MOV R1, R5 ;\n\
             /*0080*/ MOV R2, RZ ;\n\
             /*0090*/ MOV R3, RZ ;\n\
             /*00a0*/ EXIT ;",
            Stage::Fragment,
        );
        assert!(
            s.contains("vec2 t0 = texture(tex_0x8, vec2(v0.x, v0.y)).xy;"),
            "{s}"
        );
        assert!(s.contains("if (r4 > 0.5) {"), "{s}");
        assert!(s.contains("discard;"), "{s}");
        assert!(!s.contains("goto"), "{s}");
    }

    #[test]
    fn luts() {
        let (a, b, c) = (Ex::var("a"), Ex::var("b"), Ex::var("c"));
        let z = Ex::atom("0");
        assert_eq!(
            lut_expr(0xC0, [&a, &b, &z], [None, None, Some(false)], false)
                .unwrap()
                .s,
            "a & b"
        );
        assert_eq!(
            lut_expr(0xFC, [&a, &b, &z], [None, None, Some(false)], false)
                .unwrap()
                .s,
            "a | b"
        );
        assert_eq!(
            lut_expr(0x3C, [&a, &b, &z], [None, None, Some(false)], false)
                .unwrap()
                .s,
            "a ^ b"
        );
        assert_eq!(
            lut_expr(0x96, [&a, &b, &c], [None; 3], false).unwrap().s,
            "a ^ b ^ c"
        );
        // PLOP3 P0, PT, P1, PT, PT, 0x8: !p1.
        let (t, p1) = (Ex::atom("true"), Ex::var("p1"));
        assert_eq!(
            lut_expr(0x08, [&p1, &t, &t], [None, Some(true), Some(true)], true)
                .unwrap()
                .s,
            "!p1"
        );
        assert_eq!(
            lut_expr(0x08, [&t, &t, &t], [Some(true); 3], true)
                .unwrap()
                .s,
            "false"
        );
    }

    #[test]
    fn wide_indexed_constants_keep_the_index() {
        let s = run(
            "/*0000*/ SHF.L.U32 R2, R0, 0x5, RZ ;\n\
             /*0010*/ LDC.64 R4, c[0x6][R2+0x10] ;\n\
             /*0020*/ FADD.FTZ R6, R4, R5 ;\n\
             /*0030*/ AST a[0x80], R6 ;\n\
             /*0040*/ EXIT ;",
            Stage::Vertex,
        );
        assert!(s.contains("r2 = r0 << 5;"), "{s}");
        assert!(s.contains("v0.x = cb6[r2 + 0x10] + cb6[r2 + 0x14];"), "{s}");
    }

    #[test]
    fn byte_permutes() {
        let r = Ex::var("r");
        assert_eq!(prmt_zero(&r, 0x7710).unwrap().s, "r & 0xffff");
        assert_eq!(prmt_zero(&r, 0x7732).unwrap().s, "r >> 16");
        assert_eq!(prmt_zero(&r, 0x7771).unwrap().s, "r >> 8 & 0xff");
        assert!(prmt_zero(&r, 0x3210).is_some());
        assert!(prmt_zero(&r, 0x1032).is_none());
    }

    #[test]
    fn fragment_outputs_from_header() {
        let mut sph = vec![0u8; 0x80];
        sph[0x48] = 0x1F;
        sph[0x4C] = 2;
        let o = fragment_outputs(&sph);
        assert_eq!(o.len(), 6);
        assert_eq!(o[4], ("out_color1.x".to_string(), 4));
        assert_eq!(o[5], ("gl_FragDepth".to_string(), 6));
    }
}
