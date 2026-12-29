//! Brotli decoding (RFC 7932), for `Content-Encoding: br` and WOFF2 fonts.
//!
//! The input is untrusted: every read is checked and the output never grows past the caller's limit.

mod transforms;

use transforms::TRANSFORMS;

static DICTIONARY: &[u8; 122_784] = include_bytes!("brotli/dictionary.bin");
/// How many bits number the dictionary words of each length.
const WORD_BITS: [u8; 25] = [0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5];

type Result<T> = std::result::Result<T, &'static str>;

const CUT_OFF: &str = "the brotli data is cut off";
const BAD_CODE: &str = "bad brotli prefix code";
const TOO_LONG: &str = "brotli data runs past its stated length";

/// Decodes a whole brotli stream of at most `limit` bytes.
pub fn decode(data: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut bits = Bits { data, at: 0, held: 0, count: 0 };
    let mut out = Vec::new();
    let window = (1usize << window_bits(&mut bits)?) - 16;
    // The last four distances, newest first.
    let mut recent = [4usize, 11, 15, 16];
    loop {
        let last = bits.flag()?;
        if last && bits.flag()? {
            break;
        }
        let nibbles = match bits.take(2)? {
            3 => 0,
            n => n + 4,
        };
        if nibbles == 0 {
            if bits.flag()? {
                return Err("bad brotli block header");
            }
            let bytes = bits.take(2)?;
            let skip = if bytes == 0 { 0 } else { bits.take(bytes * 8)? as usize + 1 };
            bits.bytes(skip)?;
            if last {
                break;
            }
            continue;
        }
        let length = bits.take(nibbles * 4)? as usize + 1;
        if length > limit - out.len() {
            return Err("the brotli data is larger than allowed");
        }
        if !last && bits.flag()? {
            out.extend_from_slice(bits.bytes(length)?);
            continue;
        }
        let end = out.len() + length;
        block(&mut bits, &mut out, end, window, &mut recent)?;
        if last {
            break;
        }
    }
    Ok(out)
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    held: u64,
    count: u32,
}

impl<'a> Bits<'a> {
    /// Holds at least 56 bits afterwards, or all that are left.
    #[inline(always)]
    fn refill(&mut self) {
        if let Some(next) = self.data.get(self.at..self.at + 8) {
            let next = u64::from_le_bytes(next.try_into().expect("eight bytes"));
            self.held |= next << self.count;
            let taken = (63 - self.count) >> 3;
            self.at += taken as usize;
            self.count += taken * 8;
            // Bits above `count` would be added twice.
            self.held &= u64::MAX >> (64 - self.count);
        } else {
            while self.count <= 56 && self.at < self.data.len() {
                self.held |= u64::from(self.data[self.at]) << self.count;
                self.at += 1;
                self.count += 8;
            }
        }
    }

    /// Takes up to 24 bits.
    #[inline(always)]
    fn take(&mut self, n: u32) -> Result<u32> {
        if self.count < n {
            self.refill();
            if self.count < n {
                return Err(CUT_OFF);
            }
        }
        let value = self.held & ((1 << n) - 1);
        self.held >>= n;
        self.count -= n;
        Ok(value as u32)
    }

    fn flag(&mut self) -> Result<bool> {
        Ok(self.take(1)? == 1)
    }

    /// Takes whole bytes from the next byte boundary on.
    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.take(self.count % 8)? != 0 {
            return Err("bad brotli padding");
        }
        let start = self.at - self.count as usize / 8;
        let end = start.checked_add(n).ok_or(CUT_OFF)?;
        let bytes = self.data.get(start..end).ok_or(CUT_OFF)?;
        self.at = end;
        self.held = 0;
        self.count = 0;
        Ok(bytes)
    }
}

fn window_bits(bits: &mut Bits) -> Result<u32> {
    if !bits.flag()? {
        return Ok(16);
    }
    match bits.take(3)? {
        0 => {}
        n => return Ok(17 + n),
    }
    match bits.take(3)? {
        0 => Ok(17),
        1 => Err("bad brotli window size"),
        n => Ok(8 + n),
    }
}

const FAST_BITS: u32 = 8;
const NOT_FAST: u16 = u16::MAX;

/// A canonical prefix code: a table for codes up to eight bits, a walk for longer ones.
struct Code {
    /// The symbol shifted by four, and its code length.
    fast: [u16; 1 << FAST_BITS],
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Code {
    fn single(symbol: u16) -> Code {
        Code { fast: [symbol << 4; 1 << FAST_BITS], counts: [0; 16], symbols: Vec::new() }
    }

    /// `lengths` must describe a complete code.
    fn new(lengths: &[u8]) -> Code {
        let mut counts = [0u16; 16];
        for &length in lengths {
            counts[length as usize] += 1;
        }
        counts[0] = 0;
        let mut starts = [0u16; 17];
        for length in 1..16 {
            starts[length + 1] = starts[length] + counts[length];
        }
        let mut symbols = vec![0u16; starts[16] as usize];
        for (symbol, &length) in lengths.iter().enumerate() {
            if length > 0 {
                let start = &mut starts[length as usize];
                symbols[*start as usize] = symbol as u16;
                *start += 1;
            }
        }
        let mut fast = [NOT_FAST; 1 << FAST_BITS];
        let (mut code, mut at) = (0u32, 0usize);
        for length in 1..=FAST_BITS {
            for _ in 0..counts[length as usize] {
                let entry = (symbols[at] << 4) | length as u16;
                let mut slot = (code.reverse_bits() >> (32 - length)) as usize;
                while slot < fast.len() {
                    fast[slot] = entry;
                    slot += 1 << length;
                }
                at += 1;
                code += 1;
            }
            code <<= 1;
        }
        Code { fast, counts, symbols }
    }

    fn read(bits: &mut Bits, alphabet: usize) -> Result<Code> {
        let skip = bits.take(2)?;
        if skip == 1 {
            return Code::read_simple(bits, alphabet);
        }
        const ORDER: [usize; 18] = [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let mut outer = [0u8; 18];
        let (mut space, mut used, mut only) = (32i32, 0, 0);
        for &symbol in &ORDER[skip as usize..] {
            let length = match bits.take(2)? {
                0 => 0,
                1 => 4,
                2 => 3,
                _ if !bits.flag()? => 2,
                _ if !bits.flag()? => 1,
                _ => 5,
            };
            outer[symbol] = length;
            if length > 0 {
                space -= 32 >> length;
                used += 1;
                only = symbol;
                if space <= 0 {
                    break;
                }
            }
        }
        let outer = match used {
            1 => Code::single(only as u16),
            _ if space == 0 => Code::new(&outer),
            _ => return Err(BAD_CODE),
        };

        let mut lengths = [0u8; 704];
        let lengths = lengths.get_mut(..alphabet).ok_or(BAD_CODE)?;
        let (mut at, mut space) = (0usize, 32768i32);
        // The length code 16 repeats, and the run being repeated.
        let (mut previous, mut run_of, mut run) = (8u8, 0u8, 0usize);
        while at < alphabet && space > 0 {
            let symbol = outer.next(bits)? as u8;
            if symbol < 16 {
                run = 0;
                lengths[at] = symbol;
                at += 1;
                if symbol > 0 {
                    previous = symbol;
                    space -= 32768 >> symbol;
                }
                continue;
            }
            let extra = u32::from(symbol) - 14;
            let length = if symbol == 16 { previous } else { 0 };
            if run_of != length {
                run = 0;
                run_of = length;
            }
            let before = run;
            if run > 0 {
                run = (run - 2) << extra;
            }
            run += bits.take(extra)? as usize + 3;
            let more = run - before;
            if more > alphabet - at {
                return Err(BAD_CODE);
            }
            lengths[at..at + more].fill(length);
            at += more;
            if length > 0 {
                space -= (more as i32) << (15 - length);
            }
        }
        if space != 0 {
            return Err(BAD_CODE);
        }
        Ok(Code::new(lengths))
    }

    fn read_simple(bits: &mut Bits, alphabet: usize) -> Result<Code> {
        let width = usize::BITS - (alphabet - 1).leading_zeros();
        let count = bits.take(2)? as usize + 1;
        let mut symbols = [0usize; 4];
        for i in 0..count {
            let symbol = bits.take(width)? as usize;
            if symbol >= alphabet || symbols[..i].contains(&symbol) {
                return Err(BAD_CODE);
            }
            symbols[i] = symbol;
        }
        let shape: [u8; 4] = match count {
            1 => return Ok(Code::single(symbols[0] as u16)),
            2 => [1, 1, 0, 0],
            3 => [1, 2, 2, 0],
            _ if bits.flag()? => [1, 2, 3, 3],
            _ => [2, 2, 2, 2],
        };
        let mut lengths = [0u8; 704];
        for (&symbol, length) in symbols[..count].iter().zip(shape) {
            lengths[symbol] = length;
        }
        Ok(Code::new(&lengths[..alphabet]))
    }

    /// Reads one symbol.
    #[inline(always)]
    fn next(&self, bits: &mut Bits) -> Result<usize> {
        if bits.count < 15 {
            bits.refill();
        }
        let entry = self.fast[(bits.held & ((1 << FAST_BITS) - 1)) as usize];
        if entry == NOT_FAST {
            return self.next_long(bits);
        }
        let length = u32::from(entry & 15);
        if length > bits.count {
            return Err(CUT_OFF);
        }
        bits.held >>= length;
        bits.count -= length;
        Ok((entry >> 4) as usize)
    }

    fn next_long(&self, bits: &mut Bits) -> Result<usize> {
        let (mut code, mut first, mut index) = (0usize, 0usize, 0usize);
        for length in 1..16 {
            code |= (bits.held >> (length - 1)) as usize & 1;
            let count = self.counts[length] as usize;
            if code < first + count {
                if length as u32 > bits.count {
                    return Err(CUT_OFF);
                }
                bits.held >>= length;
                bits.count -= length as u32;
                return self.symbols.get(index + code - first).map(|&symbol| symbol as usize).ok_or(BAD_CODE);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(BAD_CODE)
    }
}

/// A number from 1 to 256.
fn small_count(bits: &mut Bits) -> Result<usize> {
    if !bits.flag()? {
        return Ok(1);
    }
    let width = bits.take(3)?;
    Ok((1 << width) + bits.take(width)? as usize + 1)
}

/// First value and extra bits of each length code.
const BLOCK_LENGTHS: [(u32, u32); 26] = [
    (1, 2), (5, 2), (9, 2), (13, 2), (17, 3), (25, 3), (33, 3), (41, 3), (49, 4), (65, 4), (81, 4), (97, 4), (113, 5),
    (145, 5), (177, 5), (209, 5), (241, 6), (305, 6), (369, 7), (497, 8), (753, 9), (1265, 10), (2289, 11), (4337, 12),
    (8433, 13), (16625, 24),
];
const INSERT_LENGTHS: [(u32, u32); 24] = [
    (0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 1), (8, 1), (10, 2), (14, 2), (18, 3), (26, 3), (34, 4), (50, 4),
    (66, 5), (98, 5), (130, 6), (194, 7), (322, 8), (578, 9), (1090, 10), (2114, 12), (6210, 14), (22594, 24),
];
const COPY_LENGTHS: [(u32, u32); 24] = [
    (2, 0), (3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 1), (12, 1), (14, 2), (18, 2), (22, 3), (30, 3),
    (38, 4), (54, 4), (70, 5), (102, 5), (134, 6), (198, 7), (326, 8), (582, 9), (1094, 10), (2118, 24),
];

#[inline(always)]
fn length_of(table: &[(u32, u32)], code: usize, bits: &mut Bits) -> Result<usize> {
    let &(base, extra) = table.get(code).ok_or(BAD_CODE)?;
    Ok(base as usize + bits.take(extra)? as usize)
}

/// Which block type is in use for literals, commands or distances, and for how long.
struct Blocks {
    types: usize,
    current: usize,
    previous: usize,
    left: usize,
    codes: Option<(Code, Code)>,
}

impl Blocks {
    fn read(bits: &mut Bits) -> Result<Blocks> {
        let types = small_count(bits)?;
        let (mut left, mut codes) = (usize::MAX, None);
        if types > 1 {
            let kinds = Code::read(bits, types + 2)?;
            let lengths = Code::read(bits, BLOCK_LENGTHS.len())?;
            let code = lengths.next(bits)?;
            left = length_of(&BLOCK_LENGTHS, code, bits)?;
            codes = Some((kinds, lengths));
        }
        Ok(Blocks { types, current: 0, previous: 1, left, codes })
    }

    /// Counts one symbol. Says whether the type may have changed.
    #[inline(always)]
    fn step(&mut self, bits: &mut Bits) -> Result<bool> {
        let changed = self.left == 0;
        if changed {
            self.switch(bits)?;
        }
        self.left -= 1;
        Ok(changed)
    }

    #[cold]
    fn switch(&mut self, bits: &mut Bits) -> Result<()> {
        let Some((kinds, lengths)) = &self.codes else {
            self.left = usize::MAX;
            return Ok(());
        };
        let next = match kinds.next(bits)? {
            0 => self.previous,
            1 if self.current + 1 == self.types => 0,
            1 => self.current + 1,
            n => n - 2,
        };
        self.previous = std::mem::replace(&mut self.current, next);
        let code = lengths.next(bits)?;
        self.left = length_of(&BLOCK_LENGTHS, code, bits)?;
        Ok(())
    }
}

/// Which prefix code each block type and context uses, and how many codes there are.
fn context_map(bits: &mut Bits, size: usize) -> Result<(Vec<u8>, usize)> {
    let codes = small_count(bits)?;
    let mut map = vec![0u8; size];
    if codes < 2 {
        return Ok((map, codes));
    }
    let runs = if bits.flag()? { bits.take(4)? as usize + 1 } else { 0 };
    let code = Code::read(bits, codes + runs)?;
    let mut at = 0;
    while at < size {
        let symbol = code.next(bits)?;
        if symbol > runs {
            map[at] = (symbol - runs) as u8;
            at += 1;
        } else {
            at += (1 << symbol) + bits.take(symbol as u32)? as usize;
            if at > size {
                return Err("bad brotli context map");
            }
        }
    }
    if bits.flag()? {
        let mut order: [u8; 256] = std::array::from_fn(|i| i as u8);
        for value in &mut map {
            let index = *value as usize;
            *value = order[index];
            order[..=index].rotate_right(1);
        }
    }
    Ok((map, codes))
}

#[rustfmt::skip]
const UTF8_LAST: [u8; 128] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 0, 0, 4, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    8, 12, 16, 12, 12, 20, 12, 16, 24, 28, 12, 12, 32, 12, 36, 12,
    44, 44, 44, 44, 44, 44, 44, 44, 44, 44, 32, 32, 24, 40, 28, 12,
    12, 48, 52, 52, 52, 48, 52, 52, 52, 48, 52, 52, 52, 52, 52, 48,
    52, 52, 52, 52, 52, 48, 52, 52, 52, 52, 52, 24, 12, 28, 12, 12,
    12, 56, 60, 60, 60, 56, 60, 60, 60, 56, 60, 60, 60, 60, 60, 56,
    60, 60, 60, 60, 60, 56, 60, 60, 60, 60, 60, 24, 12, 28, 12, 0,
];

/// For each context mode, what the last byte and the one before it add to the context.
static CONTEXTS: [[[u8; 256]; 2]; 4] = contexts();

const fn contexts() -> [[[u8; 256]; 2]; 4] {
    let mut tables = [[[0u8; 256]; 2]; 4];
    let mut i = 0;
    while i < 256 {
        let byte = i as u8;
        tables[0][0][i] = byte & 63;
        tables[1][0][i] = byte >> 2;
        tables[2][0][i] = match byte {
            0..=127 => UTF8_LAST[i],
            128..=191 => byte & 1,
            _ => 2 + (byte & 1),
        };
        tables[2][1][i] = match byte {
            b'a'..=b'z' => 3,
            b'0'..=b'9' | b'A'..=b'Z' | 224..=255 => 2,
            33..=126 => 1,
            _ => 0,
        };
        let size = match byte {
            0 => 0,
            1..=15 => 1,
            16..=63 => 2,
            64..=127 => 3,
            128..=191 => 4,
            192..=239 => 5,
            240..=254 => 6,
            255 => 7,
        };
        tables[3][0][i] = size << 3;
        tables[3][1][i] = size;
        i += 1;
    }
    tables
}

/// Decodes one compressed block, up to `end` bytes of output.
fn block(bits: &mut Bits, out: &mut Vec<u8>, end: usize, window: usize, recent: &mut [usize; 4]) -> Result<()> {
    let mut literals = Blocks::read(bits)?;
    let mut commands = Blocks::read(bits)?;
    let mut distances = Blocks::read(bits)?;
    let postfix = bits.take(2)?;
    let direct = (bits.take(4)? as usize) << postfix;
    let modes = (0..literals.types).map(|_| Ok(bits.take(2)? as usize)).collect::<Result<Vec<_>>>()?;
    let (literal_map, literal_codes) = context_map(bits, literals.types * 64)?;
    let (distance_map, distance_codes) = context_map(bits, distances.types * 4)?;
    let mut codes = |count: usize, alphabet: usize| (0..count).map(|_| Code::read(bits, alphabet)).collect::<Result<Vec<_>>>();
    let literal_codes = codes(literal_codes, 256)?;
    let command_codes = codes(commands.types, 704)?;
    let distance_codes = codes(distance_codes, 16 + direct + (48 << postfix))?;

    let mut context = &CONTEXTS[modes[0]];
    let mut map = &literal_map[..64];
    while out.len() < end {
        commands.step(bits)?;
        let command = command_codes[commands.current].next(bits)?;
        const CELLS: [(usize, usize); 11] =
            [(0, 0), (0, 8), (0, 0), (0, 8), (8, 0), (8, 8), (0, 16), (16, 0), (8, 16), (16, 8), (16, 16)];
        let (insert, copy) = *CELLS.get(command >> 6).ok_or(BAD_CODE)?;
        let insert = length_of(&INSERT_LENGTHS, insert + (command >> 3 & 7), bits)?;
        let copy = length_of(&COPY_LENGTHS, copy + (command & 7), bits)?;

        if insert > end - out.len() {
            return Err(TOO_LONG);
        }
        let mut before = match out[..] {
            [.., b, a] => (a, b),
            [a] => (a, 0),
            [] => (0, 0),
        };
        for _ in 0..insert {
            if literals.step(bits)? {
                context = &CONTEXTS[modes[literals.current]];
                map = &literal_map[literals.current * 64..][..64];
            }
            let id = context[0][before.0 as usize] | context[1][before.1 as usize];
            let byte = literal_codes[map[id as usize] as usize].next(bits)? as u8;
            out.push(byte);
            before = (byte, before.0);
        }
        if out.len() == end {
            break;
        }

        let reach = window.min(out.len());
        let distance = if command < 128 {
            recent[0]
        } else {
            distances.step(bits)?;
            let id = distances.current * 4 + (copy - 2).min(3);
            let code = distance_codes[distance_map[id] as usize].next(bits)?;
            let distance = distance_of(code, direct, postfix, recent, bits)?;
            if code != 0 && distance <= reach {
                recent.rotate_right(1);
                recent[0] = distance;
            }
            distance
        };
        if distance > reach {
            word(out, distance - reach - 1, copy)?;
            if out.len() > end {
                return Err(TOO_LONG);
            }
            continue;
        }
        if copy > end - out.len() {
            return Err(TOO_LONG);
        }
        let from = out.len() - distance;
        if distance >= copy {
            out.extend_from_within(from..from + copy);
        } else {
            // The copy reads what it writes: repeat the piece, which doubles each time.
            let stop = out.len() + copy;
            while out.len() < stop {
                let piece = (out.len() - from).min(stop - out.len());
                out.extend_from_within(from..from + piece);
            }
        }
    }
    Ok(())
}

#[inline(always)]
fn distance_of(code: usize, direct: usize, postfix: u32, recent: &[usize; 4], bits: &mut Bits) -> Result<usize> {
    if code < 4 {
        return Ok(recent[code]);
    }
    if code < 16 {
        let (base, step) = if code < 10 { (recent[0], code - 4) } else { (recent[1], code - 10) };
        let by = step / 2 + 1;
        let distance = if step % 2 == 0 { base.saturating_sub(by) } else { base + by };
        return if distance == 0 { Err("bad brotli distance") } else { Ok(distance) };
    }
    if code < 16 + direct {
        return Ok(code - 15);
    }
    let code = code - direct - 16;
    let extra = 1 + (code >> (postfix + 1)) as u32;
    let high = code >> postfix;
    let low = code & ((1 << postfix) - 1);
    let offset = ((2 + (high & 1)) << extra) - 4;
    Ok(((offset + bits.take(extra)? as usize) << postfix) + low + direct + 1)
}

/// Writes a word of the built-in dictionary.
fn word(out: &mut Vec<u8>, id: usize, length: usize) -> Result<()> {
    const BAD: &str = "bad brotli dictionary word";
    if !(4..=24).contains(&length) {
        return Err(BAD);
    }
    let offset = (4..length).map(|n| n << WORD_BITS[n]).sum::<usize>();
    let bits = WORD_BITS[length];
    let &(before, change, after) = TRANSFORMS.get(id >> bits).ok_or(BAD)?;
    let start = offset + (id & ((1 << bits) - 1)) * length;
    let base = &DICTIONARY[start..start + length];
    out.extend_from_slice(before);
    let at = out.len();
    let change = change as usize;
    out.extend_from_slice(match change {
        3..=11 => &base[(change - 2).min(length)..],
        12..=20 => &base[..length.saturating_sub(change - 11)],
        _ => base,
    });
    if change == 1 {
        raise(&mut out[at..]);
    } else if change == 2 {
        let mut at = at;
        while at < out.len() {
            at += raise(&mut out[at..]);
        }
    }
    out.extend_from_slice(after);
    Ok(())
}

/// Raises the first letter, roughly, as the standard says. How many bytes it has.
fn raise(word: &mut [u8]) -> usize {
    match word[0] {
        0..=191 => {
            word[0] = word[0].to_ascii_uppercase();
            1
        }
        192..=223 => {
            if let Some(byte) = word.get_mut(1) {
                *byte ^= 32;
            }
            2
        }
        _ => {
            if let Some(byte) = word.get_mut(2) {
                *byte ^= 5;
            }
            3
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc(data: &[u8]) -> u32 {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        crc.sum()
    }

    #[test]
    fn tables_have_the_checksums_of_the_standard() {
        assert_eq!(crc(DICTIONARY), 0x5136_cb04);
        let mut all = Vec::new();
        for (before, change, after) in TRANSFORMS {
            all.extend_from_slice(before);
            all.extend_from_slice(&[0, change]);
            all.extend_from_slice(after);
            all.push(0);
        }
        assert_eq!(crc(&all), 0x3d96_5f81);
        assert_eq!(crc(&CONTEXTS[2][0]), 0x8e91_efb7);
        assert_eq!(crc(&CONTEXTS[2][1]), 0xd01a_32f4);
        assert_eq!(crc(&CONTEXTS[3][1]), 0x0dd7_a0d6);
    }

    #[rustfmt::skip]
    const VECTORS: &[(&str, &str, usize, u32)] = &[
        ("one byte", "0b00806103", 1, 3904355907),
        ("dictionary words", "1bbf00c88d94a89d1fa1d223ba41d21e61414d0e98db020be5fe92c40b05b7b1bd745937306727c654fdb9244a91bdf238ebba76162e5ea66d328a75623c87279c00444e", 192, 2298917129),
        ("html", "1bc70bc08cd3a5b655d8aebcc1e68d24f486e725c7b376b83ec5a1940244730b21c8c571c916fcb1da0ca213340c83c2e28ae6aea4e3b1afe7dac64c280e8ddebc5c58f28ff4205f11b2b29def82961a0d15da367fed5e61f38d06c6821bed838cf9654666072c0c7137125dce9b9f70fdf59c5c211962e2cb7a7aae42be40c84e3d99e076218605aa130378ce1eb422c2975418e70cab785b11a79d7ea819b1facc532ba84f4470ad024a6ae08dc11ca0470104fc414041e3d0b4d26e2ac7d1a4128a3e95b44e742583ca71e8597fd45248df4969ac1a762667778e12", 3016, 2091529380),
        ("small window", "a128150120f0c0baf7747d87a344e976a41f458a6db641ef77a10603185cc002f0c7033c1c3c1cc7255a516ea5af54509df23c9ba04decbfc27408060c918ae8100e71d31bfa1be9183a86ca1851063d30094cc72c5806acc1457c2576ac8eed261bf69be2a81dad2216e4c0f0473d4c1fe607fb270cac0b29b37f38275a41fc1936b4c4346c2028d63ff94db9688dfe60ac4c6fac20cc6c3bfb8fea109571627a612371243d944a60b04c0bd6120339735e880f4a3127fc8f14283f844709e64658c93375a4ffa21fec97ada38c088d8a2c17ebc091f8a03ccb9ff5a02c882fbae176d2465d191c7324ee1c37e261d2f84cfeb3a0deb840ee6917cae11459d07ea81bf7223f3c4c9260390afd877966bda83363c339f61e716256564b3528891f383452b37852e18551ac3bad4747a2e03c5113fe4fb919377ca078c619ef281b63c6bf380794255cd4097db06ada1be34923e2c572b2ef0c011f39133ab136de2c23fbc670130cf5c64ca40f32e015e79fa9920e64c4afd48cc9e48be1435478961765469f2483bc08919ee543694c1b796574ac913ee20bedc1f69c015339143a9347c6c266913fe245bf123c62c21b34ced212b6507f5845dd59bed4c8f250135652dfd88de67023d780eff81124fd48f4c8ccfa65d4a413ddb317cc4879b3449ac1fd1117b1311ca48aae1c0f4b475bf089fec536a34e0ec37cd122a14736d2cee4382d6ea2576c0bda510eec4ddfb105f4c539e31a72227d318966893de39be385adf4857463de5c92d5a057ce8730311e148dab0c86a3c39e48cfbe6047a4601fb00352b107ec8e7c714cb8ccf0a3248240ed54cbda313536d2cae2900b47c46fa883fa651b9903fdc531e31b7aa27d4909ab19be9c6fd6933923374a2156cc8bfe4fb1c403f3435aca973530ff1976aa270dd807d538d82ba1622ee487aa481e773275f49ef2675b71025de8174ec5f6c3dd4c27f2a05ee417e1cb22510b62e7ec4911ff307bc61f22733ab2247c582a7a4726dac9d1d8de848e65426fc83713e5455e881fdcca3ca23ec8c2cab9b147b648d8b007e646770c33e2a08d949d5db215a2c17d590a26a00de3889408499b393d4726dfa49ed5136efc846d2c33e661cae819d5333cc89bbe211a3797a0696ae0ac9c8212383e1c8efdcb9ed835f94baee4440e644776e4404ee44afeb26bf6c4fee5701c1f4ae0149c951a689a4b70231a7d43de0c0faa47cf4c19f3b0ccd8869f0837ab27f5e49b23737ada8c9048c938a20d26b014dc9768d80abba4ecb4117130cce80e73630fc2c616d923e7c68a2ca80ff3885b891ff242793121dfe88d6522746c6f8e463b9109bdb354c2872c391d2233fe983dfe2145ce1eb1a3161649f8925fd40b79309db89bedc7a9e81774c109b695f2a7f74c1dee2479aa427e3017a1b2570e54c33ea481ea1976e63f6ba07c9116f3231e144bffc7bc889552901b73663d39df0c5fac2625da173de11bc74c7f3107b691fa451df88d23221716475ad9981a6b47b5a89d202889e187cb1c13f285ddd903526107f60129b023fb82f4d893a36330b84ad18c0761e27cd02babe1929837e9a62fd8caf1627c137b9ac524d21739e11ae78cbed8027d87bd2907dab12df40a37715a2647da918dd0d322f3c5615027db4cffc227dac2d2713ce84aaa0c07b1212edc9f665822e58d19d90bba279d8c9af58bcc444f3f12243f7cc735e0469ac36ed437565213cb438d2c5fea8e55d41fb6d012cea2f10631113cfd4abc903f36cb58c8233a73284ce50cd89ef6e00b7d648d8c8ebc326d94c6f2a12744e44532e89332b3bcf044c5f0215f984ccdf81519490753e5fce31532903e98897a130cc3cdbeb18cbc591b3a71267c6408ec3bcb897891468ca7bd5935faa04e840b653907fc8b315336bc639c291e1f1837ca8dffa326ce9328d091d6b3ee18c58b54583c527368fc809254c36a312be264ef718eb15167d68b79a6ff70148265923ce407f742ddb41f59e014cad12e728f0ba8370bf98fcf4c1af170dcc49d393238ea4ada703bba21be9485f560f9a33c1f8ec43ab05ca888d09491adc37ed10ffd973a9267c2cadc5002e1293f52c0ff98134a213e9c17391303d6322d0c9640a9a487386223d38b714254aa63ffb1ed84192b98de8c95fea035ca457eb3fe090a1b300d2d1936c49f563827f60f29b32e8401fb677e983ea887e18f1c100bad523b8a63bfc986ed6675c40e5f71116b58066681e998047a4019c6c850193aa4a3bfe90de24638444725621810749ce78021523f221ce2febdfa923568a88c11652e661298ee292d03d6e0e208c48ed50d4536ecf798aa1dad2296f119fea867a19acb56a89594d93fabd30ae21f86b4c4346c0889f54f7ec7a6d6e80fc61a275610e680d97f5417b9c689e9858d55ecd343a90406cbb494450ce45c9fc407a59853ada440f9158d12ccad7ae5993ad27f91287b6d1d24121a15592e78f647e283f22c7fd6032fc417dd80236dd41541cd91b873dc6832697c86f55e506f78c93dedc2b99d1a41fbbddeb817f9e11949b053e83f99d5a87a8d4d16ed3de2c4ac12510d4a6aa54323358bd72d2ff1b4eeb41e1d85e43c5193a2949b71937615cf38c7c9cc98f12fbd8f2a4bb8a813fa60d5b437c69346c48be564df19023e7226743a671b6f96917d63b809867a6326d20719f08af3cf54490732e2d7f39a31997c317c28468567795166f44932c88b10e9593e94c6b4915746c71ae923bed01e6ccf19309543a13379642c6c16f9235ef42bc12326bc41e32c2d610bf58755d49de54b8d2c0f356125f58ddd680e37720df88e1f41d28f448fccac5f464d3ad13d7bc18c94374ba419dc1f71111bc341aae8caf1b074b4059fe85f6c33eae430cc172d127a6423ed4c8ed3e2267ac5b6a01de5c0def41d5b405f9c33ae2127d217936896d833be395ed84a5f4837e6cd25590d7ae57c0813e341d1b8ca60383aec89f4ec0b76440af6013b20157bc0eec817c784cb0c3f4a2208d44eb5ac1d536323ad2c0eb97044fc863aa85fb69139d05f1c33bea127da9794b09ae1cbf9663d993372a31462c5bce8ff144b3c303fa4a57c5903f39f61a77ad2807d508d83bd122ae6427ea88ae471275347ef297fb61527d0857ee1546c3fdccd74220fea457e11be2c12b52076ce9e14f10fb367fc2132a7234bc287a5a27764a29d1c8ded4de85826f4867c33515ee485f8c1adcc23ea832cac9c1b7b648b840d7b606e74c730230eda48d9d9255b211adc97a56002da308e488990b499d37364f24dea593de1c64fd8c632631ea68c9e513dc383bce91ba27173099aa606ceca292881e3c3e1d8bfec895d93bfe44a4ee4407664470ee4f4812fbbe6d7e797c3717caee0149cf5d2699aeb79231a7d7b56c383ead1f3389887651e507e22dcac7e70f2cd9157a1cd08b99cc6116d3061e9715fe26c85bdcb9e311e8619dd05863d085b84fb3d726eacc882fa842cb7123fe425fc4c35486f2c13a1ab87a3d1cec2a477964af814c9e910b95a668f7fcad6d92376d40201e14b7e612179309db81b174e45bf0084136c2b52ea3d53873b51a32ae407be7da8ec9503d5b00f9eaa9e6167fe634bf9222dc81d8f58b4dbbca652ca6ccc39a7041abe584d4a72a0277cd385fe620e02a97e51077e130bb9b038d5ee8da9a947b5a85d4695c4f0c36549912fecae2d526107919714d8318be0d893a353fe84ab14cd781026ce07bdb21a2e8979936efa82ade79bc78bf14dec691693485fe4846b9c33fa620bf41df6a61c68c7b6d02bdcc469991c694736424f8bcc1787419d6c33fd0b9f680b4bc7f1a02ba9321cc486b8707f9a6189943766642fe89e74326ad62f32133dfd4890fcf01dd7801b690ebb51df58494d2c0f35b27ca93b56517fd8424b388bc61bc444f0f42bf142fed82c63218fe8cca1309533607bda832ff49135323af2cab4511acb879e109117c9a04fcaccf2c21315c3877c613235e35764241d4c95f38f57c840fa6026ea4d300c37fbc632f2666de8c499f09121b0ef2c27e2451a319ef666d5e8833a112e94e51cf02fc64cd9f08e71a6787c60dc2837fe8f9a384fa240475acfba63142f5261f148cda1f1034a520dabc5ac8893bdc739c6469d592fe699fec351089649f2901fdc0b75d37e6481532847bbc83d2ea0de2ce43f3e3369c4c3711377e6c8e0a82b69c3ede886f85216d683e58ff27c3812ebc072a122425346b60efb453ff45fea489e092b73430984a7fc4801ff634e2885f8705ee44c0c58cbb4305802a5921ee2888d4c2fc60951a98efdc7b61366ac607a3356fa83d62817f9cdfa27286cc034b464d8107f5ae19cd83fa4ccba1006ec9ff961faa01e863f72402cb44aed288efd261bb69bd5113b7cc545ac61199805a66312e8016518234365e8908efea637881be1101d95886140d0211830442aa24338c44d6fe86fa463e8182a634419f4c024301db36019b00617f195d8b13ab69b6cd86f8aa376b48a589003c31ff5307d981fec9f30b02ea4ccfee19c6805f167d8d012d3b081a058ffe437e5a235fa83b132bdb18230b3edec3faa4354c689e9858dc491f4502a81c1322d584b0ce4cc79213e28c59cf03f52a0fc101e25981b6125cfd491fe8b7eb05fb68e3222342ab25cac0347e283f22c7fd683b220bee876b263475d191c888a3bc78d7800ddfb4cfeb3a0deb88070b72b0eeace223fccdbbdfcf03049821541fd877966bd04616c38a78cc4895959ad4a28891fe4426a16afdbfdc228fd683d3a0aa9f3444df8bfa88c1b3ea8bbc619efb2298d7f710e929f081775421fac9af6c678d28878b19cec3b43c0c7f34e9bd089b5f16619d937869b60a83766227d9001af38ff4c957420237ea5664c265f0c1fa2c2b3bc2833fa2419e44588f42c1f4a63dac82ba3638df4115f680fb6e70c98caa1d0993c3216368bfc112ffa95e01113dea0719696b085fac32aeacef2a54696879ab092fac66e34871bb9067cc78f20e947a24766d62fa3269de89ebd6046ca9b25d20cee8fb8888de1205574e578583ada824ff42fb619757218e68b16093db2917626c7697113bd625bd08e72606ffa8e2da02fce19d79013e98b49344bec19df1c2f6ca52fa41bf3e692ac06bd723e8489f1a0685c65301c1df6447af6053b2205fb801d908a3d6077e48b63c265861f2511046aa75ad68ea9b1915616875c38227e431dd42fdbc81ce82f8e19dfd013ed4b4a58cdf0e57cb39ecc19b9510ab1625ef47f8a251e981fd252beac81f9cfb0533d69c03ea8c6c15e091573213f5445f2b893a9a3f7943fdb8a13e842bf702ab61fee663a9107f522bf085f16895a103b674f8af887d933fe1099d39125e1c352d13b32d14e8ec6f626742c137a43be99282ff242fce056e611f5411656ce8d3db245c2863d3037ba639811076da4ecec92ad100deecb5230016d1847a44448dacce93932f926f5ac9e70e3276c6399310f5346cfa89ee141def40dd1b8b9044d530367e51494c0f1e170ec5ff6c4aec95f72252772203bb22307722257f2975db327f62f87e3f85cc12938eba5d334d7f34634faf6ac8607d5a3e771300fcb3c207e22dc232bf5e49b23af429b1172398d23da60c2d2e3bec4d90afb55f660240e8619dd05863d085b84fb3d726eacc882fa842cb7123fe425fc4c35486f2c13a1ab87a3d1cec2d03b4bad5059723a44ae96d9e39fb275f6881db54040f8925f58200fa613146d3f4e45bf0084136c2b52ea3d53873b51a32ae407be7da8ec9503d5b00f9e54cfb003ab3550be480b72c72316ed36afa994321b73ce2901c317abb550fba2277cd385fe620e02a97e51077e130bb9b038d5ee8da9a947b5a85d464a62f8e9a96342beb0bbb648851d445e5260c72c82634f8e4ef913ae5234e34198381ff4ca6ab824e64dbae90bb69e1f032fc637b1a7594c227d9113ae71cee88b2dd077d89b72a01ddb42af7013a76572a41dd9083d2d325f1c0675b2cdf42f7ca22d2c1dc783aea4ca70101be2c2fd69862552de9891bda07bd2c9a859bfc84cf4f42341f2c3775c036ea439ec467d632535b13cd4c8f2a5ee5845fd610b2de12c1a6f1013c1d3afc40bf963b38c853ca23387c254ce80ed690fbed047d6c8e8c82bd346692c1f7a42445e24833e2933cb0b4f540c1ff285c9d48c5f9191743055ce3f5e2103e98399a837c130dcec1bcbc89bb5a11367c24786c0beb39c881769c478da9b55a30fea44b8509673c0bf183365c33bc699e2f18171a3dcf83f6ae23c89021d693deb8e51bc4885c5233587c60f284935ac16b3224ef61ee7181b7566bd9867fa0f47215826c9437e702fd44dfb91054ea11ced22f7b8807ab390fff8cca4110fc74ddc992383a3aea40db7a31be24b59580f963fcaf3e148ac03cb858a084d19d93aec17fdd07fa9237926accc0d25109ef22305fc8f39a114e2c379913331602dd3c26009944a7a88233632bd182744a53af61fdb4e98b182e9cd58e90f5aa35ce437eb9fa0b001d3d0926143fc69857362ff9032eb4218b07fe687e9837a18fec801b1d02ab5a338f69b6cd86e5647ecf01517b186656016988e49a00794618c0c95a1433afa9bde206e84437454228601418760c010a9880ee11037bda1bf918ea163a88c1165d00393c074cc8265c01a5cc45762c7ead86eb261bf298edad12a62410e0c7fd4c3f4617eb07fc2c0ba9032fb8773a215c49f61434b4cc3068262fd93df948bd6e80fc6caf4c60ac2ccb6b3ffa80e511927a617361247d203", 8870, 3321841531),
        ("long run", "9fbfc62df825f1f2f4e2b320e0ceb74503", 3000000, 113169330),
        ("noise", "622500800cc00100a0e606070e6180d1a29b4dfa40ebfb207bca8a60a2e2fc1b1a050744c6c5c7c473b934beb13af7d512ebc78446857278f5ff307b363df379f4d7869e0dcd4d8dcdf8353fb0fbb6bdf3d0d4ac67abe0aea468e22de6ef2500c38446450731fa377cf2f8b539f4becce86a294b2743534c5e445549af81b891a18b131ac2b70a020e07d4fec2edc2edd8f52d2b2e292c3e3fd8a17f57256905453d711d59dd62ae1efe5e9a32c276260434486c502cf316d4fc796e76609aa8040bdaf72f2817a8e2137ae6a0810703040086828a41424003c1c2c0c3377cf28486703bb654d3571115d216109453d7b0a6eee428a72b602e24a862adcb14c889084988c9480908852d753138d26aa212fe8cb0b303eb43a3dcd9d901", 300, 3600322430),
        ("mixed blocks", "13671051945346cb005a24d8b664f287915bebe4f88d8e906476d14d449b5a2a8e6ed773381c6b4a257d77ef5e8f874ca10816a2a8586a8a8e25f979afbb56052121003b60636d21d8061b6b23d1e854a9551498ec7a6cd0655539f2ab64b3ca4ef6bcdbf76605a58e348ccf4bbb730ec06323880fd2d9764933d91c28f8e84b28189b76120feab1fd17ad3b26948fdbe9373933954c3b3f67914efd75ccb1f685d512058210a88c7265d5c565ff3e9e54bb98b6678255ea629efd65879c8cd5771ffbca5bab88880432526a73df76cbfe3d3d29b331ecc7913d25b2c2de948c84a1bd3fd3d8fa32b3921012124846391fdab87e3e8f7f5c3abfee9e6051cd8cb3f7630d42dfdcfbd2b63e778a984024402cd3ac6ae2b8fcce774a7548cbc39d35121179ed8d1e61e8eff7d677a174a9612904248cacac2fdbb8ee9fcb1f90ca2feb7e034592a0effd170cd2a9bd97215665e18c02a60459b2d4996fe2b0bd2f3790cac4bc9dce86868c6b5f0906190cf7b18c6de59d358a11098058395736dd747cae4fe036c4e591008a0411fb57bc453676ff63eaebbab0960993840094d445598561fd5eae00c6c77c1aa01a2a13c7de68b5205d73ed73f72a9dd64a3224c4526beb8a360ecbe9dc83409fcae346a2bb4186bfc919096377ad4b0c3e73d648224c04a3b2d687306defefe50fd32e2dbb05c06277dcb3b66425235d7baf7dff2a73a324b02010cccae5afba1db7dfe5468589695f27459654bc672dc12a189b6b9bbaee9559ab1149802056362f4317a7ed7423a0ad5f8f8d64a9d584ed48467883c79817e303a07348f266ca483e21dee3407637a73a64c3cddbe7df016f000ac2fa6dc91bfcdce19c0cc646b0b803e4b3c94ce7c15cbc63e2e229efb7c2e9b8fe6c6cd40c77e1c1ffd336cfdfb1fe09667307f31b8cf7cfd00ad0d16c6495f9bcb42d1890825aa7f6feb23ffa6e5bfa78a217361701c600dda6ead8369d73edab7c3861e8888dafefad6e709b0c8431dedad321a5bd75d3d0bdd24346aa183928e23c50a1dbc8169b54564d0bd0a973135d851c780109a69cfb1ed7fb8d88e149d07b1dbb3d681a869ba4d234f6431b22ad6fd7b1d036b16d4e8d6f7bc5c9447523c2f8c4de1b516c01197b2dde48204df502c55e99552c4542c07427d3dc37d3ba7d6f0a944f22e653403671c37fc92a067d7b6d736cbcd54a9bc46250322d0cdae4e7fc20685c28ca4f544fb767ef90567c18eacf4a27cf52893eb69114db759d10e7e377fd07d2a6b2ed19a8c9de91b696e050ce7df5a3b02d8b4c6b64c84666659c6ffa793f4e8f99e2486fdb118044685fd39ee8349bdaeb3dc5ae2e522d1530bc32a5b1795e867edc3eb707a0d94f3bdc12284d0bb6bf680dce73736d4b1baa4caf5620100581d269f10aedbceee73b95da94753d6f4a444be07c3958c963d5bf6d6cbc3a46110b84ce11d96c28cefbe93e32292ad656abd419b19aeda8144c7d45abad7c9151469a025f1669eb5eb5f6d8f7cb8300fab80ec544a8405dc7d696bd12d3d8fee73ed4656ea5ca095e427e38cef9268ec7e979c4b42bfb0eb5ad99aafb25f78f24deecae636cce5508022642385abb2274fdcade24471fd3eece605b23c4f994e70d9dbbcaeb02b429a180bd27b0c98aa28ac37adc10b6d95a774b6a670feae63ebfa824275dfd9ba02f40cb3050b246b3943a2bab366eefd37de4a87be31e952d262f7fcbed152253e2a42fd8c65e4660daf6b6f1f80c0110187b697a599abd27db0c63e066d32f77a7c36d151c0c99ed338d74d4c88110dbbbc7f0e05218e6dc3950efac9d3d952e9125c99d63633f95e618b6cc8c51a4a9b310a195c94ce02e3309c4f96d0ea8fcb6bae24093b7f7c641aa3451c5c00e68cf166141117511aac0333d31b61c57cb3e220d1a87b553e6d717da02d064636e0f3718991fb0991fc6b8f43ed6e48d92ea443965ab341e7b9b5a45ad8f80add5bf033467124cf980787487499fba79e4c95e4a9208dac9e4725e997ca1cf72f036b79d2d26605d94b9c516b5c62fa468029f69f9e36b6ce10e9168ef841997d723a324552bfc9ec76b246373ed530c357b2bc8885f7c9636795ec77eda2ef709a49d606d8118360b56d2577286d3e1060cb1224f8d9274c912a88c2d8aba1b8fefed362fcb97e5b0c41a36045f7fff0727c8d45ddbda37beccad218984420efabd778679ff5c3fbf22b72ea7a10a70d45a8b452443f53f96bef6bd924be093202d4d51857666bdaf0fe0dae4ed300f8e6f520cbffb495688a9af3ecb10034293cc24009865c69455dd2ddbf7fc17844b49edd30852aaccb516afc53cb4ff6de86befacd2608b884149ddc0bfda693d7ef7ff853265398e6731060884ade8259b86e637afe58bcc69f428240454262bca302cfb091f8dcb3c83c44828a67d4b1882202a9cb6aacb346586f60d054bd6d92b74e3fefd3d9fc29850b647ee556733e2fc1783948ced6f9b6243c5a592188a02b3ca9c5f59f65feac250d8ba979c9401557c2dfe79a0ed7f5dc6ba36466359462960f78ed37c9cae33d536e4a377193d0f4d075b5b7446ea89f577199a57ee8c92482090a4526959866e58bed7c71606b8bb21acfea7844b446c98bbfa3f76cd71ef9461017f3f769552dbb26afa6dfb5c8359f1f948ce887e412978cfe84877d3d1debaa473bd3f6f9b5b6fb1196cda83a509dc78609686fe1a0ff37907d596bb44c6b60ad580c4fe9754f4eb39a1b7650f32998051378ab2c114259ce901a229316456c6dce7d0192d18bd68c5f98e54b6517ba87f1c850f975121e87024aceafd4e1cd1e9150b0dadcd1bc3bd3f71bfe98f5ae6688000d946af1a3d82f4d2fb524379a1e553735eec722c51e3c623eaa688cddb264825b1cc4fa44e7f1de135680e8e31dae0d2033c645d5874736136156b7bef04804cab0ee6bd1e009fd983d1ce4072bfe86c3898aa0b546f4492c8600b62ea275b207fcf97bd36c5500d87dab6ee640c9108", 4200, 3219927751),
        ("fast encoder", "031d020080aaaaaaeaff74e5f35501840f0220acac20220a1b70e01a8601e380323b8075064bb929e49b2f84cb8dc9c51117fbd5c51b03", 1083, 3787985199),
    ];

    #[test]
    fn decodes_streams_of_the_reference_encoder() {
        for (name, packed, size, sum) in VECTORS {
            let packed: Vec<u8> = (0..packed.len()).step_by(2).map(|i| u8::from_str_radix(&packed[i..i + 2], 16).unwrap()).collect();
            let out = decode(&packed, 1 << 24).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!((out.len(), crc(&out)), (*size, *sum), "{name}");
            assert!(decode(&packed, size - 1).is_err(), "{name}");
        }
    }

    #[test]
    fn broken_streams_end_in_an_error_or_a_bounded_result() {
        let mut seed = 0x9e37_79b9u32;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for (_, packed, _, _) in VECTORS {
            let packed: Vec<u8> = (0..packed.len()).step_by(2).map(|i| u8::from_str_radix(&packed[i..i + 2], 16).unwrap()).collect();
            for cut in 0..packed.len().min(300) {
                assert!(decode(&packed[..cut], 1 << 20).is_err());
            }
            for _ in 0..400 {
                let mut broken = packed.clone();
                for _ in 0..1 + random() % 3 {
                    let at = random() as usize % broken.len();
                    broken[at] ^= 1 << (random() % 8);
                }
                if let Ok(out) = decode(&broken, 1 << 20) {
                    assert!(out.len() <= 1 << 20);
                }
            }
        }
        for _ in 0..3000 {
            let noise: Vec<u8> = (0..random() % 200).map(|_| random() as u8).collect();
            let _ = decode(&noise, 1 << 16);
        }
    }
}
