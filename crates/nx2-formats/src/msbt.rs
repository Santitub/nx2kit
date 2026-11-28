//! MSBT message files (`MsgStdBn`): the game text, one file per event or
//! screen, packed per language in `Mals/<lang>.Product.*.sarc.zs`.
//!
//! ```text
//! header (0x20)  "MsgStdBn", BOM, u8 encoding (0 UTF-8, 1 UTF-16,
//!                2 UTF-32) at +0x0C, u8 version, u16 section count
//! section        magic, u32 size, 8 bytes padding, data, 16-byte aligned
//! LBL1           u32 slot count, slots {u32 count, u32 offset}; each label
//!                {u8 length, name, u32 message index}
//! NLI1           u32 count, {u32 id, u32 message index} (numeric labels)
//! TXT2           u32 count, u32 offsets from the section data, strings
//! ATR1           u32 count, u32 size, per-message attribute records
//! TSY1           u32 style index per message
//! ```
//!
//! Control tags start with 0x0E (`group`, `type`, `size` as u16 and
//! `size` bytes of parameters) and close with 0x0F (`group`, `type`). They
//! are rendered as `{group.type}` / `{group.type:params}` / `{/group.type}`;
//! a literal `{` is written `{{`. Parameters that are a length-prefixed
//! string show as that string, others as hex.

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// The label, or `#<index>` for messages without one.
    pub label: String,
    pub index: usize,
    pub text: String,
    /// Raw attribute record (ATR1), when the file has one.
    pub attributes: Option<Vec<u8>>,
    /// Style index (TSY1).
    pub style: Option<u32>,
}

pub fn is_msbt(d: &[u8]) -> bool {
    d.starts_with(b"MsgStdBn")
}

#[derive(Clone, Copy, PartialEq)]
enum Encoding {
    Utf8,
    Utf16,
    Utf32,
}

struct Reader<'a> {
    d: &'a [u8],
    be: bool,
}

impl Reader<'_> {
    fn u16(&self, o: usize) -> Option<u16> {
        let b: [u8; 2] = self.d.get(o..o + 2)?.try_into().ok()?;
        Some(if self.be {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }
    fn u32(&self, o: usize) -> Option<u32> {
        let b: [u8; 4] = self.d.get(o..o + 4)?.try_into().ok()?;
        Some(if self.be {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    }
}

/// Parses an MSBT; the messages come in index order.
pub fn parse(d: &[u8]) -> Result<Vec<Message>> {
    if !is_msbt(d) || d.len() < 0x20 {
        return Err(Error::Format("not an MSBT file"));
    }
    let r = Reader {
        d,
        be: d[8..10] == [0xFE, 0xFF],
    };
    let enc = match d[0x0C] {
        0 => Encoding::Utf8,
        1 => Encoding::Utf16,
        2 => Encoding::Utf32,
        _ => return Err(Error::Format("MSBT: unknown text encoding")),
    };
    let sections = r.u16(0x0E).unwrap_or(0) as usize;
    let bad = || Error::Format("MSBT: truncated section");

    let mut labels: Vec<(usize, String)> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    let mut attributes: Vec<Vec<u8>> = Vec::new();
    let mut styles: Vec<u32> = Vec::new();
    let mut at = 0x20;
    for _ in 0..sections {
        let magic = d.get(at..at + 4).ok_or_else(bad)?;
        let size = r.u32(at + 4).ok_or_else(bad)? as usize;
        let base = at + 0x10;
        let sec = d.get(base..base + size).ok_or_else(bad)?;
        match magic {
            b"LBL1" => {
                let slots = r.u32(base).ok_or_else(bad)? as usize;
                for s in 0..slots.min(size / 8) {
                    let n = r.u32(base + 4 + 8 * s).ok_or_else(bad)? as usize;
                    let mut o = base + r.u32(base + 8 + 8 * s).ok_or_else(bad)? as usize;
                    for _ in 0..n {
                        let len = *d.get(o).ok_or_else(bad)? as usize;
                        let name = d.get(o + 1..o + 1 + len).ok_or_else(bad)?;
                        let idx = r.u32(o + 1 + len).ok_or_else(bad)? as usize;
                        labels.push((idx, String::from_utf8_lossy(name).into_owned()));
                        o += 1 + len + 4;
                    }
                }
            }
            b"NLI1" => {
                let n = r.u32(base).ok_or_else(bad)? as usize;
                for i in 0..n.min(size / 8) {
                    let id = r.u32(base + 4 + 8 * i).ok_or_else(bad)?;
                    let idx = r.u32(base + 8 + 8 * i).ok_or_else(bad)? as usize;
                    labels.push((idx, id.to_string()));
                }
            }
            b"TXT2" => {
                let n = r.u32(base).ok_or_else(bad)? as usize;
                if 4 + 4 * n > size {
                    return Err(bad());
                }
                for i in 0..n {
                    let start = r.u32(base + 4 + 4 * i).ok_or_else(bad)? as usize;
                    let end = if i + 1 < n {
                        r.u32(base + 8 + 4 * i).ok_or_else(bad)? as usize
                    } else {
                        size
                    };
                    let raw = sec.get(start..end.max(start)).ok_or_else(bad)?;
                    texts.push(decode(raw, enc, r.be));
                }
            }
            b"ATR1" => {
                let n = r.u32(base).ok_or_else(bad)? as usize;
                let each = r.u32(base + 4).ok_or_else(bad)? as usize;
                if each > 0 {
                    for i in 0..n {
                        let o = 8 + each * i;
                        match sec.get(o..o + each) {
                            Some(b) => attributes.push(b.to_vec()),
                            None => break,
                        }
                    }
                }
            }
            b"TSY1" => {
                for i in 0..size / 4 {
                    styles.push(r.u32(base + 4 * i).ok_or_else(bad)?);
                }
            }
            _ => {}
        }
        at = (base + size + 15) & !15;
    }

    let mut out: Vec<Message> = texts
        .into_iter()
        .enumerate()
        .map(|(index, text)| Message {
            label: format!("#{index}"),
            index,
            text,
            attributes: attributes.get(index).cloned(),
            style: styles.get(index).copied(),
        })
        .collect();
    for (idx, name) in labels {
        if let Some(m) = out.get_mut(idx) {
            m.label = name;
        }
    }
    Ok(out)
}

/// One message: the text up to its terminator, with tags rendered.
fn decode(raw: &[u8], enc: Encoding, be: bool) -> String {
    let unit = match enc {
        Encoding::Utf8 => 1,
        Encoding::Utf16 => 2,
        Encoding::Utf32 => 4,
    };
    let u16_at = |o: usize| -> Option<u16> {
        let b: [u8; 2] = raw.get(o..o + 2)?.try_into().ok()?;
        Some(if be {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    };
    let code_at = |o: usize| -> Option<u32> {
        let b = raw.get(o..o + unit)?;
        Some(match unit {
            1 => b[0] as u32,
            2 => u16_at(o)? as u32,
            _ => {
                let a: [u8; 4] = b.try_into().ok()?;
                if be {
                    u32::from_be_bytes(a)
                } else {
                    u32::from_le_bytes(a)
                }
            }
        })
    };
    let mut out = String::new();
    let mut text: Vec<u8> = Vec::new();
    let mut o = 0;
    let flush = |text: &mut Vec<u8>, out: &mut String| {
        if text.is_empty() {
            return;
        }
        let s = match enc {
            Encoding::Utf8 => String::from_utf8_lossy(text).into_owned(),
            Encoding::Utf16 => {
                let units: Vec<u16> = text
                    .chunks_exact(2)
                    .map(|c| {
                        if be {
                            u16::from_be_bytes([c[0], c[1]])
                        } else {
                            u16::from_le_bytes([c[0], c[1]])
                        }
                    })
                    .collect();
                String::from_utf16_lossy(&units)
            }
            Encoding::Utf32 => text
                .chunks_exact(4)
                .filter_map(|c| {
                    let v = if be {
                        u32::from_be_bytes([c[0], c[1], c[2], c[3]])
                    } else {
                        u32::from_le_bytes([c[0], c[1], c[2], c[3]])
                    };
                    char::from_u32(v)
                })
                .collect(),
        };
        out.push_str(&s.replace('{', "{{"));
        text.clear();
    };
    while let Some(c) = code_at(o) {
        match c {
            0 => break,
            0x0E => {
                flush(&mut text, &mut out);
                let (Some(g), Some(t), Some(n)) =
                    (u16_at(o + unit), u16_at(o + unit + 2), u16_at(o + unit + 4))
                else {
                    break;
                };
                let p = o + unit + 6;
                let params = raw.get(p..p + n as usize).unwrap_or(&[]);
                out.push_str(&format!("{{{g}.{t}"));
                if !params.is_empty() {
                    out.push(':');
                    out.push_str(&render_params(params, enc, be));
                }
                out.push('}');
                o = p + n as usize;
            }
            0x0F => {
                flush(&mut text, &mut out);
                let (Some(g), Some(t)) = (u16_at(o + unit), u16_at(o + unit + 2)) else {
                    break;
                };
                out.push_str(&format!("{{/{g}.{t}}}"));
                o += unit + 4;
            }
            _ => {
                text.extend_from_slice(&raw[o..o + unit]);
                o += unit;
            }
        }
    }
    flush(&mut text, &mut out);
    out
}

/// A length-prefixed string (`u16 byte length` + text in the file's
/// encoding, possibly followed by padding) as itself, anything else as hex.
fn render_params(p: &[u8], enc: Encoding, be: bool) -> String {
    if p.len() >= 3 {
        let n = if be {
            u16::from_be_bytes([p[0], p[1]])
        } else {
            u16::from_le_bytes([p[0], p[1]])
        } as usize;
        if n > 0 && 2 + n <= p.len() && p.len() - (2 + n) <= 2 {
            let body = &p[2..2 + n];
            let s = match enc {
                Encoding::Utf8 => std::str::from_utf8(body).ok().map(str::to_string),
                Encoding::Utf16 if n.is_multiple_of(2) => {
                    let u: Vec<u16> = body
                        .chunks_exact(2)
                        .map(|c| {
                            if be {
                                u16::from_be_bytes([c[0], c[1]])
                            } else {
                                u16::from_le_bytes([c[0], c[1]])
                            }
                        })
                        .collect();
                    String::from_utf16(&u).ok()
                }
                _ => None,
            };
            if let Some(s) = s {
                if s.chars().all(|c| !c.is_control()) && !s.contains(['{', '}', ':']) {
                    return s;
                }
            }
        }
    }
    p.iter().map(|b| format!("{b:02x}")).collect()
}

fn unit_of(enc: Encoding) -> usize {
    match enc {
        Encoding::Utf8 => 1,
        Encoding::Utf16 => 2,
        Encoding::Utf32 => 4,
    }
}

fn put_code(out: &mut Vec<u8>, c: u32, enc: Encoding, be: bool) {
    match enc {
        Encoding::Utf8 => out.push(c as u8),
        Encoding::Utf16 => out.extend_from_slice(&if be {
            (c as u16).to_be_bytes()
        } else {
            (c as u16).to_le_bytes()
        }),
        Encoding::Utf32 => {
            out.extend_from_slice(&if be { c.to_be_bytes() } else { c.to_le_bytes() })
        }
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16, be: bool) {
    out.extend_from_slice(&if be { v.to_be_bytes() } else { v.to_le_bytes() });
}

fn put_text(out: &mut Vec<u8>, s: &str, enc: Encoding, be: bool) {
    match enc {
        Encoding::Utf8 => out.extend_from_slice(s.as_bytes()),
        Encoding::Utf16 => {
            for u in s.encode_utf16() {
                put_u16(out, u, be);
            }
        }
        Encoding::Utf32 => {
            for c in s.chars() {
                put_code(out, c as u32, enc, be);
            }
        }
    }
}

/// Every tag of a message as rendered, with its raw bytes: `{g.t:p}` is
/// ambiguous on its own (hex bytes or a string parameter), so tags are
/// taken from the original file when it has the same one.
fn raw_tags(
    raw: &[u8],
    enc: Encoding,
    be: bool,
    out: &mut std::collections::HashMap<String, Vec<u8>>,
) {
    let unit = unit_of(enc);
    let u16_at = |o: usize| -> Option<u16> {
        let b: [u8; 2] = raw.get(o..o + 2)?.try_into().ok()?;
        Some(if be {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    };
    let mut o = 0;
    while o + unit <= raw.len() {
        let c = match unit {
            1 => raw[o] as u32,
            2 => u16_at(o).unwrap_or(0) as u32,
            _ => u16_at(o).unwrap_or(0) as u32 | (u16_at(o + 2).unwrap_or(0) as u32) << 16,
        };
        let c = if unit == 4 && be {
            u32::from_be_bytes(raw[o..o + 4].try_into().unwrap())
        } else {
            c
        };
        match c {
            0 => break,
            0x0E => {
                let (Some(_), Some(_), Some(n)) =
                    (u16_at(o + unit), u16_at(o + unit + 2), u16_at(o + unit + 4))
                else {
                    break;
                };
                let end = (o + unit + 6 + n as usize).min(raw.len());
                let bytes = raw[o..end].to_vec();
                out.entry(decode(&bytes, enc, be)).or_insert(bytes);
                o = end;
            }
            0x0F => o += unit + 4,
            _ => o += unit,
        }
    }
}

fn parse_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// A message's text (as [`parse`] renders it) back to raw bytes, with
/// its terminator. `known` maps rendered tags to their original bytes.
fn encode(
    text: &str,
    enc: Encoding,
    be: bool,
    known: &std::collections::HashMap<String, Vec<u8>>,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = text;
    let bad = |m: String| Error::Invalid(m);
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("{{") {
            put_code(&mut out, '{' as u32, enc, be);
            rest = r;
            continue;
        }
        if rest.starts_with('{') {
            let end = rest.find('}').ok_or_else(|| {
                bad(format!(
                    "unclosed tag in {rest:?} (write a literal {{ as {{{{)"
                ))
            })?;
            let tag = &rest[..=end];
            let body = &tag[1..tag.len() - 1];
            rest = &rest[end + 1..];
            if let Some(b) = known.get(tag) {
                out.extend_from_slice(b);
                continue;
            }
            let (close, body) = match body.strip_prefix('/') {
                Some(b) => (true, b),
                None => (false, body),
            };
            let (gt, params) = body.split_once(':').unwrap_or((body, ""));
            let (g, t) = gt
                .split_once('.')
                .and_then(|(g, t)| Some((g.parse::<u16>().ok()?, t.parse::<u16>().ok()?)))
                .ok_or_else(|| bad(format!("bad tag {tag} (expected {{group.type}})")))?;
            put_code(&mut out, if close { 0x0F } else { 0x0E }, enc, be);
            put_u16(&mut out, g, be);
            put_u16(&mut out, t, be);
            if close {
                if !params.is_empty() {
                    return Err(bad(format!("closing tag {tag} with parameters")));
                }
                continue;
            }
            let p = match parse_hex(params) {
                Some(p) => p,
                None => {
                    let mut s = Vec::new();
                    put_text(&mut s, params, enc, be);
                    let mut p = Vec::with_capacity(s.len() + 2);
                    put_u16(&mut p, s.len() as u16, be);
                    p.extend_from_slice(&s);
                    p
                }
            };
            put_u16(&mut out, p.len() as u16, be);
            out.extend_from_slice(&p);
            continue;
        }
        let next = rest.find('{').unwrap_or(rest.len());
        put_text(&mut out, &rest[..next], enc, be);
        rest = &rest[next..];
    }
    put_code(&mut out, 0, enc, be);
    Ok(out)
}

/// The MSBT `original` with the messages in `changes` (label -> text as
/// [`parse`] renders it) replaced. Only TXT2 is rebuilt; messages that are
/// not changed keep their exact bytes, and every other section is copied.
/// A label written `+Label` adds a new message (files with only LBL1 and
/// TXT2 sections); any other label the file does not have is an error.
/// Checks that the result reads back as the requested text.
pub fn rewrite(
    original: &[u8],
    changes: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<u8>> {
    rebuild(original, changes, false)
}

/// Every message encoded again from its rendered text: the file comes out
/// byte-identical when rendering loses nothing. For checks and tests.
#[doc(hidden)]
pub fn reencode(original: &[u8]) -> Result<Vec<u8>> {
    let all = parse(original)?
        .into_iter()
        .map(|m| (m.label, m.text))
        .collect();
    rebuild(original, &all, true)
}

fn rebuild(
    original: &[u8],
    changes: &std::collections::BTreeMap<String, String>,
    force: bool,
) -> Result<Vec<u8>> {
    let messages = parse(original)?;
    let be = original[8..10] == [0xFE, 0xFF];
    let enc = match original[0x0C] {
        0 => Encoding::Utf8,
        1 => Encoding::Utf16,
        _ => Encoding::Utf32,
    };
    let has = |k: &str| messages.iter().any(|m| m.label == k);
    let added: Vec<(&str, &String)> = changes
        .iter()
        .filter_map(|(k, t)| k.strip_prefix('+').map(|k| (k, t)))
        .collect();
    if let Some((k, _)) = added
        .iter()
        .find(|(k, _)| has(k) || k.is_empty() || k.len() > 255)
    {
        return Err(Error::Invalid(format!(
            "+{k}: a new label must be 1-255 bytes and not in the file yet"
        )));
    }
    let unknown: Vec<&str> = changes
        .keys()
        .filter(|k| !k.starts_with('+') && !has(k))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Err(Error::Invalid(format!(
            "labels not in the file (new messages cannot be added): {}",
            unknown.join(", ")
        )));
    }
    let r = Reader { d: original, be };
    let sections = r.u16(0x0E).unwrap_or(0) as usize;
    let mut spans = Vec::with_capacity(sections);
    let mut at = 0x20;
    for _ in 0..sections {
        let size = r
            .u32(at + 4)
            .ok_or(Error::Format("MSBT: truncated section"))? as usize;
        spans.push((at, size));
        at = (at + 0x10 + size + 15) & !15;
    }
    let (txt_at, txt_size) = *spans
        .iter()
        .find(|(a, _)| &original[*a..*a + 4] == b"TXT2")
        .ok_or(Error::Format("MSBT without TXT2"))?;
    if !added.is_empty()
        && spans
            .iter()
            .any(|(a, _)| !matches!(&original[*a..*a + 4], b"LBL1" | b"TXT2"))
    {
        return Err(Error::Unsupported(
            "MSBT: new messages need a file with only LBL1 and TXT2 sections".into(),
        ));
    }
    let base = txt_at + 0x10;
    let n = r.u32(base).unwrap_or(0) as usize;
    let mut bodies: Vec<Vec<u8>> = Vec::with_capacity(n);
    let mut known = std::collections::HashMap::new();
    for i in 0..n {
        let s = r.u32(base + 4 + 4 * i).unwrap_or(0) as usize;
        let e = if i + 1 < n {
            r.u32(base + 8 + 4 * i).unwrap_or(0) as usize
        } else {
            txt_size
        };
        let raw = original[base + s..base + e.max(s)].to_vec();
        raw_tags(&raw, enc, be, &mut known);
        bodies.push(raw);
    }
    let mut changed = false;
    for m in &messages {
        if let Some(t) = changes.get(&m.label) {
            if force || *t != m.text {
                bodies[m.index] = encode(t, enc, be, &known)?;
                changed = true;
            }
        }
    }
    for (_, t) in &added {
        bodies.push(encode(t, enc, be, &known)?);
        changed = true;
    }
    if !changed {
        return Ok(original.to_vec());
    }
    let put32 = |out: &mut Vec<u8>, v: u32| {
        out.extend_from_slice(&if be { v.to_be_bytes() } else { v.to_le_bytes() })
    };
    let lbl = if added.is_empty() {
        None
    } else {
        let (lbl_at, _) = *spans
            .iter()
            .find(|(a, _)| &original[*a..*a + 4] == b"LBL1")
            .ok_or(Error::Format("MSBT without LBL1"))?;
        let slots = r.u32(lbl_at + 0x10).unwrap_or(0) as usize;
        if slots == 0 {
            return Err(Error::Format("MSBT: empty label table"));
        }
        // Buckets in file order, new labels at the end of theirs.
        let mut buckets: Vec<Vec<(String, u32)>> = vec![Vec::new(); slots];
        for m in &messages {
            buckets[label_hash(&m.label, slots)].push((m.label.clone(), m.index as u32));
        }
        for (k, (label, _)) in added.iter().enumerate() {
            buckets[label_hash(label, slots)].push((label.to_string(), (n + k) as u32));
        }
        let mut sec = Vec::new();
        put32(&mut sec, slots as u32);
        let mut off = 4 + 8 * slots;
        for b in &buckets {
            put32(&mut sec, b.len() as u32);
            put32(&mut sec, off as u32);
            off += b.iter().map(|(l, _)| 1 + l.len() + 4).sum::<usize>();
        }
        for b in &buckets {
            for (l, i) in b {
                sec.push(l.len() as u8);
                sec.extend_from_slice(l.as_bytes());
                put32(&mut sec, *i);
            }
        }
        Some((lbl_at, sec))
    };
    let mut txt = Vec::new();
    put32(&mut txt, bodies.len() as u32);
    let mut off = 4 + 4 * bodies.len();
    for b in &bodies {
        let v = off as u32;
        txt.extend_from_slice(&if be { v.to_be_bytes() } else { v.to_le_bytes() });
        off += b.len();
    }
    for b in &bodies {
        txt.extend_from_slice(b);
    }
    let mut out = original[..0x20].to_vec();
    for &(a, size) in &spans {
        let data: &[u8] = if a == txt_at {
            &txt
        } else if let Some((_, sec)) = lbl.as_ref().filter(|(l, _)| *l == a) {
            sec
        } else {
            &original[a + 0x10..a + 0x10 + size]
        };
        out.extend_from_slice(&original[a..a + 4]);
        let len = data.len() as u32;
        out.extend_from_slice(&if be {
            len.to_be_bytes()
        } else {
            len.to_le_bytes()
        });
        out.extend_from_slice(&original[a + 8..a + 0x10]);
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(16) {
            out.push(0xAB);
        }
    }
    let total = out.len() as u32;
    out[0x12..0x16].copy_from_slice(&if be {
        total.to_be_bytes()
    } else {
        total.to_le_bytes()
    });
    let back = parse(&out)?;
    if back.len() != messages.len() + added.len() {
        return Err(Error::Invalid(
            "MSBT: messages lost while rebuilding".into(),
        ));
    }
    for m in &back {
        let want = match changes.get(&m.label) {
            Some(t) => t,
            None if m.index < messages.len() => &messages[m.index].text,
            None => &changes[&format!("+{}", m.label)],
        };
        if &m.text != want {
            return Err(Error::Invalid(format!(
                "{}: the text does not read back the same (got {:?})",
                m.label, m.text
            )));
        }
    }
    Ok(out)
}

/// The LBL1 bucket of a label.
fn label_hash(label: &str, slots: usize) -> usize {
    let h = label
        .bytes()
        .fold(0u32, |h, c| h.wrapping_mul(0x492).wrapping_add(c as u32));
    h as usize % slots
}

/// A UTF-8 MSBT (LBL1 + TXT2) with the given (label, raw message) pairs,
/// for tests and fixtures; not a full writer.
#[doc(hidden)]
pub fn build(messages: &[(&str, &[u8])]) -> Vec<u8> {
    fn section(out: &mut Vec<u8>, magic: &[u8], data: &[u8]) {
        out.extend_from_slice(magic);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(16) {
            out.push(0xAB);
        }
    }
    let mut lbl = Vec::new();
    lbl.extend_from_slice(&1u32.to_le_bytes());
    lbl.extend_from_slice(&(messages.len() as u32).to_le_bytes());
    lbl.extend_from_slice(&12u32.to_le_bytes());
    for (i, (name, _)) in messages.iter().enumerate() {
        lbl.push(name.len() as u8);
        lbl.extend_from_slice(name.as_bytes());
        lbl.extend_from_slice(&(i as u32).to_le_bytes());
    }
    let mut txt = Vec::new();
    txt.extend_from_slice(&(messages.len() as u32).to_le_bytes());
    let mut off = 4 + 4 * messages.len();
    let mut body = Vec::new();
    for (_, m) in messages {
        txt.extend_from_slice(&(off as u32).to_le_bytes());
        body.extend_from_slice(m);
        body.push(0);
        off += m.len() + 1;
    }
    txt.extend_from_slice(&body);
    let mut out = b"MsgStdBn\xFF\xFE\0\0\0\x03\x02\0".to_vec();
    out.resize(0x20, 0);
    section(&mut out, b"LBL1", &lbl);
    section(&mut out, b"TXT2", &txt);
    let total = out.len() as u32;
    out[0x12..0x16].copy_from_slice(&total.to_le_bytes());
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn decodes_labels_text_and_tags() {
        let mut tagged = vec![0x0E, 4, 0, 0, 0, 10, 0, 7, 0];
        tagged.extend_from_slice(b"CallFar\0");
        tagged.extend_from_slice("¡Princesa Ruto! {x}".as_bytes());
        tagged.extend_from_slice(&[0x0E, 0, 0, 3, 0, 4, 0, 0xFF, 0x00, 0x00, 0xFF]);
        tagged.extend_from_slice(b"red");
        tagged.extend_from_slice(&[0x0F, 0, 0, 3, 0]);
        let d = build(&[("Talk_00", b"Hello"), ("Talk_01", &tagged)]);
        let m = parse(&d).unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].label, "Talk_00");
        assert_eq!(m[0].text, "Hello");
        assert_eq!(m[1].label, "Talk_01");
        assert_eq!(
            m[1].text,
            "{4.0:CallFar}¡Princesa Ruto! {{x}{0.3:ff0000ff}red{/0.3}"
        );
    }

    #[test]
    fn rewrites_only_the_changed_messages() {
        let mut tagged = vec![0x0E, 4, 0, 0, 0, 10, 0, 7, 0];
        tagged.extend_from_slice(b"CallFar\0");
        tagged.extend_from_slice(b"Hi");
        let d = build(&[("A", &tagged), ("B", b"Old"), ("C", b"Keep")]);
        assert_eq!(reencode(&d).unwrap(), d);
        let mut c = std::collections::BTreeMap::new();
        c.insert(
            "B".to_string(),
            "{4.0:CallFar}Ny {{x} {0.3:ff00}r{/0.3}".to_string(),
        );
        let out = rewrite(&d, &c).unwrap();
        let m = parse(&out).unwrap();
        assert_eq!(m[0].text, "{4.0:CallFar}Hi");
        assert_eq!(m[1].text, c["B"]);
        assert_eq!(m[2].text, "Keep");
        assert_eq!(
            u32::from_le_bytes(out[0x12..0x16].try_into().unwrap()) as usize,
            out.len()
        );
        // A string parameter the file never had is length-prefixed.
        c.insert("C".to_string(), "{4.0:Wave}".to_string());
        let m = parse(&rewrite(&d, &c).unwrap()).unwrap();
        assert_eq!(m[2].text, "{4.0:Wave}");
        c.insert("Z".to_string(), "x".to_string());
        assert!(rewrite(&d, &c).is_err());
        c.remove("Z");
        c.insert("A".to_string(), "{oops".to_string());
        assert!(rewrite(&d, &c).is_err());
    }

    #[test]
    fn adds_new_messages() {
        let d = build(&[("A", b"One"), ("B", b"Two")]);
        let mut c = std::collections::BTreeMap::new();
        c.insert("+New_Name".to_string(), "Three".to_string());
        c.insert("B".to_string(), "Deux".to_string());
        let out = rewrite(&d, &c).unwrap();
        let mut m: Vec<(String, String)> = parse(&out)
            .unwrap()
            .into_iter()
            .map(|m| (m.label, m.text))
            .collect();
        m.sort();
        let want = [("A", "One"), ("B", "Deux"), ("New_Name", "Three")];
        assert_eq!(
            m,
            want.map(|(l, t)| (l.to_string(), t.to_string())).to_vec()
        );
        // The label sits in the bucket of its hash.
        let slots = u32::from_le_bytes(out[0x30..0x34].try_into().unwrap()) as usize;
        let bucket = label_hash("New_Name", slots);
        let n = u32::from_le_bytes(out[0x34 + 8 * bucket..][..4].try_into().unwrap());
        assert!(n >= 1);
        c.insert("+A".to_string(), "dup".to_string());
        assert!(rewrite(&d, &c).is_err());
    }

    #[test]
    fn rejects_other_files() {
        assert!(parse(b"SARC").is_err());
    }
}
