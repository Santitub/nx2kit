//! YAML -> BYML values: the block style [`to_yaml`](super::to_yaml)
//! writes, plus flow collections (`[1, 2]`, `{X: 0, Y: 1}`), single and
//! double quotes and comments, so hand edits in common styles work.

use super::*;

fn err(line: usize, msg: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("YAML line {}: {msg}", line + 1))
}

#[derive(Debug, Clone)]
struct Line {
    no: usize,
    indent: usize,
    text: String,
}

/// Text before an unquoted ` #` comment.
fn strip_comment(s: &str) -> &str {
    let (mut dq, mut sq, mut esc) = (false, false, false);
    let b = s.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if esc {
            esc = false;
            continue;
        }
        match c {
            b'\\' if dq => esc = true,
            b'"' if !sq => dq = !dq,
            b'\'' if !dq => sq = !sq,
            b'#' if !dq && !sq && (i == 0 || b[i - 1] == b' ' || b[i - 1] == b'\t') => {
                return &s[..i]
            }
            _ => {}
        }
    }
    s
}

fn lines(text: &str) -> Result<Vec<Line>> {
    let mut out = Vec::new();
    for (no, raw) in text.lines().enumerate() {
        if raw.starts_with('\t') {
            return Err(err(no, "tabs are not allowed for indentation"));
        }
        let t = strip_comment(raw).trim_end();
        let body = t.trim_start();
        if body.is_empty() || body == "---" || body.starts_with('%') {
            continue;
        }
        out.push(Line {
            no,
            indent: t.len() - body.len(),
            text: body.to_string(),
        });
    }
    Ok(out)
}

/// Position of the `:` that ends a mapping key, outside quotes and flow
/// brackets, followed by a space or the end of the line.
fn key_colon(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let (mut dq, mut sq, mut esc, mut depth) = (false, false, false, 0i32);
    for (i, &c) in b.iter().enumerate() {
        if esc {
            esc = false;
            continue;
        }
        match c {
            b'\\' if dq => esc = true,
            b'"' if !sq => dq = !dq,
            b'\'' if !dq => sq = !sq,
            b'[' | b'{' if !dq && !sq => depth += 1,
            b']' | b'}' if !dq && !sq => depth -= 1,
            b':' if !dq && !sq && depth == 0 && (i + 1 == b.len() || b[i + 1] == b' ') => {
                return Some(i)
            }
            _ => {}
        }
    }
    None
}

fn is_seq_item(t: &str) -> bool {
    t == "-" || t.starts_with("- ")
}

struct P {
    lines: Vec<Line>,
    i: usize,
    /// Sequences and mappings open around the current line.
    depth: usize,
}

impl P {
    /// Runs `f` one container deeper, refusing to go past the binary
    /// parser's limit (each level is a call, so deep files would overflow
    /// the stack).
    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_DEPTH {
            let no = self.lines.get(self.i).map_or(0, |l| l.no);
            return Err(err(no, "nesting too deep"));
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    /// The block node starting at the current line, whose lines are
    /// indented exactly `indent`.
    fn block(&mut self, indent: usize, tag: Option<&str>) -> Result<Value> {
        let Some(l) = self.lines.get(self.i).cloned() else {
            return Ok(Value::Null);
        };
        if is_seq_item(&l.text) {
            return self.seq(indent);
        }
        if key_colon(&l.text).is_some() {
            let m = self.map(indent)?;
            return apply_map_tag(m, tag, l.no);
        }
        self.i += 1;
        scalar_or_flow(&l.text, l.no, tag)
    }

    fn seq(&mut self, indent: usize) -> Result<Value> {
        self.deeper(|p| p.seq_items(indent))
    }

    fn seq_items(&mut self, indent: usize) -> Result<Value> {
        let mut out = Vec::new();
        while let Some(l) = self.lines.get(self.i).cloned() {
            if l.indent != indent || !is_seq_item(&l.text) {
                if l.indent > indent {
                    return Err(err(l.no, "bad indentation in a sequence"));
                }
                break;
            }
            let rest = l.text[1..].trim_start().to_string();
            if rest.is_empty() {
                self.i += 1;
                out.push(self.nested(indent, None)?);
            } else {
                // The item's content starts at indent + 2: re-read it as
                // its own line there (handles "- key: v" and "- - x").
                let col = indent + (l.text.len() - rest.len());
                self.lines[self.i] = Line {
                    no: l.no,
                    indent: col,
                    text: rest.clone(),
                };
                if is_seq_item(&rest) || key_colon(&rest).is_some() {
                    out.push(self.block(col, None)?);
                } else {
                    self.i += 1;
                    out.push(self.value_after(&rest, l.no, indent)?);
                }
            }
        }
        Ok(Value::Array(out))
    }

    fn map(&mut self, indent: usize) -> Result<Vec<(String, Value)>> {
        self.deeper(|p| p.map_entries(indent))
    }

    fn map_entries(&mut self, indent: usize) -> Result<Vec<(String, Value)>> {
        let mut out: Vec<(String, Value)> = Vec::new();
        while let Some(l) = self.lines.get(self.i).cloned() {
            if l.indent != indent {
                if l.indent > indent {
                    return Err(err(l.no, "bad indentation in a mapping"));
                }
                break;
            }
            if is_seq_item(&l.text) {
                break;
            }
            let c = key_colon(&l.text).ok_or_else(|| err(l.no, "expected `key: value`"))?;
            let key = match scalar_or_flow(l.text[..c].trim(), l.no, None)? {
                Value::String(s) => s,
                Value::Null => "null".into(),
                v => inline(&v),
            };
            let rest = l.text[c + 1..].trim().to_string();
            self.i += 1;
            let v = self.value_after(&rest, l.no, indent)?;
            if out.iter().any(|(k, _)| *k == key) {
                return Err(err(l.no, format!("duplicate key {key}")));
            }
            out.push((key, v));
        }
        Ok(out)
    }

    /// The value after `key:` or `- `: inline text, a lone tag before a
    /// block, or nothing before a block.
    fn value_after(&mut self, rest: &str, no: usize, indent: usize) -> Result<Value> {
        if rest.is_empty() {
            return self.nested(indent, None);
        }
        if rest.starts_with('!') && !rest.contains(' ') && !rest.starts_with("!!binary") {
            return self.nested(indent, Some(rest));
        }
        scalar_or_flow(rest, no, None)
    }

    /// A block more indented than `indent` (or a sequence at the same
    /// indent, which YAML allows under a key); null when there is none.
    fn nested(&mut self, indent: usize, tag: Option<&str>) -> Result<Value> {
        match self.lines.get(self.i) {
            Some(n) if n.indent > indent => {
                let ind = n.indent;
                self.block(ind, tag)
            }
            Some(n) if n.indent == indent && is_seq_item(&n.text) && tag.is_none() => {
                self.seq(indent)
            }
            _ => match tag {
                Some(t) => apply_map_tag(Vec::new(), Some(t), 0),
                None => Ok(Value::Null),
            },
        }
    }
}

fn parse_hex_key<T>(
    k: &str,
    no: usize,
    f: fn(&str, u32) -> std::result::Result<T, std::num::ParseIntError>,
) -> Result<T> {
    f(k.trim_start_matches("0x"), 16).map_err(|_| err(no, format!("bad hash key {k}")))
}

fn apply_map_tag(m: Vec<(String, Value)>, tag: Option<&str>, no: usize) -> Result<Value> {
    match tag {
        None => Ok(Value::Map(m)),
        Some("!h32") => m
            .into_iter()
            .map(|(k, v)| Ok((parse_hex_key(&k, no, u32::from_str_radix)?, v)))
            .collect::<Result<_>>()
            .map(Value::Hash32),
        Some("!h64") => m
            .into_iter()
            .map(|(k, v)| Ok((parse_hex_key(&k, no, u64::from_str_radix)?, v)))
            .collect::<Result<_>>()
            .map(Value::Hash64),
        Some(t) => Err(err(no, format!("tag {t} cannot apply to a mapping"))),
    }
}

/// Flow-style parser for one line's inline value.
struct Flow<'a> {
    s: &'a [u8],
    p: usize,
    no: usize,
    /// Values open around the current position (`[[[...]]]` nests).
    depth: usize,
}

impl Flow<'_> {
    fn ws(&mut self) {
        while self.p < self.s.len() && self.s[self.p] == b' ' {
            self.p += 1;
        }
    }
    fn text(&self, a: usize, b: usize) -> &str {
        std::str::from_utf8(&self.s[a..b]).unwrap_or("")
    }

    fn value(&mut self, in_flow: bool) -> Result<Value> {
        if self.depth >= MAX_DEPTH {
            return Err(err(self.no, "nesting too deep"));
        }
        self.depth += 1;
        let r = self.value_inner(in_flow);
        self.depth -= 1;
        r
    }

    fn value_inner(&mut self, in_flow: bool) -> Result<Value> {
        self.ws();
        let mut tag = None;
        if self.s.get(self.p) == Some(&b'!') {
            let a = self.p;
            while self.p < self.s.len() && !b" ,]}".contains(&self.s[self.p]) {
                self.p += 1;
            }
            tag = Some(self.text(a, self.p).to_string());
            self.ws();
        }
        let v = match self.s.get(self.p) {
            Some(b'[') => {
                self.p += 1;
                let mut a = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.p) == Some(&b']') {
                        self.p += 1;
                        break;
                    }
                    a.push(self.value(true)?);
                    self.ws();
                    match self.s.get(self.p) {
                        Some(b',') => self.p += 1,
                        Some(b']') => {}
                        _ => return Err(err(self.no, "expected `,` or `]`")),
                    }
                }
                return typed_collection(Value::Array(a), tag.as_deref(), self.no);
            }
            Some(b'{') => {
                self.p += 1;
                let mut m: Vec<(String, Value)> = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.p) == Some(&b'}') {
                        self.p += 1;
                        break;
                    }
                    let k = match self.value(true)? {
                        Value::String(s) => s,
                        v => inline(&v),
                    };
                    self.ws();
                    if self.s.get(self.p) != Some(&b':') {
                        return Err(err(self.no, "expected `:` in a flow mapping"));
                    }
                    self.p += 1;
                    let v = self.value(true)?;
                    m.push((k, v));
                    self.ws();
                    match self.s.get(self.p) {
                        Some(b',') => self.p += 1,
                        Some(b'}') => {}
                        _ => return Err(err(self.no, "expected `,` or `}`")),
                    }
                }
                return apply_map_tag(m, tag.as_deref(), self.no);
            }
            Some(b'"') => Value::String(self.double()?),
            Some(b'\'') => Value::String(self.single()?),
            _ => {
                let a = self.p;
                if in_flow {
                    while self.p < self.s.len() && !b",]}".contains(&self.s[self.p]) {
                        // A `:` followed by a space ends a flow key.
                        if self.s[self.p] == b':'
                            && self.s.get(self.p + 1).is_none_or(|&c| c == b' ')
                        {
                            break;
                        }
                        self.p += 1;
                    }
                } else {
                    self.p = self.s.len();
                }
                let raw = self.text(a, self.p).trim().to_string();
                return typed_scalar(&raw, tag.as_deref(), self.no, false);
            }
        };
        // Quoted: a string unless a tag says otherwise.
        match (tag.as_deref(), v) {
            (None | Some("!!str"), v) => Ok(v),
            (Some(t), Value::String(s)) => typed_scalar(&s, Some(t), self.no, true),
            (_, v) => Ok(v),
        }
    }

    fn double(&mut self) -> Result<String> {
        self.p += 1;
        let mut out = String::new();
        loop {
            let c = *self
                .s
                .get(self.p)
                .ok_or_else(|| err(self.no, "unterminated string"))?;
            self.p += 1;
            match c {
                b'"' => return Ok(out),
                b'\\' => {
                    let e = *self
                        .s
                        .get(self.p)
                        .ok_or_else(|| err(self.no, "bad escape"))?;
                    self.p += 1;
                    let hex = |f: &mut Self, n: usize| -> Result<char> {
                        let t = f.text(f.p, (f.p + n).min(f.s.len())).to_string();
                        f.p += n;
                        u32::from_str_radix(&t, 16)
                            .ok()
                            .and_then(char::from_u32)
                            .ok_or_else(|| err(f.no, "bad escape"))
                    };
                    match e {
                        b'n' => out.push('\n'),
                        b't' => out.push('\t'),
                        b'r' => out.push('\r'),
                        b'0' => out.push('\0'),
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b' ' => out.push(' '),
                        b'x' => out.push(hex(self, 2)?),
                        b'u' => out.push(hex(self, 4)?),
                        b'U' => out.push(hex(self, 8)?),
                        _ => return Err(err(self.no, "unknown escape")),
                    }
                }
                _ => {
                    // Copy the whole UTF-8 sequence.
                    let a = self.p - 1;
                    let len = match c {
                        0x00..=0x7F => 1,
                        0xC0..=0xDF => 2,
                        0xE0..=0xEF => 3,
                        _ => 4,
                    };
                    self.p = (a + len).min(self.s.len());
                    out.push_str(self.text(a, self.p));
                }
            }
        }
    }

    fn single(&mut self) -> Result<String> {
        self.p += 1;
        let a = self.p;
        let mut out = String::new();
        let mut last = a;
        loop {
            let c = *self
                .s
                .get(self.p)
                .ok_or_else(|| err(self.no, "unterminated string"))?;
            if c == b'\'' {
                if self.s.get(self.p + 1) == Some(&b'\'') {
                    out.push_str(self.text(last, self.p + 1));
                    self.p += 2;
                    last = self.p;
                    continue;
                }
                out.push_str(self.text(last, self.p));
                self.p += 1;
                return Ok(out);
            }
            self.p += 1;
        }
    }
}

fn typed_collection(v: Value, tag: Option<&str>, no: usize) -> Result<Value> {
    match tag {
        None => Ok(v),
        Some(t) => Err(err(no, format!("tag {t} cannot apply to a sequence"))),
    }
}

fn int(raw: &str) -> Option<i128> {
    let (neg, body) = match raw.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, raw.strip_prefix('+').unwrap_or(raw)),
    };
    let v = if let Some(h) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        i128::from_str_radix(h, 16).ok()?
    } else {
        if body.is_empty() || !body.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        body.parse().ok()?
    };
    Some(if neg { -v } else { v })
}

fn float(raw: &str) -> Option<f64> {
    match raw {
        ".nan" | ".NaN" | ".NAN" => Some(f64::NAN),
        ".inf" | "+.inf" | ".Inf" => Some(f64::INFINITY),
        "-.inf" | "-.Inf" => Some(f64::NEG_INFINITY),
        _ if raw.bytes().any(|c| c.is_ascii_digit())
            && raw
                .bytes()
                .all(|c| c.is_ascii_digit() || b"+-.eE".contains(&c)) =>
        {
            raw.parse().ok()
        }
        _ => None,
    }
}

fn base64_decode(s: &str, no: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b' ' | b'\n' => continue,
            _ => return Err(err(no, "bad base64")),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

/// A scalar with an optional tag. Untagged plain scalars become null,
/// bools, 32-bit ints (wider ones i64/u64), f32 or strings.
fn typed_scalar(raw: &str, tag: Option<&str>, no: usize, quoted: bool) -> Result<Value> {
    let bad = |what: &str| err(no, format!("`{raw}` is not a valid {what}"));
    match tag {
        Some("!u") => int(raw)
            .and_then(|v| u32::try_from(v).ok())
            .map(|v| Value::UInt(v.into()))
            .ok_or_else(|| bad("u32")),
        Some("!l") => int(raw)
            .and_then(|v| i64::try_from(v).ok())
            .map(Value::Int64)
            .ok_or_else(|| bad("i64")),
        Some("!ul") => int(raw)
            .and_then(|v| u64::try_from(v).ok())
            .map(Value::UInt64)
            .ok_or_else(|| bad("u64")),
        Some("!f64") => float(raw)
            .or_else(|| int(raw).map(|v| v as f64))
            .map(Value::Double)
            .ok_or_else(|| bad("double")),
        Some("!f") => float(raw)
            .or_else(|| int(raw).map(|v| v as f64))
            .map(|v| Value::Float(v as f32))
            .ok_or_else(|| bad("float")),
        Some("!!binary") => base64_decode(raw, no).map(Value::Binary),
        Some("!file") => {
            let (a, data) = raw.split_once(' ').unwrap_or(("4", raw));
            let align = a.parse().map_err(|_| bad("file alignment"))?;
            Ok(Value::File(base64_decode(data, no)?, align))
        }
        Some("!!str") => Ok(Value::String(raw.into())),
        Some("!h32") | Some("!h64") if raw == "{}" || raw.is_empty() => {
            apply_map_tag(Vec::new(), tag, no)
        }
        Some(t) => Err(err(no, format!("unknown tag {t}"))),
        None if quoted => Ok(Value::String(raw.into())),
        None => Ok(match raw {
            "" | "null" | "Null" | "NULL" | "~" => Value::Null,
            "true" | "True" | "TRUE" => Value::Bool(true),
            "false" | "False" | "FALSE" => Value::Bool(false),
            _ => {
                if let Some(v) = int(raw) {
                    if let Ok(i) = i32::try_from(v) {
                        Value::Int(i.into())
                    } else if let Ok(i) = i64::try_from(v) {
                        Value::Int64(i)
                    } else {
                        Value::UInt64(u64::try_from(v).map_err(|_| bad("integer"))?)
                    }
                } else if let Some(f) = float(raw) {
                    Value::Float(f as f32)
                } else {
                    Value::String(raw.into())
                }
            }
        }),
    }
}

fn scalar_or_flow(text: &str, no: usize, tag: Option<&str>) -> Result<Value> {
    let mut f = Flow {
        s: text.as_bytes(),
        p: 0,
        no,
        depth: 0,
    };
    let v = match tag {
        Some(t) => typed_scalar(text, Some(t), no, false)?,
        None => f.value(false)?,
    };
    if tag.is_none() {
        f.ws();
        if f.p < f.s.len() {
            return Err(err(no, format!("unexpected `{}`", f.text(f.p, f.s.len()))));
        }
    }
    Ok(v)
}

/// Parses YAML as written by [`to_yaml`](super::to_yaml) (or edited by
/// hand). The `# BYML vN (big|little endian)` header comment sets the
/// version and byte order; without it, v7 little endian.
pub fn from_yaml(text: &str) -> Result<Document> {
    let (mut version, mut endian) = (7, Endian::Little);
    if let Some(h) = text.lines().next().and_then(|l| l.strip_prefix("# BYML v")) {
        if let Some(v) = h.split_whitespace().next().and_then(|v| v.parse().ok()) {
            version = v;
        }
        if h.contains("big endian") {
            endian = Endian::Big;
        }
    }
    let mut p = P {
        lines: lines(text)?,
        i: 0,
        depth: 0,
    };
    let root = match p.lines.first().cloned() {
        None => Value::Null,
        Some(l) if l.text.starts_with('!') && !l.text.contains(' ') && l.indent == 0 => {
            p.i = 1;
            match p.lines.get(1) {
                Some(n) => {
                    let ind = n.indent;
                    p.block(ind, Some(&l.text))?
                }
                None => apply_map_tag(Vec::new(), Some(&l.text), l.no)?,
            }
        }
        Some(l) => p.block(l.indent, None)?,
    };
    if let Some(l) = p.lines.get(p.i) {
        return Err(err(l.no, "unexpected content after the document"));
    }
    Ok(Document {
        version,
        endian,
        keys: Vec::new(),
        strings: Vec::new(),
        root,
    })
}
