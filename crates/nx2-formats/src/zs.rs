//! `.zs` files: zstd frames, usually compressed against one of the game's
//! trained dictionaries (selected by the dictionary ID in the frame header).
//!
//! The dictionaries are game data: they ship in `Pack/ZsDic.pack.zs` of
//! each game and are registered at run time ([`register_pack`],
//! [`register`]); none are built into the binary.

use std::io::Read;
use std::sync::RwLock;

use crate::error::{Error, Result};

const FRAME_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
const DICT_MAGIC: [u8; 4] = [0x37, 0xa4, 0x30, 0xec];

/// Upper bound for one decompressed `.zs` (the largest observed is ~200 MiB).
const MAX_OUTPUT: u64 = 1 << 30;

static DICTIONARIES: RwLock<Vec<Vec<u8>>> = RwLock::new(Vec::new());
/// Dictionary IDs by the name of their `.zsdic` member (without the
/// extension): `zs`, `pack`, `bcett.byml`, `bkprb`...
static NAMES: RwLock<Vec<(String, u32)>> = RwLock::new(Vec::new());

/// Compression level of [`compress`] (zstd 1-22).
pub const DEFAULT_LEVEL: i32 = 19;

/// ID of a zstd dictionary, or `None` if `data` is not one.
pub fn dictionary_id_of(dict: &[u8]) -> Option<u32> {
    (dict.len() >= 8 && dict[..4] == DICT_MAGIC)
        .then(|| u32::from_le_bytes(dict[4..8].try_into().unwrap()))
}

/// Adds a dictionary; returns its ID, or `None` if `dict` is not a zstd
/// dictionary. Registering the same bytes twice is a no-op. Several
/// dictionaries may share an ID (different games): each is tried in turn.
pub fn register(dict: Vec<u8>) -> Option<u32> {
    let id = dictionary_id_of(&dict)?;
    let mut all = DICTIONARIES.write().unwrap_or_else(|e| e.into_inner());
    if !all.contains(&dict) {
        all.push(dict);
    }
    Some(id)
}

/// Records that the dictionary `id` is the one named `name` in the game's
/// pack (`"bcett.byml.zsdic"` or `"bcett.byml"`).
pub fn name_dictionary(name: &str, id: u32) {
    let base = name.rsplit('/').next().unwrap_or(name);
    let base = base.strip_suffix(".zsdic").unwrap_or(base).to_string();
    let mut all = NAMES.write().unwrap_or_else(|e| e.into_inner());
    if !all.iter().any(|(n, i)| *n == base && *i == id) {
        all.push((base, id));
    }
}

/// The dictionary ID the game uses for a file: the named dictionary whose
/// name is the longest suffix of the file name (`X.bcett.byml` ->
/// `bcett.byml`, `X.pack` -> `pack`), else the general `zs` one. `None`
/// when no names are known.
pub fn dictionary_for(file_name: &str) -> Option<u32> {
    let name = file_name.rsplit('/').next().unwrap_or(file_name);
    let name = name.strip_suffix(".zs").unwrap_or(name);
    let all = NAMES.read().unwrap_or_else(|e| e.into_inner());
    all.iter()
        .filter(|(n, _)| n != "zs" && name.ends_with(&format!(".{n}")))
        .max_by_key(|(n, _)| n.len())
        .or_else(|| all.iter().find(|(n, _)| n == "zs"))
        .map(|(_, id)| *id)
}

/// Compresses `data` as one zstd frame like the game's (content size in
/// the header, no checksum), against dictionary `dict_id` (0: none).
pub fn compress(data: &[u8], dict_id: u32, level: i32) -> Result<Vec<u8>> {
    let mut c = if dict_id == 0 {
        zstd::bulk::Compressor::new(level).map_err(Error::Io)?
    } else {
        let all = DICTIONARIES.read().unwrap_or_else(|e| e.into_inner());
        let dict = all
            .iter()
            .find(|d| dictionary_id_of(d) == Some(dict_id))
            .ok_or(Error::UnknownDictionary(dict_id))?;
        zstd::bulk::Compressor::with_dictionary(level, dict).map_err(Error::Io)?
    };
    c.include_checksum(false).map_err(Error::Io)?;
    c.include_contentsize(true).map_err(Error::Io)?;
    c.compress(data).map_err(Error::Io)
}

/// Registers every dictionary of a `ZsDic.pack.zs` (a SARC, compressed or
/// not) and returns their IDs.
pub fn register_pack(data: &[u8]) -> Result<Vec<u32>> {
    let plain;
    let sarc = if is_frame(data) {
        plain = decompress(data)?;
        &plain[..]
    } else {
        data
    };
    let mut ids = Vec::new();
    for e in crate::sarc::entries(sarc)? {
        if let Some(id) = register(e.data.to_vec()) {
            name_dictionary(&e.name, id);
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return Err(Error::Format("the pack holds no zstd dictionaries"));
    }
    Ok(ids)
}

/// The registered dictionaries.
pub fn registered() -> Vec<Vec<u8>> {
    DICTIONARIES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn has_dictionaries() -> bool {
    !DICTIONARIES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
}

pub fn is_frame(data: &[u8]) -> bool {
    data.starts_with(&FRAME_MAGIC)
}

/// Dictionary ID declared in a frame header (0 when none), or `None` if the
/// data is not a zstd frame.
pub fn dictionary_id(data: &[u8]) -> Option<u32> {
    if !is_frame(data) || data.len() < 6 {
        return None;
    }
    let descriptor = data[4];
    let id_len = [0usize, 1, 2, 4][(descriptor & 0x03) as usize];
    let single_segment = descriptor & 0x20 != 0;
    let start = 5 + usize::from(!single_segment);
    let bytes = data.get(start..start + id_len)?;
    Some(
        bytes
            .iter()
            .rev()
            .fold(0u32, |acc, b| (acc << 8) | u32::from(*b)),
    )
}

fn read_all(reader: impl Read) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    reader
        .take(MAX_OUTPUT + 1)
        .read_to_end(&mut out)
        .map_err(Error::Io)?;
    if out.len() as u64 > MAX_OUTPUT {
        return Err(Error::Format("decompressed size exceeds 1 GiB"));
    }
    Ok(out)
}

/// Decompresses one `.zs` file.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    let id = dictionary_id(data).ok_or(Error::Format("not a zstd frame"))?;
    if id == 0 {
        return read_all(zstd::stream::read::Decoder::new(data).map_err(Error::Io)?);
    }
    let all = DICTIONARIES.read().unwrap_or_else(|e| e.into_inner());
    let mut last = None;
    for dict in all.iter().filter(|d| dictionary_id_of(d) == Some(id)) {
        match zstd::stream::read::Decoder::with_dictionary(data, dict)
            .map_err(Error::Io)
            .and_then(read_all)
        {
            Ok(out) => return Ok(out),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or(Error::UnknownDictionary(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dictionary(id: u32) -> Vec<u8> {
        let samples: Vec<Vec<u8>> = (0..200)
            .map(|i| format!("BY\x07 sample {i} payload repeated {} times", i % 7).into_bytes())
            .collect();
        let mut dict = zstd::dict::from_samples(&samples, 4096).unwrap();
        dict[4..8].copy_from_slice(&id.to_le_bytes());
        dict
    }

    #[test]
    fn round_trips_with_and_without_dictionary() {
        let payload =
            b"BY\x07\x00 some bgyml-looking payload, repeated repeated repeated".repeat(20);
        let plain = zstd::bulk::compress(&payload, 3).unwrap();
        assert_eq!(dictionary_id(&plain), Some(0));
        assert_eq!(decompress(&plain).unwrap(), payload);

        let dict = test_dictionary(0x7e57);
        assert_eq!(register(dict.clone()), Some(0x7e57));
        let mut c = zstd::bulk::Compressor::with_dictionary(3, &dict).unwrap();
        let framed = c.compress(&payload).unwrap();
        assert_eq!(dictionary_id(&framed), Some(0x7e57));
        assert_eq!(decompress(&framed).unwrap(), payload);
    }

    #[test]
    fn compresses_like_the_game() {
        let dict = test_dictionary(0x7e58);
        register(dict);
        name_dictionary("zs.zsdic", 0x7e58);
        name_dictionary("bcett.byml.zsdic", 0x7e59);
        name_dictionary("byml", 0x7e5a);
        assert_eq!(dictionary_for("A/B.bcett.byml.zs"), Some(0x7e59));
        assert_eq!(dictionary_for("Foo.byml"), Some(0x7e5a));
        assert_eq!(dictionary_for("Foo.bntx"), Some(0x7e58));
        let payload = b"BY\x07\x00 sample 3 payload repeated 3 times".repeat(9);
        let z = compress(&payload, 0x7e58, DEFAULT_LEVEL).unwrap();
        // Single segment with the content size, no checksum.
        assert_eq!(z[4] & 0x24, 0x20);
        assert_eq!(dictionary_id(&z), Some(0x7e58));
        assert_eq!(decompress(&z).unwrap(), payload);
        assert!(compress(&payload, 0x7e5b, 3).is_err());
    }

    #[test]
    fn unknown_dictionary_is_reported() {
        let dict = test_dictionary(0x0bad_d1c7);
        let mut c = zstd::bulk::Compressor::with_dictionary(3, &dict).unwrap();
        let framed = c.compress(b"payload payload payload").unwrap();
        assert!(matches!(
            decompress(&framed),
            Err(Error::UnknownDictionary(0x0bad_d1c7))
        ));
    }
}
