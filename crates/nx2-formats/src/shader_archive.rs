//! Structure of a BFSHA (version 1.1.9, Switch 2): shader models, their
//! options, programs (one per option combination), resource bindings,
//! uniform layouts and the per-stage NVN2 code inside the BNSH.
//!
//! Reverse-engineered on the OoT shader archives (`Model`, `Foliage`,
//! `TerrainGround`, `SceneMaterial`, `MergeShader`); all offsets are from
//! the start of the file unless noted.
//!
//! ```text
//! +0x20 u64 -> archive: +0x00 name, +0x10 models (0x100 each), +0x40 u16 count
//! model  +0x00 name  +0x08 static options  +0x18 dynamic options (0x28 each)
//!        +0x30 attribute dict  +0x40 sampler dict  +0x58 uniform blocks (0x20)
//!        +0x78 storage buffer dict  +0x88 programs (0x40)  +0x90 option keys
//!        +0xA8 BNSH  +0xE4 u16 static / +0xE6 dynamic option count
//!        +0xE8 u16 program count  +0xEA u8 static / +0xEB dynamic key words
//! option +0x00 name  +0x08 choice dict  +0x1A u16 default  +0x20 u32 mask
//!        +0x24 u8 key word  +0x25 u8 shift: choice = (key[word] & mask) >> shift
//! block  +0x00 uniforms (0x10: +0x0C u16 offset + 1)  +0x08 dict
//!        +0x10 default data  +0x18 u8 index  +0x1A u16 size  +0x1C u16 count
//! program +0x00 sampler / +0x10 block / +0x18 storage binding tables:
//!        one [vertex, fragment] pair of i32 slots per resource, -1 unused
//!        +0x20 u64 -> variation: +0x10 u64 binary program (from the BNSH)
//! binary program +0x08 * stage: code descriptor (from the BNSH) for stage
//!        1 vertex, 5 fragment, 8 task, 9 mesh, ...
//! code   +0x08 control, +0x10 code (from the BNSH), +0x18 u32 code size,
//!        +0x1C u32 control size; graphics code starts with a 0x80-byte
//!        shader program header, then Ampere (SM86) machine code
//! dict   magic ('DIC ' or 0), u32 count, 0x10-byte nodes (the first is the root),
//!        +0x08 name
//! ```
//!
//! In fragment code, uniform block slot `s` is constant bank `c[s + 3]`
//! and sampler slot `s` is texture handle `8 + 2 * s`.

use crate::error::{Error, Result};

fn u8_at(d: &[u8], o: usize) -> usize {
    d.get(o).copied().unwrap_or(0) as usize
}
fn u16_at(d: &[u8], o: usize) -> usize {
    d.get(o..o + 2)
        .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as usize)
}
fn u32_at(d: &[u8], o: usize) -> u32 {
    d.get(o..o + 4)
        .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}
fn ptr(d: &[u8], o: usize) -> usize {
    d.get(o..o + 8).map_or(0, |b| {
        let v = u64::from_le_bytes(b.try_into().unwrap());
        if v as usize >= d.len() {
            0
        } else {
            v as usize
        }
    })
}

/// A `[u16 length][bytes]` string.
fn pstr(d: &[u8], o: usize) -> String {
    if o == 0 {
        return String::new();
    }
    let n = u16_at(d, o);
    d.get(o + 2..o + 2 + n)
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default()
}

/// Names of a resource dictionary, in index order.
fn dict_names(d: &[u8], o: usize) -> Vec<String> {
    if o == 0 || o + 8 > d.len() {
        return Vec::new();
    }
    let n = (u32_at(d, o + 4) as usize).min(65536);
    (0..n)
        .map(|i| pstr(d, ptr(d, o + 8 + 16 * (i + 1) + 8)))
        .collect()
}

/// A static or dynamic shader option.
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderOption {
    pub name: String,
    pub choices: Vec<String>,
    pub default: usize,
    pub word: usize,
    pub mask: u32,
    pub shift: u32,
}

impl ShaderOption {
    /// Choice index selected by a program key.
    pub fn index(&self, key: &[u32]) -> usize {
        key.get(self.word)
            .map_or(0, |w| ((w & self.mask) >> self.shift) as usize)
    }

    /// Choice selected by a program key.
    pub fn value(&self, key: &[u32]) -> Option<&str> {
        self.choices.get(self.index(key)).map(String::as_str)
    }

    pub fn default_value(&self) -> Option<&str> {
        self.choices.get(self.default).map(String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Uniform {
    pub name: String,
    /// Byte offset in the block, `None` when the uniform is not laid out.
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UniformBlock {
    pub name: String,
    pub size: usize,
    pub uniforms: Vec<Uniform>,
}

impl UniformBlock {
    /// Name of the uniform covering a byte offset, with a component
    /// suffix (`.y`, `.z`, `.w`) when the offset is inside a vector.
    pub fn name_at(&self, offset: usize) -> Option<String> {
        let mut best: Option<(usize, &str)> = None;
        for u in &self.uniforms {
            if let Some(o) = u.offset {
                if o <= offset && offset < o + 16 && best.is_none_or(|b| o > b.0) {
                    best = Some((o, &u.name));
                }
            }
        }
        let (o, name) = best?;
        Some(match (offset - o) / 4 {
            0 => name.to_string(),
            k => format!("{name}.{}", ['x', 'y', 'z', 'w'][k]),
        })
    }
}

/// Pipeline stage of a program; the value is the slot in the BNSH binary
/// program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Vertex = 1,
    Hull = 2,
    Domain = 3,
    Geometry = 4,
    Fragment = 5,
    Compute = 6,
    Task = 8,
    Mesh = 9,
}

impl Stage {
    pub const ALL: [Stage; 8] = [
        Stage::Vertex,
        Stage::Hull,
        Stage::Domain,
        Stage::Geometry,
        Stage::Fragment,
        Stage::Compute,
        Stage::Task,
        Stage::Mesh,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Stage::Vertex => "vert",
            Stage::Hull => "hull",
            Stage::Domain => "domain",
            Stage::Geometry => "geom",
            Stage::Fragment => "frag",
            Stage::Compute => "comp",
            Stage::Task => "task",
            Stage::Mesh => "mesh",
        }
    }

    /// Column of the stage in the binding tables, if it has one.
    fn binding_column(self) -> Option<usize> {
        match self {
            Stage::Vertex => Some(0),
            Stage::Fragment => Some(1),
            _ => None,
        }
    }
}

/// The code of one stage of a program.
#[derive(Debug, Clone, Copy)]
pub struct StageCode<'a> {
    pub stage: Stage,
    /// Program header (0x80 bytes, graphics stages) and machine code.
    pub code: &'a [u8],
    pub control: &'a [u8],
}

impl<'a> StageCode<'a> {
    /// The machine code without the shader program header.
    pub fn machine_code(&self) -> &'a [u8] {
        match self.stage {
            Stage::Compute => self.code,
            _ => self.code.get(0x80..).unwrap_or(&[]),
        }
    }
}

/// Resource slots of one program: per resource, `[vertex, fragment]`
/// (`-1` when unused).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bindings {
    pub samplers: Vec<[i32; 2]>,
    pub blocks: Vec<[i32; 2]>,
    pub storage: Vec<[i32; 2]>,
}

#[derive(Debug, Clone)]
pub struct ShaderModel {
    pub name: String,
    pub static_options: Vec<ShaderOption>,
    pub dynamic_options: Vec<ShaderOption>,
    pub attributes: Vec<String>,
    pub samplers: Vec<String>,
    pub blocks: Vec<UniformBlock>,
    pub storage_buffers: Vec<String>,
    pub program_count: usize,
    static_words: usize,
    dynamic_words: usize,
    programs_at: usize,
    keys_at: usize,
    bnsh: usize,
}

/// A parsed BFSHA; it borrows the file data.
#[derive(Debug, Clone)]
pub struct Archive<'a> {
    pub data: &'a [u8],
    pub name: String,
    pub models: Vec<ShaderModel>,
}

const MODEL_SIZE: usize = 0x100;
const OPTION_SIZE: usize = 0x28;
const BLOCK_SIZE: usize = 0x20;
const PROGRAM_SIZE: usize = 0x40;

fn option(d: &[u8], o: usize) -> ShaderOption {
    ShaderOption {
        name: pstr(d, ptr(d, o)),
        choices: dict_names(d, ptr(d, o + 8)),
        default: u16_at(d, o + 0x1A),
        mask: u32_at(d, o + 0x20),
        word: u8_at(d, o + 0x24),
        shift: u8_at(d, o + 0x25) as u32,
    }
}

fn block(d: &[u8], o: usize) -> UniformBlock {
    let names = dict_names(d, ptr(d, o + 8));
    let at = ptr(d, o);
    let count = u16_at(d, o + 0x1C).min(names.len());
    UniformBlock {
        name: String::new(),
        size: u16_at(d, o + 0x1A),
        uniforms: (0..count)
            .map(|i| Uniform {
                name: names[i].clone(),
                offset: if at == 0 {
                    None
                } else {
                    u16_at(d, at + 0x10 * i + 0xC).checked_sub(1)
                },
            })
            .collect(),
    }
}

fn model(d: &[u8], o: usize) -> ShaderModel {
    let options = |at: usize, n: usize| -> Vec<ShaderOption> {
        if at == 0 {
            return Vec::new();
        }
        (0..n).map(|i| option(d, at + OPTION_SIZE * i)).collect()
    };
    let block_names = dict_names(d, ptr(d, o + 0x60));
    let blocks_at = ptr(d, o + 0x58);
    let blocks = block_names
        .iter()
        .enumerate()
        .map(|(i, name)| UniformBlock {
            name: name.clone(),
            ..if blocks_at == 0 {
                UniformBlock {
                    name: String::new(),
                    size: 0,
                    uniforms: Vec::new(),
                }
            } else {
                block(d, blocks_at + BLOCK_SIZE * i)
            }
        })
        .collect();
    ShaderModel {
        name: pstr(d, ptr(d, o)),
        static_options: options(ptr(d, o + 0x08), u16_at(d, o + 0xE4)),
        dynamic_options: options(ptr(d, o + 0x18), u16_at(d, o + 0xE6)),
        attributes: dict_names(d, ptr(d, o + 0x30)),
        samplers: dict_names(d, ptr(d, o + 0x40)),
        blocks,
        storage_buffers: dict_names(d, ptr(d, o + 0x78)),
        program_count: u16_at(d, o + 0xE8),
        static_words: u8_at(d, o + 0xEA),
        dynamic_words: u8_at(d, o + 0xEB),
        programs_at: ptr(d, o + 0x88),
        keys_at: ptr(d, o + 0x90),
        bnsh: ptr(d, o + 0xA8),
    }
}

/// Parses the archive structure of a BFSHA.
pub fn parse(d: &[u8]) -> Result<Archive<'_>> {
    if d.get(..4) != Some(b"FSHA") {
        return Err(Error::Format("not a BFSHA file"));
    }
    let res = ptr(d, 0x20);
    if res == 0 {
        return Err(Error::Invalid("BFSHA without an archive header".into()));
    }
    let at = ptr(d, res + 0x10);
    let n = u16_at(d, res + 0x40);
    if at == 0 || at + MODEL_SIZE * n > d.len() {
        return Err(Error::Invalid("BFSHA model table out of bounds".into()));
    }
    Ok(Archive {
        data: d,
        name: pstr(d, ptr(d, res)),
        models: (0..n).map(|i| model(d, at + MODEL_SIZE * i)).collect(),
    })
}

impl ShaderModel {
    /// Option key of a program: the static words, then the dynamic ones.
    pub fn key(&self, d: &[u8], program: usize) -> Vec<u32> {
        let n = self.static_words + self.dynamic_words;
        (0..n)
            .map(|i| u32_at(d, self.keys_at + 4 * (program * n + i)))
            .collect()
    }

    /// Choice of every option (static, then dynamic) in a program.
    pub fn options<'m>(&'m self, d: &[u8], program: usize) -> Vec<(&'m str, &'m str)> {
        let key = self.key(d, program);
        self.static_options
            .iter()
            .chain(&self.dynamic_options)
            .map(|o| (o.name.as_str(), o.value(&key).unwrap_or("?")))
            .collect()
    }

    pub fn option(&self, name: &str) -> Option<&ShaderOption> {
        self.static_options
            .iter()
            .chain(&self.dynamic_options)
            .find(|o| o.name == name)
    }

    pub fn bindings(&self, d: &[u8], program: usize) -> Bindings {
        let p = self.programs_at + PROGRAM_SIZE * program;
        let table = |at: usize, n: usize| -> Vec<[i32; 2]> {
            if at == 0 {
                return vec![[-1, -1]; n];
            }
            (0..n)
                .map(|i| {
                    [
                        u32_at(d, at + 8 * i) as i32,
                        u32_at(d, at + 8 * i + 4) as i32,
                    ]
                })
                .collect()
        };
        Bindings {
            samplers: table(ptr(d, p), self.samplers.len()),
            blocks: table(ptr(d, p + 0x10), self.blocks.len()),
            storage: table(ptr(d, p + 0x18), self.storage_buffers.len()),
        }
    }

    /// Offset of a program's binary program, from the BNSH start.
    fn binary_program(&self, d: &[u8], program: usize) -> Option<usize> {
        if program >= self.program_count || self.programs_at == 0 || self.bnsh == 0 {
            return None;
        }
        let variation = ptr(d, self.programs_at + PROGRAM_SIZE * program + 0x20);
        if variation == 0 {
            return None;
        }
        let bp = u32_at(d, variation + 0x10) as usize;
        (bp != 0).then_some(self.bnsh + bp)
    }

    /// The stages a program has code for.
    pub fn stages(&self, d: &[u8], program: usize) -> Vec<Stage> {
        Stage::ALL
            .into_iter()
            .filter(|&s| self.stage_code(d, program, s).is_some())
            .collect()
    }

    pub fn stage_code<'a>(
        &self,
        d: &'a [u8],
        program: usize,
        stage: Stage,
    ) -> Option<StageCode<'a>> {
        let bp = self.binary_program(d, program)?;
        let desc = u32_at(d, bp + 8 * stage as usize) as usize;
        if desc == 0 {
            return None;
        }
        let desc = self.bnsh + desc;
        let code = self.bnsh + u32_at(d, desc + 0x10) as usize;
        let control = self.bnsh + u32_at(d, desc + 0x08) as usize;
        let size = u32_at(d, desc + 0x18) as usize;
        let csize = u32_at(d, desc + 0x1C) as usize;
        Some(StageCode {
            stage,
            code: d.get(code..code + size)?,
            control: d.get(control..control + csize).unwrap_or(&[]),
        })
    }

    /// Programs whose static options take the given values (options the
    /// model does not have are ignored), best match first: those with
    /// more of the remaining options at their default.
    pub fn find(&self, d: &[u8], wanted: &[(String, String)]) -> Vec<usize> {
        let wanted: Vec<(&ShaderOption, &str)> = wanted
            .iter()
            .filter_map(|(n, v)| Some((self.option(n)?, v.as_str())))
            .collect();
        let mut hits: Vec<(usize, usize)> = (0..self.program_count)
            .filter_map(|p| {
                let key = self.key(d, p);
                wanted
                    .iter()
                    .all(|(o, v)| o.value(&key) == Some(v))
                    .then(|| {
                        let defaults = self
                            .static_options
                            .iter()
                            .filter(|o| !wanted.iter().any(|w| w.0.name == o.name))
                            .filter(|o| o.index(&key) == o.default)
                            .count();
                        (p, defaults)
                    })
            })
            .collect();
        hits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        hits.into_iter().map(|h| h.0).collect()
    }

    /// Names for the operands of a stage's code: `c[bank][offset]` ->
    /// uniform, and texture handle -> sampler.
    pub fn resource_names(&self, d: &[u8], program: usize, stage: Stage) -> ResourceNames<'_> {
        let col = stage.binding_column();
        let b = self.bindings(d, program);
        let slot_of = |pair: &[i32; 2]| col.and_then(|c| usize::try_from(pair[c]).ok());
        ResourceNames {
            banks: b
                .blocks
                .iter()
                .zip(&self.blocks)
                .filter_map(|(pair, blk)| Some((slot_of(pair)? + 3, blk)))
                .collect(),
            textures: b
                .samplers
                .iter()
                .zip(&self.samplers)
                .filter_map(|(pair, name)| Some((8 + 2 * slot_of(pair)?, name.as_str())))
                .collect(),
        }
    }
}

/// See [`ShaderModel::resource_names`].
#[derive(Debug, Clone, Default)]
pub struct ResourceNames<'m> {
    pub banks: Vec<(usize, &'m UniformBlock)>,
    pub textures: Vec<(usize, &'m str)>,
}

impl ResourceNames<'_> {
    /// `gsys_material.ns_param_color0` for a constant bank and offset.
    pub fn constant(&self, bank: usize, offset: usize) -> Option<String> {
        let (_, blk) = self.banks.iter().find(|b| b.0 == bank)?;
        Some(format!("{}.{}", blk.name, blk.name_at(offset)?))
    }

    pub fn texture(&self, handle: usize) -> Option<&str> {
        self.textures.iter().find(|t| t.0 == handle).map(|t| t.1)
    }
}

impl Archive<'_> {
    pub fn model(&self, name: &str) -> Option<&ShaderModel> {
        self.models.iter().find(|m| m.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_decodes_its_key_bits() {
        let o = ShaderOption {
            name: "x".into(),
            choices: vec!["a".into(), "b".into(), "c".into()],
            default: 0,
            word: 1,
            mask: 0x0000_0300,
            shift: 8,
        };
        assert_eq!(o.value(&[0, 0x0000_0200]), Some("c"));
        assert_eq!(o.value(&[0, 0]), Some("a"));
        assert_eq!(o.value(&[0, 0x0000_0300]), None);
    }

    #[test]
    fn uniform_names_cover_vectors() {
        let b = UniformBlock {
            name: "gsys_material".into(),
            size: 0x40,
            uniforms: vec![
                Uniform {
                    name: "color".into(),
                    offset: Some(0x10),
                },
                Uniform {
                    name: "scale".into(),
                    offset: Some(0x20),
                },
                Uniform {
                    name: "bias".into(),
                    offset: Some(0x24),
                },
                Uniform {
                    name: "unused".into(),
                    offset: None,
                },
            ],
        };
        assert_eq!(b.name_at(0x10).as_deref(), Some("color"));
        assert_eq!(b.name_at(0x1C).as_deref(), Some("color.w"));
        assert_eq!(b.name_at(0x24).as_deref(), Some("bias"));
        assert_eq!(b.name_at(0x08), None);
    }

    #[test]
    fn rejects_other_files() {
        assert!(parse(b"FRES\0\0\0\0").is_err());
    }
}
