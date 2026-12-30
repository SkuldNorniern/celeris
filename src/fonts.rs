//! Web fonts: unpacking the files, giving each a name of its own, and which characters it draws.
//!
//! Embedders draw text themselves. They get each font through
//! [`TextMeasure::add_font`](crate::rendering::TextMeasure::add_font) under a name no page can
//! choose, and [`pieces`] tells them which part of a text to draw in which font.

mod faces;
mod sfnt;
mod woff;

pub(crate) use faces::{FontFaceRule, FontLoads, PageFonts, family_list, note, resolve, with_fonts};

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use crate::rendering::TextMeasure;

type Result<T> = std::result::Result<T, &'static str>;
type Table = ([u8; 4], Vec<u8>);

/// The largest font used, unpacked.
const MAX_FONT_BYTES: usize = 32 * 1024 * 1024;
/// The most that the pages open at one time get.
const MAX_ALL_FONTS_BYTES: usize = 128 * 1024 * 1024;
/// Fonts of closed pages kept for the next ones: the pages of a site share theirs.
const MAX_IDLE_FONTS_BYTES: usize = 24 * 1024 * 1024;

/// Reads big-endian values, never past the end.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    fn bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let bytes = self.data.get(self.at..).and_then(|rest| rest.get(..count)).ok_or("the font is cut off")?;
        self.at += count;
        Ok(bytes)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.bytes(N)?.try_into().expect("as many as asked for"))
    }

    fn skip(&mut self, count: usize) -> Result<()> {
        self.bytes(count).map(|_| ())
    }

    fn tag(&mut self) -> Result<[u8; 4]> {
        self.array()
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_be_bytes)
    }

    fn i16(&mut self) -> Result<i16> {
        self.array().map(i16::from_be_bytes)
    }

    fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_be_bytes)
    }

    /// WOFF2's `255UInt16`.
    fn short(&mut self) -> Result<u16> {
        Ok(match self.u8()? {
            253 => self.u16()?,
            254 => u16::from(self.u8()?) + 506,
            255 => u16::from(self.u8()?) + 253,
            value => u16::from(value),
        })
    }

    /// WOFF2's `UIntBase128`.
    fn base128(&mut self) -> Result<u32> {
        let mut value = 0u32;
        for i in 0..5 {
            let byte = self.u8()?;
            if (i == 0 && byte == 0x80) || value >> 25 != 0 {
                break;
            }
            value = value << 7 | u32::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("bad size in a packed font")
    }
}

/// Every name we give starts with this. Letters and digits only: some systems drop the rest.
const PREFIX: &str = "celerisweb";

/// A font a page brought, as the embedder has it.
#[derive(Debug)]
pub(crate) struct WebFont {
    pub(crate) name: String,
    /// The characters it draws, as ranges in order.
    covers: Vec<(u32, u32)>,
    size: usize,
    /// Its place among all fonts added.
    turn: u64,
}

impl WebFont {
    fn covers(&self, c: char) -> bool {
        let code = c as u32;
        let after = self.covers.partition_point(|&(first, _)| first <= code);
        after > 0 && self.covers[after - 1].1 >= code
    }
}

/// All fonts of the process by name. A name stands for the font's contents, so pages share them.
static FONTS: LazyLock<RwLock<HashMap<String, Arc<WebFont>>>> = LazyLock::new(RwLock::default);

fn find(name: &str) -> Option<Arc<WebFont>> {
    FONTS.read().unwrap_or_else(PoisonError::into_inner).get(name).cloned()
}

/// Takes the oldest fonts that no page has out of `fonts`, until `size` more bytes fit.
fn drop_idle(fonts: &mut HashMap<String, Arc<WebFont>>, size: usize) -> Vec<String> {
    let mut idle: Vec<(u64, usize, String)> = fonts.values().filter(|font| Arc::strong_count(font) == 1).map(|font| (font.turn, font.size, font.name.clone())).collect();
    idle.sort_unstable();
    let mut unused: usize = idle.iter().map(|font| font.1).sum();
    let mut all: usize = fonts.values().map(|font| font.size).sum();
    let mut gone = Vec::new();
    for (_, bytes, name) in idle {
        if unused <= MAX_IDLE_FONTS_BYTES && all + size <= MAX_ALL_FONTS_BYTES {
            break;
        }
        unused -= bytes;
        all -= bytes;
        fonts.remove(&name);
        gone.push(name);
    }
    gone
}

/// How a page's rule describes a font file.
#[derive(Clone, Debug, PartialEq, Hash)]
pub(crate) struct Look {
    pub weight: u16,
    pub italic: bool,
    /// The characters to use it for; none means all.
    pub ranges: Vec<(u32, u32)>,
}

/// Unpacks a font file and hands it to the embedder, unless it has it.
pub(crate) fn add(data: &[u8], look: &Look, measure: &dyn TextMeasure) -> Result<Arc<WebFont>> {
    let mut hasher = std::hash::DefaultHasher::new();
    (data, look).hash(&mut hasher);
    let name = format!("{PREFIX}{:016x}", hasher.finish());
    if let Some(font) = find(&name) {
        return Ok(font);
    }
    let tables = match data.get(..4) {
        Some(b"wOFF") => woff::woff(data, MAX_FONT_BYTES)?,
        Some(b"wOF2") => woff::woff2(data, MAX_FONT_BYTES)?,
        _ if data.len() <= MAX_FONT_BYTES => sfnt::tables(data)?,
        _ => return Err("the font is larger than allowed"),
    };
    let mut characters = sfnt::characters(&tables)?;
    if !look.ranges.is_empty() {
        characters.retain(|&(code, _)| look.ranges.iter().any(|&(first, last)| (first..=last).contains(&code)));
    }
    let mut covers: Vec<(u32, u32)> = Vec::new();
    for &(code, _) in &characters {
        match covers.last_mut() {
            Some((_, last)) if *last + 1 == code => *last = code,
            _ => covers.push((code, code)),
        }
    }
    let own: Vec<u32> = characters.iter().map(|&(code, _)| code).collect();
    for (code, _) in &mut characters {
        let moved = moved(*code);
        if own.binary_search(&moved).is_err() {
            *code = moved;
        }
    }
    characters.sort_by_key(|&(code, _)| code);
    characters.dedup_by_key(|entry| entry.0);
    let bytes = sfnt::write(tables, &characters, &sfnt::Dress { name: &name, weight: look.weight, italic: look.italic })?;

    let mut fonts = FONTS.write().unwrap_or_else(PoisonError::into_inner);
    if let Some(font) = fonts.get(&name) {
        return Ok(Arc::clone(font));
    }
    let size = bytes.len();
    for old in drop_idle(&mut fonts, size) {
        measure.remove_font(&old);
    }
    if fonts.values().map(|font| font.size).sum::<usize>() + size > MAX_ALL_FONTS_BYTES {
        return Err("too many web fonts are in use");
    }
    if !measure.add_font(&name, bytes) {
        return Err("the embedder does not take the font");
    }
    let turn = fonts.values().map(|font| font.turn + 1).max().unwrap_or(0);
    let font = Arc::new(WebFont { name: name.clone(), covers, size, turn });
    fonts.insert(name, Arc::clone(&font));
    Ok(font)
}

/// Where a web font keeps a character. Embedders fall back to any font they hold for a character
/// the asked one lacks, their own windows' text included. A page's font must not draw that, so the
/// characters such text may lack (Korean, Chinese, Japanese, symbols, emoji) are kept in the
/// private planes. Letters that join or change by their neighbours stay where shaping finds them.
fn moved(code: u32) -> u32 {
    match code {
        0x1100..=0x11ff | 0x2190..=0x2bff | 0x2e80..=0xd7ff | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xffef | 0x1f000..=0x1ffff => 0xf_0000 + code,
        _ => code,
    }
}

/// A part of a text, to draw in one font.
#[derive(Debug, PartialEq)]
pub struct Piece<'a> {
    /// The family name of the web font, or `None` for the first other family the embedder has.
    pub font: Option<&'a str>,
    /// What to draw: for a web font, not always the characters themselves.
    pub text: Cow<'a, str>,
}

/// Whether any of the families is a web font, so [`pieces`] has something to say.
pub fn has_web_font(families: &[String]) -> bool {
    families.iter().any(|family| family.starts_with(PREFIX))
}

/// The first web font of the families, whose lines the text sits on, if it comes before every
/// family the embedder has.
pub fn first_font(families: &[String], has: impl Fn(&str) -> bool) -> Option<&str> {
    families.iter().map(String::as_str).find(|family| find(family).is_some() || has(family)).filter(|family| family.starts_with(PREFIX))
}

/// Splits a text by the web fonts that draw it. `has` says which other families the embedder has.
pub fn pieces<'a>(text: &'a str, families: &'a [String], has: impl Fn(&str) -> bool) -> Vec<Piece<'a>> {
    enum Family<'a> {
        Web(&'a str, Arc<WebFont>),
        Other,
    }
    let known: Vec<Family> = families
        .iter()
        .filter_map(|family| match find(family) {
            Some(font) => Some(Family::Web(family, font)),
            None => has(family).then_some(Family::Other),
        })
        .collect();
    let choose = |c: char| {
        for family in &known {
            match family {
                Family::Web(name, font) if font.covers(c) => return Some(*name),
                // Any other font has the common letters. What it may lack, a later web font may have.
                Family::Other if (c as u32) < 0x0590 => return None,
                _ => {}
            }
        }
        None
    };
    // A mark or joiner stays with the character it follows.
    let follows = |c: char| matches!(c, '\u{300}'..='\u{36f}' | '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}');
    let mut out: Vec<Piece<'a>> = Vec::new();
    let (mut start, mut current) = (0, None);
    let mut push = |start: usize, end: usize, font: Option<&'a str>| {
        let part = &text[start..end];
        let text = if font.is_some() && part.chars().any(|c| moved(c as u32) != c as u32) {
            Cow::Owned(part.chars().map(|c| char::from_u32(moved(c as u32)).unwrap_or(c)).collect())
        } else {
            Cow::Borrowed(part)
        };
        out.push(Piece { font, text });
    };
    for (at, c) in text.char_indices() {
        if at == 0 {
            current = choose(c);
        } else if !follows(c) {
            let font = choose(c);
            if font != current {
                push(start, at, current);
                (start, current) = (at, font);
            }
        }
    }
    push(start, text.len(), current);
    out
}

#[cfg(test)]
mod tests;
