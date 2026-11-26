//! Host parsing and serialization: domains, IPv4, IPv6 and opaque hosts.

use super::ParseError;
use super::percent::{C0_CONTROL, percent_decode, percent_encode};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Host {
    /// An ASCII domain, lowercase, non-ASCII labels in Punycode.
    Domain(String),
    Ipv4(u32),
    Ipv6([u16; 8]),
    /// A host of a non-special URL, percent-encoded.
    Opaque(String),
    Empty,
}

const FORBIDDEN_HOST: &str = "\0\t\n\r #/:<>?@[\\]^|";

fn forbidden_domain(c: char) -> bool {
    FORBIDDEN_HOST.contains(c) || c <= '\u{1F}' || c == '%' || c == '\u{7F}'
}

impl Host {
    /// The host parser. `opaque` is set for non-special URLs.
    pub fn parse(input: &str, opaque: bool) -> Result<Host, ParseError> {
        if let Some(inner) = input.strip_prefix('[') {
            let inner = inner.strip_suffix(']').ok_or(ParseError)?;
            return parse_ipv6(inner).map(Host::Ipv6);
        }
        if opaque {
            if input.chars().any(|c| FORBIDDEN_HOST.contains(c)) {
                return Err(ParseError);
            }
            return Ok(if input.is_empty() { Host::Empty } else { Host::Opaque(percent_encode(input, C0_CONTROL)) });
        }
        let decoded = String::from_utf8_lossy(&percent_decode(input)).into_owned();
        let ascii = domain_to_ascii(&decoded)?;
        if ascii.is_empty() || ascii.chars().any(forbidden_domain) {
            return Err(ParseError);
        }
        if ends_in_number(&ascii) {
            return parse_ipv4(&ascii).map(Host::Ipv4);
        }
        Ok(Host::Domain(ascii))
    }

    /// The registrable-ish name for matching (domains only).
    pub fn domain(&self) -> Option<&str> {
        match self {
            Host::Domain(domain) => Some(domain),
            _ => None,
        }
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Host::Domain(domain) => f.write_str(domain),
            Host::Opaque(host) => f.write_str(host),
            Host::Empty => Ok(()),
            Host::Ipv4(address) => {
                let b = address.to_be_bytes();
                write!(f, "{}.{}.{}.{}", b[0], b[1], b[2], b[3])
            }
            Host::Ipv6(pieces) => {
                f.write_str("[")?;
                // Compress the first longest run of two or more zero pieces.
                let (mut best, mut best_len, mut run, mut run_len) = (None, 1usize, 0usize, 0usize);
                for (i, piece) in pieces.iter().enumerate() {
                    if *piece == 0 {
                        if run_len == 0 {
                            run = i;
                        }
                        run_len += 1;
                        if run_len > best_len {
                            best = Some(run);
                            best_len = run_len;
                        }
                    } else {
                        run_len = 0;
                    }
                }
                let mut i = 0;
                while i < 8 {
                    if Some(i) == best {
                        f.write_str(if i == 0 { "::" } else { ":" })?;
                        i += best_len;
                        continue;
                    }
                    write!(f, "{:x}", pieces[i])?;
                    if i < 7 {
                        f.write_str(":")?;
                    }
                    i += 1;
                }
                f.write_str("]")
            }
        }
    }
}

/// Lowercases ASCII and Punycode-encodes labels with other characters.
fn domain_to_ascii(domain: &str) -> Result<String, ParseError> {
    let lowered: String = domain
        .chars()
        .map(|c| match c {
            // Full stops in other scripts separate labels too.
            '\u{3002}' | '\u{FF0E}' | '\u{FF61}' => '.',
            other => other,
        })
        .flat_map(char::to_lowercase)
        .collect();
    let mut labels = Vec::new();
    for label in lowered.split('.') {
        if label.is_ascii() {
            labels.push(label.to_string());
        } else {
            labels.push(format!("xn--{}", punycode(label).ok_or(ParseError)?));
        }
    }
    Ok(labels.join("."))
}

/// RFC 3492 Punycode encoding of one label.
fn punycode(label: &str) -> Option<String> {
    const BASE: u32 = 36;
    const T_MIN: u32 = 1;
    const T_MAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;
    fn adapt(mut delta: u32, points: u32, first: bool) -> u32 {
        delta = if first { delta / DAMP } else { delta / 2 };
        delta += delta / points;
        let mut k = 0;
        while delta > ((BASE - T_MIN) * T_MAX) / 2 {
            delta /= BASE - T_MIN;
            k += BASE;
        }
        k + (BASE - T_MIN + 1) * delta / (delta + SKEW)
    }
    fn digit(d: u32) -> char {
        if d < 26 { (b'a' + d as u8) as char } else { (b'0' + (d - 26) as u8) as char }
    }
    let input: Vec<u32> = label.chars().map(|c| c as u32).collect();
    let mut output: String = input.iter().filter(|c| **c < 0x80).map(|c| char::from_u32(*c).unwrap_or('?')).collect();
    let basic = output.len() as u32;
    let mut handled = basic;
    if basic > 0 {
        output.push('-');
    }
    let (mut n, mut delta, mut bias) = (0x80u32, 0u32, 72u32);
    while (handled as usize) < input.len() {
        let m = *input.iter().filter(|c| **c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(handled + 1)?)?;
        n = m;
        for &c in &input {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias { T_MIN } else if k >= bias + T_MAX { T_MAX } else { k - bias };
                    if q < t {
                        break;
                    }
                    output.push(digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                output.push(digit(q));
                bias = adapt(delta, handled + 1, handled == basic);
                delta = 0;
                handled += 1;
            }
        }
        delta += 1;
        n += 1;
    }
    Some(output)
}

fn ends_in_number(domain: &str) -> bool {
    let mut parts: Vec<&str> = domain.split('.').collect();
    if parts.last() == Some(&"") {
        if parts.len() == 1 {
            return false;
        }
        parts.pop();
    }
    let last = parts.last().copied().unwrap_or("");
    if !last.is_empty() && last.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    parse_ipv4_number(last).is_some()
}

fn parse_ipv4_number(input: &str) -> Option<u64> {
    if input.is_empty() {
        return None;
    }
    let (digits, radix) = if let Some(hex) = input.strip_prefix("0x").or_else(|| input.strip_prefix("0X")) {
        (hex, 16)
    } else if input.len() > 1 && input.starts_with('0') {
        (&input[1..], 8)
    } else {
        (input, 10)
    };
    if digits.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(digits, radix).ok().or_else(|| {
        // Too large still counts as a number (and then fails the range check).
        digits.chars().all(|c| c.is_digit(radix)).then_some(u64::MAX)
    })
}

fn parse_ipv4(input: &str) -> Result<u32, ParseError> {
    let mut parts: Vec<&str> = input.split('.').collect();
    if parts.last() == Some(&"") && parts.len() > 1 {
        parts.pop();
    }
    if parts.len() > 4 {
        return Err(ParseError);
    }
    let numbers: Vec<u64> = parts.iter().map(|p| parse_ipv4_number(p).ok_or(ParseError)).collect::<Result<_, _>>()?;
    let (last, rest) = numbers.split_last().ok_or(ParseError)?;
    if rest.iter().any(|n| *n > 255) || *last >= 256u64.pow(5 - numbers.len() as u32) {
        return Err(ParseError);
    }
    let mut address = *last;
    for (i, n) in rest.iter().enumerate() {
        address += n * 256u64.pow(3 - i as u32);
    }
    u32::try_from(address).map_err(|_| ParseError)
}

fn parse_ipv6(input: &str) -> Result<[u16; 8], ParseError> {
    let chars: Vec<char> = input.chars().collect();
    let mut address = [0u16; 8];
    let (mut piece, mut compress, mut i) = (0usize, None, 0usize);
    if chars.first() == Some(&':') {
        if chars.get(1) != Some(&':') {
            return Err(ParseError);
        }
        i = 2;
        piece = 1;
        compress = Some(1);
    }
    while i < chars.len() {
        if piece == 8 {
            return Err(ParseError);
        }
        if chars[i] == ':' {
            if compress.is_some() {
                return Err(ParseError);
            }
            i += 1;
            piece += 1;
            compress = Some(piece);
            continue;
        }
        let (mut value, mut length) = (0u32, 0);
        while length < 4 && i < chars.len() && chars[i].is_ascii_hexdigit() {
            value = value * 16 + chars[i].to_digit(16).unwrap_or(0);
            i += 1;
            length += 1;
        }
        if i < chars.len() && chars[i] == '.' {
            if length == 0 {
                return Err(ParseError);
            }
            i -= length;
            if piece > 6 {
                return Err(ParseError);
            }
            let mut numbers_seen = 0;
            while i < chars.len() {
                let mut ipv4_piece: Option<u32> = None;
                if numbers_seen > 0 {
                    if chars[i] == '.' && numbers_seen < 4 {
                        i += 1;
                    } else {
                        return Err(ParseError);
                    }
                }
                if i >= chars.len() || !chars[i].is_ascii_digit() {
                    return Err(ParseError);
                }
                while i < chars.len() && chars[i].is_ascii_digit() {
                    let number = chars[i].to_digit(10).unwrap_or(0);
                    ipv4_piece = match ipv4_piece {
                        None => Some(number),
                        Some(0) => return Err(ParseError),
                        Some(existing) => Some(existing * 10 + number),
                    };
                    if ipv4_piece.is_some_and(|p| p > 255) {
                        return Err(ParseError);
                    }
                    i += 1;
                }
                address[piece] = (u32::from(address[piece]) * 0x100 + ipv4_piece.unwrap_or(0)) as u16;
                numbers_seen += 1;
                if numbers_seen == 2 || numbers_seen == 4 {
                    piece += 1;
                }
            }
            if numbers_seen != 4 {
                return Err(ParseError);
            }
            break;
        }
        if i < chars.len() && chars[i] == ':' {
            i += 1;
            if i >= chars.len() {
                return Err(ParseError);
            }
        } else if i < chars.len() {
            return Err(ParseError);
        }
        address[piece] = value as u16;
        piece += 1;
    }
    match compress {
        Some(compress) => {
            let mut swaps = piece - compress;
            piece = 7;
            while piece != 0 && swaps > 0 {
                address.swap(piece, compress + swaps - 1);
                piece -= 1;
                swaps -= 1;
            }
        }
        None if piece != 8 => return Err(ParseError),
        None => {}
    }
    Ok(address)
}
