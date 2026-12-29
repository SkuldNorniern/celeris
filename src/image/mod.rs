//! Image formats: intrinsic sizes from the file header. Celeris does not
//! decode pixels; the embedder that paints gets the encoded bytes.

/// The image's size in pixels, from its header.
pub fn probe(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 24 {
        return Some((be32(&bytes[16..]), be32(&bytes[20..])));
    }
    if bytes.starts_with(b"GIF8") && bytes.len() >= 10 {
        return Some((le16(&bytes[6..]) as u32, le16(&bytes[8..]) as u32));
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        return jpeg_size(bytes);
    }
    if bytes.starts_with(b"RIFF") && bytes.len() >= 30 && &bytes[8..12] == b"WEBP" {
        return match &bytes[12..16] {
            b"VP8 " => Some(((le16(&bytes[26..]) & 0x3FFF) as u32, (le16(&bytes[28..]) & 0x3FFF) as u32)),
            b"VP8L" if bytes.len() >= 25 => {
                let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
            }
            b"VP8X" => Some((le24(&bytes[24..]) + 1, le24(&bytes[27..]) + 1)),
            _ => None,
        };
    }
    if bytes.starts_with(b"BM") && bytes.len() >= 26 {
        return Some((u32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]), i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs()));
    }
    svg_size(bytes)
}

/// Size from a JPEG's start-of-frame marker.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    while at + 9 < bytes.len() {
        if bytes[at] != 0xFF {
            return None;
        }
        let marker = bytes[at + 1];
        if marker == 0xFF {
            at += 1;
            continue;
        }
        let length = u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
        let is_frame = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_frame {
            let height = u16::from_be_bytes([bytes[at + 5], bytes[at + 6]]) as u32;
            let width = u16::from_be_bytes([bytes[at + 7], bytes[at + 8]]) as u32;
            return Some((width, height));
        }
        at += 2 + length;
    }
    None
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

fn le24(b: &[u8]) -> u32 {
    b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16
}

/// `width`/`height` or the `viewBox` of an SVG document.
fn svg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let head = std::str::from_utf8(&bytes[..bytes.len().min(4096)]).ok()?;
    let start = head.find("<svg")?;
    let tag = &head[start..head[start..].find('>').map(|e| start + e)?];
    let attr = |name: &str| -> Option<f32> {
        let at = tag.find(&format!(" {name}="))? + name.len() + 2;
        let quote = tag[at..].chars().next()?;
        let rest = &tag[at + 1..];
        let value = &rest[..rest.find(quote)?];
        value.trim().trim_end_matches("px").parse().ok()
    };
    let view_box = tag.find("viewBox=").and_then(|at| {
        let rest = &tag[at + 9..];
        let value = &rest[..rest.find(['"', '\''])?];
        let n: Vec<f32> = value.split([' ', ',']).filter_map(|p| p.parse().ok()).collect();
        (n.len() == 4).then(|| (n[2], n[3]))
    });
    match (attr("width"), attr("height"), view_box) {
        (Some(w), Some(h), _) => Some((w as u32, h as u32)),
        (Some(w), None, Some((vw, vh))) if vw > 0.0 => Some((w as u32, (w * vh / vw) as u32)),
        (None, Some(h), Some((vw, vh))) if vh > 0.0 => Some(((h * vw / vh) as u32, h as u32)),
        (None, None, Some((vw, vh))) => Some((vw as u32, vh as u32)),
        // Without any size it is as large as a frame.
        _ => Some((300, 150)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_come_from_headers() {
        assert_eq!(probe(b"GIF89a\x0a\x00\x05\x00rest"), Some((10, 5)));
        assert_eq!(probe(b"<svg xmlns='x' viewBox='0 0 24 12'></svg>"), Some((24, 12)));
        assert_eq!(probe(b"<svg width=\"30\" viewBox=\"0 0 24 12\"></svg>"), Some((30, 15)));
        assert_eq!(probe(b"<svg xmlns='x'><symbol/></svg>"), Some((300, 150)));
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x20, 0x00, 0x40, 0x01, 0x01, 0x11, 0x00];
        assert_eq!(probe(&jpeg), Some((64, 32)));
    }
}
