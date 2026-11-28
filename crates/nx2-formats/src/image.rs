//! PNG and OpenEXR output.

use crate::error::{Error, Result};

/// Encodes RGBA8 pixels as PNG. `Fast` deflate keeps it lossless while
/// taking a fraction of the time of the default level; the files are
/// typically 10-20 % larger.
pub fn png_rgba(width: usize, height: usize, rgba: &[u8], best: bool) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, width as u32, height as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    if best {
        enc.set_compression(png::Compression::Best);
    } else {
        enc.set_compression(png::Compression::Fast);
        enc.set_filter(png::FilterType::Sub);
    }
    let mut w = enc
        .write_header()
        .map_err(|e| Error::Invalid(e.to_string()))?;
    w.write_image_data(rgba)
        .map_err(|e| Error::Invalid(e.to_string()))?;
    w.finish().map_err(|e| Error::Invalid(e.to_string()))?;
    Ok(out)
}

/// Encodes 16-bit grey pixels as PNG (lossless for R16 textures).
pub fn png_gray16(width: usize, height: usize, px: &[u16]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, width as u32, height as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Sixteen);
    enc.set_compression(png::Compression::Fast);
    let mut w = enc
        .write_header()
        .map_err(|e| Error::Invalid(e.to_string()))?;
    let bytes: Vec<u8> = px.iter().flat_map(|v| v.to_be_bytes()).collect();
    w.write_image_data(&bytes)
        .map_err(|e| Error::Invalid(e.to_string()))?;
    w.finish().map_err(|e| Error::Invalid(e.to_string()))?;
    Ok(out)
}

/// f32 to IEEE half (round to nearest, overflow to infinity).
pub fn to_half(f: f32) -> u16 {
    let b = f.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xFF) as i32;
    let man = b & 0x7F_FFFF;
    if exp == 0xFF {
        return sign | 0x7C00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 31 {
        return sign | 0x7C00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1 << (shift - 1);
        let r = (m + half - 1 + ((m >> shift) & 1)) >> shift;
        return sign | r as u16;
    }
    let r = man + 0xFFF + ((man >> 13) & 1);
    if r & 0x80_0000 != 0 {
        // Mantissa overflowed into the exponent.
        let e = e + 1;
        if e >= 31 {
            return sign | 0x7C00;
        }
        return sign | ((e as u16) << 10);
    }
    sign | ((e as u16) << 10) | (r >> 13) as u16
}

/// Encodes named half-float channels (`width * height` values each, row
/// major) as an uncompressed scanline OpenEXR file. Channel names may
/// carry layers (`gi0.R`); they are sorted as EXR requires.
pub fn exr_half(width: usize, height: usize, channels: &[(String, Vec<f32>)]) -> Result<Vec<u8>> {
    if channels.is_empty() || channels.iter().any(|c| c.1.len() != width * height) {
        return Err(Error::Invalid("EXR channel size mismatch".into()));
    }
    let mut order: Vec<usize> = (0..channels.len()).collect();
    order.sort_by(|&a, &b| channels[a].0.cmp(&channels[b].0));
    let mut h = Vec::new();
    let attr = |h: &mut Vec<u8>, name: &str, kind: &str, value: &[u8]| {
        for s in [name, kind] {
            h.extend_from_slice(s.as_bytes());
            h.push(0);
        }
        h.extend_from_slice(&(value.len() as i32).to_le_bytes());
        h.extend_from_slice(value);
    };
    let mut list = Vec::new();
    for &i in &order {
        list.extend_from_slice(channels[i].0.as_bytes());
        list.push(0);
        list.extend_from_slice(&1i32.to_le_bytes()); // HALF
        list.extend_from_slice(&[0, 0, 0, 0]); // pLinear, reserved
        list.extend_from_slice(&1i32.to_le_bytes());
        list.extend_from_slice(&1i32.to_le_bytes());
    }
    list.push(0);
    let window: Vec<u8> = [0, 0, width as i32 - 1, height as i32 - 1]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    h.extend_from_slice(&[0x76, 0x2F, 0x31, 0x01, 2, 0, 0, 0]);
    attr(&mut h, "channels", "chlist", &list);
    attr(&mut h, "compression", "compression", &[0]);
    attr(&mut h, "dataWindow", "box2i", &window);
    attr(&mut h, "displayWindow", "box2i", &window);
    attr(&mut h, "lineOrder", "lineOrder", &[0]);
    attr(&mut h, "pixelAspectRatio", "float", &1f32.to_le_bytes());
    attr(&mut h, "screenWindowCenter", "v2f", &[0; 8]);
    attr(&mut h, "screenWindowWidth", "float", &1f32.to_le_bytes());
    h.push(0);
    let line = 2 * width * channels.len();
    let table_end = h.len() + 8 * height;
    for y in 0..height {
        h.extend_from_slice(&((table_end + y * (line + 8)) as u64).to_le_bytes());
    }
    for y in 0..height {
        h.extend_from_slice(&(y as i32).to_le_bytes());
        h.extend_from_slice(&(line as i32).to_le_bytes());
        for &i in &order {
            for v in &channels[i].1[y * width..(y + 1) * width] {
                h.extend_from_slice(&to_half(*v).to_le_bytes());
            }
        }
    }
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_round_trips() {
        for v in [0.0f32, 1.0, -2.5, 0.333, 65504.0, 1e-5, 6.1e-5] {
            let back = crate::tex::half(to_half(v));
            assert!((back - v).abs() <= v.abs() * 1e-3 + 1e-7, "{v} -> {back}");
        }
        assert_eq!(to_half(1e6), 0x7C00);
    }

    #[test]
    fn exr_layout() {
        let ch = vec![
            ("G".to_string(), vec![1.0; 6]),
            ("B".to_string(), vec![0.5; 6]),
        ];
        let e = exr_half(3, 2, &ch).unwrap();
        assert_eq!(&e[..4], &[0x76, 0x2F, 0x31, 0x01]);
        // Channels sorted: B before G.
        let s = String::from_utf8_lossy(&e);
        assert!(s.find("B\0").unwrap() < s.find("G\0").unwrap());
        // Header + 2 offsets + 2 lines of (8 + 2 channels * 3 px * 2 bytes).
        let header = e.len() - 2 * 8 - 2 * (8 + 12);
        let first = u64::from_le_bytes(e[header..header + 8].try_into().unwrap()) as usize;
        assert_eq!(first, header + 16);
        assert_eq!(&e[first..first + 4], &0i32.to_le_bytes());
    }
}
