//! What the viewer shows for a file: its bytes decompressed and decoded
//! into text (BYML as YAML, flows and AI trees as JSON), images,
//! messages, an archive's members, or a hex dump.

use std::path::PathBuf;
use std::sync::Arc;

use nx2_formats::{ainb, bfevfl, byml, msbt, sarc, tex, zs};

pub struct TexImage {
    pub name: String,
    pub width: usize,
    pub height: usize,
    pub info: String,
    pub rgba: Result<Vec<u8>, String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    Yaml,
    Json,
    Plain,
}

pub struct Member {
    pub name: String,
    pub offset: usize,
    pub len: usize,
}

pub enum Content {
    Text {
        text: String,
        /// Byte ranges of the lines of `text`.
        lines: Vec<(usize, usize)>,
        syntax: Syntax,
        /// Converted from a binary format: saving writes the conversion.
        converted: bool,
    },
    Images(Vec<TexImage>),
    Messages(Vec<(String, String)>),
    Archive(Vec<Member>),
    Hex,
}

pub struct Preview {
    pub name: String,
    /// Display path (romfs path, or path inside an archive).
    pub path: String,
    pub format: String,
    pub stored_size: u64,
    pub compressed: bool,
    /// Decompressed bytes.
    pub data: Arc<Vec<u8>>,
    pub content: Content,
    pub note: Option<String>,
    /// The file on disk, for files of a mod folder.
    pub disk: Option<PathBuf>,
    /// Folder of the mod's romfs this file goes to (`X.pack.d/...` for
    /// archive members).
    pub mod_dir: String,
}

const TEXT_EXT: &[&str] = &[
    "yml", "yaml", "json", "txt", "csv", "xml", "ini", "md", "lua", "py", "sh", "toml", "cfg",
];

const MAX_IMAGES: usize = 64;

impl Preview {
    pub fn build(name: &str, path: &str, raw: Vec<u8>, disk: Option<PathBuf>) -> Preview {
        let stored_size = raw.len() as u64;
        let (data, compressed, mut note) = if zs::is_frame(&raw) {
            match zs::decompress(&raw) {
                Ok(d) => (d, true, None),
                Err(e) => (raw, false, Some(format!("no se pudo descomprimir: {e}"))),
            }
        } else {
            (raw, false, None)
        };
        let base = name.strip_suffix(".zs").unwrap_or(name);
        let ext = base.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        let (format, content) = match detect(&ext, &data) {
            Ok(x) => x,
            Err(e) => {
                note.get_or_insert(e);
                ("Binario".to_string(), Content::Hex)
            }
        };
        Preview {
            name: name.to_string(),
            path: path.to_string(),
            format,
            stored_size,
            compressed,
            data: Arc::new(data),
            content,
            note,
            disk,
            mod_dir: String::new(),
        }
    }

    pub fn error(name: &str, path: &str, msg: String) -> Preview {
        Preview {
            name: name.to_string(),
            path: path.to_string(),
            format: "Error".into(),
            stored_size: 0,
            compressed: false,
            data: Arc::default(),
            content: Content::Hex,
            note: Some(msg),
            disk: None,
            mod_dir: String::new(),
        }
    }

    /// The conversion of this file for "Exportar convertido": file name
    /// suffix and bytes, or `None` when there is none.
    pub fn converted(&self) -> Option<Vec<(String, Vec<u8>)>> {
        let base = self.name.strip_suffix(".zs").unwrap_or(&self.name);
        match &self.content {
            Content::Text {
                text,
                converted: true,
                syntax,
                ..
            } => {
                let ext = if *syntax == Syntax::Yaml {
                    "yml"
                } else {
                    "json"
                };
                Some(vec![(format!("{base}.{ext}"), text.as_bytes().to_vec())])
            }
            Content::Messages(m) => {
                let map: serde_json::Map<String, serde_json::Value> = m
                    .iter()
                    .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                    .collect();
                let text = serde_json::to_string_pretty(&map).ok()?;
                Some(vec![(format!("{base}.json"), text.into_bytes())])
            }
            Content::Images(imgs) => {
                let single = imgs.len() == 1;
                let out: Vec<_> = imgs
                    .iter()
                    .filter_map(|t| {
                        let px = t.rgba.as_ref().ok()?;
                        let png =
                            nx2_formats::image::png_rgba(t.width, t.height, px, false).ok()?;
                        let n = if single {
                            format!("{base}.png")
                        } else {
                            format!("{base}.{}.png", t.name)
                        };
                        Some((n, png))
                    })
                    .collect();
                (!out.is_empty()).then_some(out)
            }
            _ => None,
        }
    }

    /// How this file goes into a mod folder so that `nx2 pack` turns it
    /// back into the game's file: BYML as `X.yml`, flows as
    /// `X.bfevfl.json`, messages as `X.msbt.json`, the rest decompressed.
    pub fn for_mod(&self) -> (String, Vec<u8>) {
        let base = self.name.strip_suffix(".zs").unwrap_or(&self.name);
        match &self.content {
            Content::Text {
                text,
                converted: true,
                syntax: Syntax::Yaml,
                ..
            } => (format!("{base}.yml"), text.as_bytes().to_vec()),
            Content::Text {
                text,
                converted: true,
                ..
            } if base.ends_with(".bfevfl") => (format!("{base}.json"), text.as_bytes().to_vec()),
            Content::Messages(_) => self
                .converted()
                .and_then(|mut v| v.pop())
                .unwrap_or_default(),
            _ => (base.to_string(), self.data.to_vec()),
        }
    }
}

fn text(text: String, syntax: Syntax, converted: bool) -> Content {
    let mut lines = Vec::new();
    let mut start = 0;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            lines.push((start, i));
            start = i + 1;
        }
    }
    if start < text.len() || lines.is_empty() {
        lines.push((start, text.len()));
    }
    Content::Text {
        text,
        lines,
        syntax,
        converted,
    }
}

fn detect(ext: &str, d: &[u8]) -> Result<(String, Content), String> {
    let err = |e: nx2_formats::Error| e.to_string();
    let magic = d.get(..4).unwrap_or(&[]);
    if matches!(magic, b"BNTX" | b"FRES" | b"FFNT") {
        let label = match magic {
            b"BNTX" => "Texturas (BNTX)",
            b"FRES" => "Modelo (BFRES)",
            _ => "Fuente (BFFNT)",
        };
        let texs = tex::load(d).map_err(err)?;
        if texs.is_empty() {
            return Ok((format!("{label}, sin texturas"), Content::Hex));
        }
        let imgs = texs.iter().take(MAX_IMAGES).map(image).collect();
        return Ok((label.to_string(), Content::Images(imgs)));
    }
    if msbt::is_msbt(d) {
        let m = msbt::parse(d).map_err(err)?;
        let rows = m.into_iter().map(|m| (m.label, m.text)).collect();
        return Ok(("Textos (MSBT)".into(), Content::Messages(rows)));
    }
    if sarc::is_sarc(d) {
        let base = d.as_ptr() as usize;
        let mut members: Vec<Member> = sarc::entries(d)
            .map_err(err)?
            .into_iter()
            .map(|e| Member {
                name: e.name,
                offset: e.data.as_ptr() as usize - base,
                len: e.data.len(),
            })
            .collect();
        members.sort_by(|a, b| a.name.cmp(&b.name));
        return Ok((
            format!("Archivo SARC ({} miembros)", members.len()),
            Content::Archive(members),
        ));
    }
    if byml::is_byml(d) {
        let doc = byml::parse(d).map_err(err)?;
        return Ok((
            "Datos (BYML › YAML)".into(),
            text(byml::to_yaml(&doc), Syntax::Yaml, true),
        ));
    }
    if bfevfl::is_bfevfl(d) {
        let v = bfevfl::to_json(d).map_err(err)?;
        let s = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        return Ok((
            "Flujo de evento (BFEVFL › JSON)".into(),
            text(s, Syntax::Json, true),
        ));
    }
    if ext == "ainb" {
        let v = ainb::parse(d).map_err(err)?;
        let s = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        return Ok((
            "Árbol de IA (AINB › JSON)".into(),
            text(s, Syntax::Json, true),
        ));
    }
    let head = &d[..d.len().min(8192)];
    let texty =
        TEXT_EXT.contains(&ext) || (!head.contains(&0) && std::str::from_utf8(head).is_ok());
    if texty && !d.is_empty() {
        if let Ok(s) = std::str::from_utf8(d) {
            let syntax = match ext {
                "yml" | "yaml" => Syntax::Yaml,
                "json" => Syntax::Json,
                _ => Syntax::Plain,
            };
            return Ok(("Texto".into(), text(s.to_string(), syntax, false)));
        }
    }
    if magic == b"\x89PNG" {
        return png(d).map(|i| ("Imagen PNG".to_string(), Content::Images(vec![i])));
    }
    Ok(("Binario".into(), Content::Hex))
}

fn image(t: &tex::Texture) -> TexImage {
    let mut info = format!("{} · {}×{}", t.format_name(), t.width, t.height);
    if t.mips > 1 {
        info += &format!(" · {} mips", t.mips);
    }
    if t.is_cube() {
        info += " · cubemap (cara 0)";
    } else if t.layers() > 1 {
        info += &format!(" · {} capas (capa 0)", t.layers());
    }
    TexImage {
        name: t.name.clone(),
        width: t.width as usize,
        height: t.height as usize,
        info,
        rgba: t.rgba(0, 0).map_err(|e| e.to_string()),
    }
}

fn png(d: &[u8]) -> Result<TexImage, String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(d));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut r = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size()];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width as usize, info.height as usize);
    let px = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => px.to_vec(),
        png::ColorType::Rgb => px.chunks(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => px
            .chunks(2)
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        png::ColorType::Grayscale => px.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("PNG indexado".into()),
    };
    Ok(TexImage {
        name: "png".into(),
        width: w,
        height: h,
        info: format!("PNG · {w}×{h}"),
        rgba: Ok(rgba),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_text_archives_and_binary() {
        let p = Preview::build("a.txt", "a.txt", b"hola\nmundo".to_vec(), None);
        match &p.content {
            Content::Text { lines, .. } => assert_eq!(lines, &vec![(0, 4), (5, 10)]),
            _ => panic!("not text"),
        }
        let s = sarc::write(&[("x/b.bin", &[1, 2, 3]), ("a.txt", b"hi")], 8);
        let p = Preview::build("t.pack", "t.pack", s, None);
        match &p.content {
            Content::Archive(m) => {
                assert_eq!(m[0].name, "a.txt");
                assert_eq!(&p.data[m[0].offset..m[0].offset + m[0].len], b"hi");
            }
            _ => panic!("not an archive"),
        }
        let p = Preview::build("b.bin", "b.bin", vec![0, 1, 2, 0xff], None);
        assert!(matches!(p.content, Content::Hex));
        assert_eq!(p.for_mod().0, "b.bin");
    }
}
