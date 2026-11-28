//! DDS output (DX10 header) with every mip level and array layer.
//!
//! Block-compressed (BC1-BC7, including BC6H HDR) and plain formats are
//! written as stored, only de-swizzled, so nothing is lost. ASTC and the
//! packed 16-bit formats have no DXGI equivalent that tools read, so they
//! are decoded to RGBA8 (the BNTX channel mapping applied); stored data
//! keeps its channels as they are, the mapping is not representable in DDS.

use crate::error::{Error, Result};
use crate::tex::{Kind, Texture};

/// DXGI format for data written as stored, or `None` to decode to RGBA8.
fn dxgi(t: &Texture) -> Option<u32> {
    let f = t.format()?;
    let srgb = f.name.ends_with("_sRGB");
    let signed = f.name.ends_with('S') && !srgb;
    Some(match f.kind {
        Kind::Bc1 => {
            if srgb {
                72
            } else {
                71
            }
        }
        Kind::Bc2 => {
            if srgb {
                75
            } else {
                74
            }
        }
        Kind::Bc3 => {
            if srgb {
                78
            } else {
                77
            }
        }
        Kind::Bc4 => {
            if signed {
                81
            } else {
                80
            }
        }
        Kind::Bc5 => {
            if signed {
                84
            } else {
                83
            }
        }
        Kind::Bc6Unsigned => 95,
        Kind::Bc6Signed => 96,
        Kind::Bc7 => {
            if srgb {
                99
            } else {
                98
            }
        }
        Kind::Rgba8 => {
            if srgb {
                29
            } else {
                28
            }
        }
        Kind::Bgra8 => {
            if srgb {
                91
            } else {
                87
            }
        }
        Kind::R8 => 61,
        Kind::Rg8 => 49,
        Kind::R16 => 56,
        Kind::R16Uint => 57,
        Kind::R11G11B10F => 26,
        Kind::Rgba16F => 10,
        Kind::Rg16 => 35,
        _ => return None,
    })
}

fn put(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// The texture as a DDS file. 3D textures are not supported.
pub fn to_dds(t: &Texture) -> Result<Vec<u8>> {
    if t.dimension == 3 {
        return Err(Error::Unsupported("3D texture to DDS".into()));
    }
    let fmt = t
        .format()
        .ok_or_else(|| Error::Unsupported(t.format_name()))?;
    let passthrough = dxgi(t);
    let srgb = fmt.name.ends_with("_sRGB");
    let format = passthrough.unwrap_or(if srgb { 29 } else { 28 });
    let mips = u32::from(t.mips.max(1));
    let layers = t.layers();
    let cube = t.is_cube();

    // Payload: each layer with all its mips.
    let mut body = Vec::new();
    for layer in 0..layers {
        for mip in 0..mips {
            if passthrough.is_some() {
                body.extend_from_slice(&t.surface(mip, layer)?);
            } else {
                body.extend_from_slice(&t.rgba(mip, layer)?);
            }
        }
    }

    let (bw, bh, bytes) = if passthrough.is_some() {
        (fmt.block_w, fmt.block_h, fmt.bytes)
    } else {
        (1, 1, 4)
    };
    let top = (t.width as usize).div_ceil(bw) * (t.height as usize).div_ceil(bh) * bytes;

    let mut out = Vec::with_capacity(148 + body.len());
    out.extend_from_slice(b"DDS ");
    put(&mut out, 124);
    // CAPS | HEIGHT | WIDTH | PIXELFORMAT | MIPMAPCOUNT | LINEARSIZE
    put(&mut out, 0x1 | 0x2 | 0x4 | 0x1000 | 0x2_0000 | 0x8_0000);
    put(&mut out, t.height);
    put(&mut out, t.width);
    put(&mut out, top as u32);
    put(&mut out, 0); // depth
    put(&mut out, mips);
    out.resize(out.len() + 44, 0);
    // Pixel format: FOURCC "DX10".
    put(&mut out, 32);
    put(&mut out, 0x4);
    out.extend_from_slice(b"DX10");
    out.resize(out.len() + 20, 0);
    // TEXTURE | MIPMAP | COMPLEX
    let complex = mips > 1 || layers > 1;
    put(
        &mut out,
        0x1000 | if mips > 1 { 0x40_0000 } else { 0 } | if complex { 0x8 } else { 0 },
    );
    put(&mut out, if cube { 0xFE00 } else { 0 });
    out.resize(out.len() + 12, 0);
    // DX10 header.
    put(&mut out, format);
    put(&mut out, 3); // TEXTURE2D
    put(&mut out, if cube { 0x4 } else { 0 });
    put(&mut out, if cube { layers / 6 } else { layers });
    put(&mut out, 0);
    debug_assert_eq!(out.len(), 148);
    out.extend_from_slice(&body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tex::GobLayout;

    fn texture(
        format_value: u32,
        w: u32,
        h: u32,
        mips: u16,
        layers: u32,
        data: Vec<u8>,
    ) -> Texture {
        Texture {
            name: "t".into(),
            format_value,
            width: w,
            height: h,
            tile_mode: 1,
            block_height_log2: 0,
            gob_layout: GobLayout::Tegra,
            mips,
            dimension: 2,
            view: if layers > 1 { 5 } else { 1 },
            array_len: layers,
            channels: [2, 3, 4, 5],
            mip_offsets: vec![0],
            data,
        }
    }

    #[test]
    fn writes_bc1_as_stored() {
        // 8x8 BC1, pitch linear: 2 block rows of 16 bytes, padded to 32.
        let mut data = vec![0u8; 64];
        data[..16].copy_from_slice(&[1; 16]);
        data[32..48].copy_from_slice(&[2; 16]);
        let d = to_dds(&texture(0x1A01, 8, 8, 1, 1, data)).unwrap();
        assert_eq!(&d[..4], b"DDS ");
        assert_eq!(&d[84..88], b"DX10");
        assert_eq!(u32::from_le_bytes(d[128..132].try_into().unwrap()), 71);
        assert_eq!(d.len(), 148 + 32);
        assert_eq!(&d[148..164], &[1; 16]);
        assert_eq!(&d[164..180], &[2; 16]);
    }

    #[test]
    fn decodes_astc_to_rgba8() {
        let t = texture(0x2D06, 4, 4, 1, 1, vec![0u8; 32]);
        let d = to_dds(&t).unwrap();
        assert_eq!(u32::from_le_bytes(d[128..132].try_into().unwrap()), 29);
        assert_eq!(d.len(), 148 + 4 * 4 * 4);
    }
}
