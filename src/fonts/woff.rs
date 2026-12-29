//! Unpacks WOFF and WOFF2 files into font tables. The input is untrusted.

use std::io::Read;

use super::{Reader, Result, Table};

const BAD: &str = "bad packed font";

/// The tables of a WOFF file, each packed by zlib.
pub(super) fn woff(data: &[u8], limit: usize) -> Result<Vec<Table>> {
    let mut reader = Reader::new(data);
    reader.skip(12)?;
    let count = reader.u16()?;
    reader.skip(44 - 14)?;
    let (mut tables, mut total) = (Vec::new(), 0usize);
    for _ in 0..count {
        let tag = reader.tag()?;
        let (offset, packed, size) = (reader.u32()? as usize, reader.u32()? as usize, reader.u32()? as usize);
        reader.skip(4)?;
        total = total.saturating_add(size);
        if total > limit {
            return Err("the font is larger than allowed");
        }
        let packed = data.get(offset..).and_then(|rest| rest.get(..packed)).ok_or(BAD)?;
        let bytes = if packed.len() >= size {
            packed[..size].to_vec()
        } else {
            let mut out = Vec::new();
            flate2::read::ZlibDecoder::new(packed).take(size as u64 + 1).read_to_end(&mut out).map_err(|_| BAD)?;
            if out.len() != size {
                return Err(BAD);
            }
            out
        };
        tables.push((tag, bytes));
    }
    Ok(tables)
}

/// The tables a WOFF2 file names by number.
const TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm", b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT",
    b"EBLC", b"gasp", b"hdmx", b"kern", b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC", b"JSTF", b"MATH",
    b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar", b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar",
    b"gvar", b"hsty", b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat", b"Gloc", b"Feat", b"Sill",
];

/// The tables of a WOFF2 file, packed together by brotli, with the outlines rearranged.
pub(super) fn woff2(data: &[u8], limit: usize) -> Result<Vec<Table>> {
    let mut reader = Reader::new(data);
    reader.skip(4)?;
    if &reader.tag()? == b"ttcf" {
        return Err("font collections are not used");
    }
    reader.skip(4)?;
    let count = reader.u16()?;
    reader.skip(6)?;
    let packed = reader.u32()? as usize;
    reader.skip(48 - 24)?;

    // Each table: its tag, whether it is rearranged, and its size in the stream.
    let mut entries = Vec::new();
    let mut total = 0usize;
    for _ in 0..count {
        let flags = reader.u8()?;
        let tag = match TAGS.get((flags & 63) as usize) {
            Some(tag) => **tag,
            None => reader.tag()?,
        };
        let version = flags >> 6;
        let changed = if matches!(&tag, b"glyf" | b"loca") { version == 0 } else { version != 0 };
        let mut size = reader.base128()? as usize;
        if changed {
            if !matches!((&tag, version), (b"glyf" | b"loca", _) | (b"hmtx", 1)) {
                return Err(BAD);
            }
            size = reader.base128()? as usize;
        }
        total = total.saturating_add(size);
        entries.push((tag, changed, size));
    }
    if total > limit {
        return Err("the font is larger than allowed");
    }
    let stream = crate::brotli::decode(reader.bytes(packed)?, total)?;
    let mut stream = Reader::new(&stream);
    let mut tables = Vec::new();
    let (mut outlines, mut metrics) = (None, None);
    for (tag, changed, size) in entries {
        let bytes = stream.bytes(size)?;
        match &tag {
            b"glyf" if changed => outlines = Some(outlines_of(bytes, limit)?),
            // It comes with the outlines.
            b"loca" if changed => {}
            b"hmtx" if changed => metrics = Some(bytes),
            _ => tables.push((tag, bytes.to_vec())),
        }
    }
    if let Some(bytes) = metrics {
        let outlines = outlines.as_ref().ok_or(BAD)?;
        let long = tables.iter().find(|(tag, _)| tag == b"hhea").and_then(|(_, hhea)| hhea.get(34..36)).ok_or(BAD)?;
        tables.push((*b"hmtx", metrics_of(bytes, &outlines.lefts, u16::from_be_bytes([long[0], long[1]]) as usize)?));
    }
    if let Some(outlines) = outlines {
        let head = tables.iter_mut().find(|(tag, _)| tag == b"head").ok_or(BAD)?;
        // The offsets are written long.
        head.1.get_mut(50..52).ok_or(BAD)?.copy_from_slice(&[0, 1]);
        tables.push((*b"glyf", outlines.glyf));
        tables.push((*b"loca", outlines.loca));
    }
    Ok(tables)
}

struct Outlines {
    glyf: Vec<u8>,
    loca: Vec<u8>,
    /// The leftmost point of each glyph.
    lefts: Vec<i16>,
}

fn outlines_of(data: &[u8], limit: usize) -> Result<Outlines> {
    let mut reader = Reader::new(data);
    reader.skip(2)?;
    let options = reader.u16()?;
    let count = reader.u16()? as usize;
    reader.skip(2)?;
    let mut sizes = [0usize; 7];
    for size in &mut sizes {
        *size = reader.u32()? as usize;
    }
    let mut streams = Vec::with_capacity(7);
    for size in sizes {
        streams.push(Reader::new(reader.bytes(size)?));
    }
    let [mut contours, mut points, mut flags, mut coordinates, mut composites, mut boxes, mut programs]: [Reader; 7] = streams.try_into().map_err(|_| BAD)?;
    let has_box = boxes.bytes(count.div_ceil(32) * 4)?;
    let overlaps = if options & 1 != 0 { Some(reader.bytes(count.div_ceil(8))?) } else { None };
    let bit = |bits: &[u8], i: usize| bits[i / 8] & (0x80 >> (i % 8)) != 0;

    let mut glyf = Vec::new();
    let mut loca = Vec::with_capacity((count + 1) * 4);
    let mut lefts = Vec::with_capacity(count);
    let mut ends = Vec::new();
    let mut shape: Vec<(bool, i32, i32)> = Vec::new();
    for glyph in 0..count {
        loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
        let contour_count = contours.i16()?;
        let given = if bit(has_box, glyph) { Some(boxes.bytes(8)?) } else { None };
        if contour_count == 0 {
            if given.is_some() {
                return Err(BAD);
            }
            lefts.push(0);
            continue;
        }
        glyf.extend_from_slice(&contour_count.to_be_bytes());
        if contour_count < 0 {
            let bounds = given.ok_or(BAD)?;
            glyf.extend_from_slice(bounds);
            lefts.push(i16::from_be_bytes([bounds[0], bounds[1]]));
            let start = composites.at;
            let has_program = skip_composite(&mut composites)?;
            glyf.extend_from_slice(&composites.data[start..composites.at]);
            if has_program {
                let size = coordinates.short()?;
                glyf.extend_from_slice(&size.to_be_bytes());
                glyf.extend_from_slice(programs.bytes(size as usize)?);
            }
        } else {
            ends.clear();
            shape.clear();
            let mut total = 0usize;
            for _ in 0..contour_count {
                total += points.short()? as usize;
                // A contour without points has no last point to name.
                ends.push(u16::try_from(total.checked_sub(1).ok_or(BAD)?).map_err(|_| BAD)?);
            }
            let (mut x, mut y) = (0i32, 0i32);
            for _ in 0..total {
                let flag = flags.u8()?;
                let (dx, dy) = step(flag & 0x7f, &mut coordinates)?;
                x += dx;
                y += dy;
                if i16::try_from(x).is_err() || i16::try_from(y).is_err() {
                    return Err(BAD);
                }
                shape.push((flag & 0x80 == 0, x, y));
            }
            match given {
                Some(bounds) => {
                    glyf.extend_from_slice(bounds);
                    lefts.push(i16::from_be_bytes([bounds[0], bounds[1]]));
                }
                None => {
                    let range = |of: fn(&(bool, i32, i32)) -> i32| (shape.iter().map(of).min().unwrap_or(0) as i16, shape.iter().map(of).max().unwrap_or(0) as i16);
                    let ((left, right), (bottom, top)) = (range(|p| p.1), range(|p| p.2));
                    for value in [left, bottom, right, top] {
                        glyf.extend_from_slice(&value.to_be_bytes());
                    }
                    lefts.push(left);
                }
            }
            for end in &ends {
                glyf.extend_from_slice(&end.to_be_bytes());
            }
            let size = coordinates.short()?;
            glyf.extend_from_slice(&size.to_be_bytes());
            glyf.extend_from_slice(programs.bytes(size as usize)?);
            write_points(&shape, overlaps.is_some_and(|bits| bit(bits, glyph)), &mut glyf);
        }
        while glyf.len() % 4 != 0 {
            glyf.push(0);
        }
        if glyf.len() > limit {
            return Err("the font is larger than allowed");
        }
    }
    loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
    Ok(Outlines { glyf, loca, lefts })
}

/// Reads past the parts of a composite glyph. Whether instructions follow.
fn skip_composite(reader: &mut Reader) -> Result<bool> {
    let mut has_program = false;
    loop {
        let flags = reader.u16()?;
        has_program |= flags & 0x100 != 0;
        let mut size = if flags & 1 != 0 { 6 } else { 4 };
        size += match flags {
            _ if flags & 0x08 != 0 => 2,
            _ if flags & 0x40 != 0 => 4,
            _ if flags & 0x80 != 0 => 8,
            _ => 0,
        };
        reader.skip(size)?;
        if flags & 0x20 == 0 {
            return Ok(has_program);
        }
    }
}

/// How far the next point is from the last.
fn step(flag: u8, data: &mut Reader) -> Result<(i32, i32)> {
    let signed = |flag: i32, value: i32| if flag & 1 != 0 { value } else { -value };
    let flag = i32::from(flag);
    let mut next = || data.u8().map(i32::from);
    Ok(match flag {
        0..=9 => (0, signed(flag, ((flag & 14) << 7) + next()?)),
        10..=19 => (signed(flag, (((flag - 10) & 14) << 7) + next()?), 0),
        20..=83 => {
            let (high, low) = (flag - 20, next()?);
            (signed(flag, 1 + (high & 0x30) + (low >> 4)), signed(flag >> 1, 1 + ((high & 0x0c) << 2) + (low & 0x0f)))
        }
        84..=119 => {
            let high = flag - 84;
            (signed(flag, 1 + ((high / 12) << 8) + next()?), signed(flag >> 1, 1 + (((high % 12) >> 2) << 8) + next()?))
        }
        120..=123 => {
            let (a, b, c) = (next()?, next()?, next()?);
            (signed(flag, (a << 4) + (b >> 4)), signed(flag >> 1, ((b & 0x0f) << 8) + c))
        }
        _ => {
            let (a, b, c, d) = (next()?, next()?, next()?, next()?);
            (signed(flag, (a << 8) + b), signed(flag >> 1, (c << 8) + d))
        }
    })
}

/// Writes points as the glyph table keeps them: flags, then x steps, then y steps.
fn write_points(shape: &[(bool, i32, i32)], overlaps: bool, out: &mut Vec<u8>) {
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    let (mut last_x, mut last_y) = (0, 0);
    for (i, &(on, x, y)) in shape.iter().enumerate() {
        let mut flag = u8::from(on) | if overlaps && i == 0 { 0x40 } else { 0 };
        for (delta, short, same, steps) in [(x - last_x, 0x02, 0x10, &mut xs), (y - last_y, 0x04, 0x20, &mut ys)] {
            match delta {
                0 => flag |= same,
                -255..=255 => {
                    flag |= short | if delta > 0 { same } else { 0 };
                    steps.push(delta.unsigned_abs() as u8);
                }
                _ => steps.extend_from_slice(&(delta as i16).to_be_bytes()),
            }
        }
        out.push(flag);
        (last_x, last_y) = (x, y);
    }
    out.extend_from_slice(&xs);
    out.extend_from_slice(&ys);
}

/// The widths and left edges, where the left edges may be those of the outlines.
fn metrics_of(data: &[u8], lefts: &[i16], long: usize) -> Result<Vec<u8>> {
    let mut reader = Reader::new(data);
    let flags = reader.u8()?;
    if long == 0 || long > lefts.len() || flags & 3 == 0 || flags & !3 != 0 {
        return Err(BAD);
    }
    let widths = reader.bytes(long * 2)?;
    let mut left = |at: usize, implied: bool| if implied { Ok(lefts[at]) } else { reader.i16() };
    let edges = (0..lefts.len()).map(|at| left(at, flags & if at < long { 1 } else { 2 } != 0)).collect::<Result<Vec<_>>>()?;
    let mut out = Vec::with_capacity(long * 4 + (lefts.len() - long) * 2);
    for (at, edge) in edges.iter().enumerate() {
        if let Some(width) = widths.get(at * 2..at * 2 + 2) {
            out.extend_from_slice(width);
        }
        out.extend_from_slice(&edge.to_be_bytes());
    }
    Ok(out)
}
