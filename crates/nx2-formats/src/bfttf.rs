//! BFTTF / BFOTF fonts: a TrueType/OpenType file XOR-ed word by word
//! (big-endian `u32`) with a platform key. Keys as documented by
//! BFTTFutil / NintyFont.

const KEYS: [(u32, u32); 3] = [
    (0x1A87_9BD9, 0xA601_8502), // Windows build (used by Ocarina of Time)
    (0x1E1A_F836, 0x4962_1806), // NX
    (0xC1DE_68F3, 0x8CF2_DCD9), // Cafe
];

/// Returns the decoded font, or `None` if `data` is not a known BFTTF.
pub fn decode(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 12 || !data.len().is_multiple_of(4) {
        return None;
    }
    let magic = u32::from_le_bytes(data[0..4].try_into().unwrap());
    let key = KEYS.iter().find(|(m, _)| *m == magic)?.1;
    let len = (u32::from_be_bytes(data[4..8].try_into().unwrap()) ^ key) as usize;
    if len != data.len() - 8 {
        return None;
    }
    let mut out = Vec::with_capacity(len);
    for word in data[8..].chunks_exact(4) {
        let w = u32::from_be_bytes(word.try_into().unwrap()) ^ key;
        out.extend_from_slice(&w.to_be_bytes());
    }
    Some(out)
}

/// File extension for a decoded font (`ttf` or `otf`).
pub fn extension(font: &[u8]) -> &'static str {
    if font.starts_with(b"OTTO") {
        "otf"
    } else {
        "ttf"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_xored_font() {
        let font = [0x00u8, 0x01, 0x00, 0x00, 1, 2, 3, 4];
        let key = 0xA601_8502u32;
        let mut enc = 0x1A87_9BD9u32.to_le_bytes().to_vec();
        enc.extend_from_slice(&(font.len() as u32 ^ key).to_be_bytes());
        for w in font.chunks(4) {
            enc.extend_from_slice(&(u32::from_be_bytes(w.try_into().unwrap()) ^ key).to_be_bytes());
        }
        assert_eq!(decode(&enc).unwrap(), font);
        assert_eq!(extension(&font), "ttf");
        assert!(decode(&font).is_none());
    }
}
