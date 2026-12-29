//! Font files as tables: reading them, checking what a painter relies on, and writing a font under
//! a name of our own with only the characters the page may use it for.

use super::{Reader, Result, Table};

const BAD: &str = "bad font";
/// The tables a painter uses. Others only take room.
const KEPT: [&[u8; 4]; 32] = [
    b"head", b"hhea", b"hmtx", b"maxp", b"OS/2", b"cvt ", b"fpgm", b"prep", b"glyf", b"loca", b"CFF ", b"CFF2", b"VORG", b"GDEF", b"GPOS", b"GSUB", b"kern",
    b"fvar", b"gvar", b"avar", b"HVAR", b"MVAR", b"cvar", b"STAT", b"COLR", b"CPAL", b"CBDT", b"CBLC", b"sbix", b"SVG ", b"vhea", b"vmtx",
];

/// The tables of a plain font file.
pub(super) fn tables(data: &[u8]) -> Result<Vec<Table>> {
    let mut reader = Reader::new(data);
    if !matches!(&reader.tag()?, [0, 1, 0, 0] | b"OTTO" | b"true") {
        return Err("not a font");
    }
    let count = reader.u16()?;
    reader.skip(6)?;
    let mut out = Vec::new();
    let mut total = 0usize;
    for _ in 0..count {
        let tag = reader.tag()?;
        reader.skip(4)?;
        let (offset, size) = (reader.u32()? as usize, reader.u32()? as usize);
        // Tables that overlap must not add up to more than the file.
        total = total.saturating_add(size);
        if total > data.len() {
            return Err(BAD);
        }
        out.push((tag, data.get(offset..).and_then(|rest| rest.get(..size)).ok_or(BAD)?.to_vec()));
    }
    Ok(out)
}

fn table<'a>(tables: &'a [Table], tag: &[u8; 4]) -> Option<&'a [u8]> {
    tables.iter().find(|(own, _)| own == tag).map(|(_, bytes)| bytes.as_slice())
}

/// How a font is to be written.
pub(super) struct Dress<'a> {
    pub name: &'a str,
    pub weight: u16,
    pub italic: bool,
}

/// Which characters the tables have a glyph for, in order.
pub(super) fn characters(tables: &[Table]) -> Result<Vec<(u32, u16)>> {
    let glyphs = glyph_count(tables)?;
    let cmap = table(tables, b"cmap").ok_or(BAD)?;
    let mut reader = Reader::new(cmap);
    reader.skip(2)?;
    let count = reader.u16()?;
    let mut best: Option<(u32, usize, bool)> = None;
    for _ in 0..count {
        let (platform, encoding, offset) = (reader.u16()?, reader.u16()?, reader.u32()? as usize);
        let rank = match (platform, encoding) {
            (3, 10) => 6,
            (0, 4 | 6) => 5,
            (3, 1) => 4,
            (0, 0..=3) => 3,
            (3, 0) => 2,
            (1, 0) => 1,
            _ => continue,
        };
        if best.is_none_or(|(known, ..)| rank > known) {
            best = Some((rank, offset, rank == 2));
        }
    }
    let (rank, offset, symbol) = best.ok_or("the font names no characters")?;
    let mut out = subtable(cmap.get(offset..).ok_or(BAD)?)?;
    if symbol {
        // Symbol fonts keep their characters at U+F000, and answer to the plain ones too.
        let plain: Vec<_> = out.iter().filter(|(code, _)| (0xf000..=0xf0ff).contains(code)).map(|&(code, glyph)| (code - 0xf000, glyph)).collect();
        out.extend(plain);
    }
    out.retain(|&(code, glyph)| glyph != 0 && glyph < glyphs && char::from_u32(code).is_some() && (rank > 1 || code < 128));
    out.sort_by_key(|&(code, _)| code);
    out.dedup_by_key(|entry| entry.0);
    Ok(out)
}

/// More than any font has.
const MOST_CHARACTERS: usize = 300_000;

fn subtable(data: &[u8]) -> Result<Vec<(u32, u16)>> {
    let mut reader = Reader::new(data);
    let mut out = Vec::new();
    match reader.u16()? {
        0 => {
            reader.skip(4)?;
            out.extend(reader.bytes(256)?.iter().enumerate().map(|(code, &glyph)| (code as u32, u16::from(glyph))));
        }
        4 => {
            reader.skip(4)?;
            let segments = reader.u16()? as usize / 2;
            reader.skip(6)?;
            let mut column = |skip: usize| {
                reader.skip(skip)?;
                (0..segments).map(|_| reader.u16()).collect::<Result<Vec<_>>>()
            };
            let ends = column(0)?;
            let starts = column(2)?;
            let deltas = column(0)?;
            let offsets = column(0)?;
            let after = reader.at;
            for i in 0..segments {
                let (start, end) = (starts[i], ends[i]);
                if start > end {
                    continue;
                }
                for code in start..=end {
                    let glyph = if offsets[i] == 0 {
                        code.wrapping_add(deltas[i])
                    } else {
                        // The offset counts from its own place in the table.
                        let at = after - (segments - i) * 2 + offsets[i] as usize + (code - start) as usize * 2;
                        match data.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]])) {
                            Some(glyph) if glyph != 0 => glyph.wrapping_add(deltas[i]),
                            _ => 0,
                        }
                    };
                    if glyph != 0 && code != 0xffff {
                        out.push((u32::from(code), glyph));
                    }
                }
                if out.len() > MOST_CHARACTERS {
                    return Err(BAD);
                }
            }
        }
        6 => {
            reader.skip(4)?;
            let (first, count) = (u32::from(reader.u16()?), u32::from(reader.u16()?));
            for i in 0..count {
                out.push((first + i, reader.u16()?));
            }
        }
        12 => {
            reader.skip(10)?;
            for _ in 0..reader.u32()? {
                let (first, last, glyph) = (reader.u32()?, reader.u32()?, reader.u32()?);
                if first > last || last > 0x10_ffff {
                    return Err(BAD);
                }
                for (code, glyph) in (first..=last).zip(glyph..=0xffff) {
                    out.push((code, glyph as u16));
                }
                if out.len() > MOST_CHARACTERS {
                    return Err(BAD);
                }
            }
        }
        _ => return Err("the font keeps its characters in an unknown way"),
    }
    Ok(out)
}

fn glyph_count(tables: &[Table]) -> Result<u16> {
    let maxp = table(tables, b"maxp").and_then(|maxp| maxp.get(4..6)).ok_or(BAD)?;
    match u16::from_be_bytes([maxp[0], maxp[1]]) {
        0 => Err(BAD),
        count => Ok(count),
    }
}

/// Whether the font draws a range of weights.
pub(super) fn has_weights(tables: &[Table]) -> bool {
    table(tables, b"fvar").is_some_and(|fvar| fvar.windows(4).any(|tag| tag == b"wght"))
}

/// Writes the font with `characters` only, checking the sizes a painter relies on.
pub(super) fn write(mut tables: Vec<Table>, characters: &[(u32, u16)], dress: &Dress) -> Result<Vec<u8>> {
    let glyphs = glyph_count(&tables)? as usize;
    let long_offsets = match table(&tables, b"head").and_then(|head| head.get(..54)).ok_or(BAD)?[50..52] {
        [0, 0] => false,
        [0, 1] => true,
        _ => return Err(BAD),
    };
    match (table(&tables, b"glyf"), table(&tables, b"loca")) {
        (Some(glyf), Some(loca)) => check_offsets(loca, long_offsets, glyphs, glyf.len())?,
        _ if table(&tables, b"CFF ").or_else(|| table(&tables, b"CFF2")).is_some() => {}
        _ => return Err("the font has no outlines"),
    }
    let long = table(&tables, b"hhea").and_then(|hhea| hhea.get(34..36)).ok_or(BAD)?;
    let long = u16::from_be_bytes([long[0], long[1]]) as usize;
    if long == 0 || long > glyphs {
        return Err(BAD);
    }

    let weights = has_weights(&tables);
    tables.retain(|(tag, _)| KEPT.contains(&tag));
    for (tag, bytes) in &mut tables {
        match &*tag {
            b"hmtx" => {
                let size = long * 4 + (glyphs - long) * 2;
                if bytes.len() < long * 4 {
                    return Err(BAD);
                }
                bytes.resize(size, 0);
            }
            // The page's rule says what weight and style the font is, whatever the font says.
            b"OS/2" if bytes.len() >= 64 => {
                if !weights {
                    bytes[4..6].copy_from_slice(&dress.weight.to_be_bytes());
                }
                bytes[6..8].copy_from_slice(&5u16.to_be_bytes());
                let bold = dress.weight >= 600;
                bytes[63] = bytes[63] & !0x61 | u8::from(dress.italic) | if bold { 0x20 } else { 0 } | if bold || dress.italic { 0 } else { 0x40 };
                bytes[62] &= !0x02;
            }
            b"head" => bytes[45] = u8::from(dress.weight >= 600) | u8::from(dress.italic) << 1,
            _ => {}
        }
    }
    tables.push((*b"cmap", cmap_of(characters)));
    tables.push((*b"name", name_of(dress.name)));
    let mut post = vec![0u8; 32];
    post[1] = 3;
    tables.push((*b"post", post));
    tables.sort_by_key(|(tag, _)| *tag);
    tables.dedup_by_key(|(tag, _)| *tag);

    let count = tables.len() as u16;
    let fits = 1u16 << count.ilog2();
    let mut out = Vec::with_capacity(12 + tables.iter().map(|(_, bytes)| 20 + bytes.len()).sum::<usize>());
    out.extend_from_slice(if table(&tables, b"glyf").is_some() { &[0, 1, 0, 0] } else { b"OTTO" });
    for value in [count, fits * 16, fits.ilog2() as u16, (count - fits) * 16] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    let mut offset = 12 + tables.len() * 16;
    for (tag, bytes) in &tables {
        out.extend_from_slice(tag);
        for value in [checksum(bytes), offset as u32, bytes.len() as u32] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        offset += bytes.len().next_multiple_of(4);
    }
    for (_, bytes) in &tables {
        out.extend_from_slice(bytes);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    Ok(out)
}

/// Every glyph must lie inside the outline table, after the one before it.
fn check_offsets(loca: &[u8], long: bool, glyphs: usize, size: usize) -> Result<()> {
    let width = if long { 4 } else { 2 };
    let mut last = 0;
    for entry in loca.get(..(glyphs + 1) * width).ok_or(BAD)?.chunks_exact(width) {
        let offset = match *entry {
            [a, b, c, d] => u32::from_be_bytes([a, b, c, d]) as usize,
            [a, b] => usize::from(u16::from_be_bytes([a, b])) * 2,
            _ => return Err(BAD),
        };
        if offset < last || offset > size {
            return Err(BAD);
        }
        last = offset;
    }
    Ok(())
}

fn checksum(bytes: &[u8]) -> u32 {
    bytes.chunks(4).fold(0u32, |sum, word| {
        let mut padded = [0u8; 4];
        padded[..word.len()].copy_from_slice(word);
        sum.wrapping_add(u32::from_be_bytes(padded))
    })
}

fn cmap_of(characters: &[(u32, u16)]) -> Vec<u8> {
    let mut groups: Vec<[u32; 3]> = Vec::new();
    for &(code, glyph) in characters {
        match groups.last_mut() {
            Some([first, last, start]) if *last + 1 == code && *start + (code - *first) == u32::from(glyph) => *last = code,
            _ => groups.push([code, code, u32::from(glyph)]),
        }
    }
    let mut out = Vec::new();
    for value in [0u16, 1, 3, 10, 0, 12, 12, 0] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    for value in [16 + groups.len() as u32 * 12, 0, groups.len() as u32] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend(groups.iter().flatten().flat_map(|value| value.to_be_bytes()));
    out
}

/// Family, style, full and PostScript name.
fn name_of(name: &str) -> Vec<u8> {
    let encoded = |text: &str| text.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    let (name, style) = (encoded(name), encoded("Regular"));
    let records = [(1u16, 0, name.len()), (2, name.len(), style.len()), (4, 0, name.len()), (6, 0, name.len())];
    let mut out = Vec::new();
    for value in [0u16, records.len() as u16, 6 + records.len() as u16 * 12] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    for (id, offset, size) in records {
        for value in [3u16, 1, 0x409, id, size as u16, offset as u16] {
            out.extend_from_slice(&value.to_be_bytes());
        }
    }
    out.extend_from_slice(&name);
    out.extend_from_slice(&style);
    out
}
