//! Character references (`&amp;`, `&#8217;`, `&#x2019;`) as the HTML
//! tokenizer's character reference state decodes them: the longest named
//! reference that matches, legacy names without `;`, and numeric
//! references with the spec's replacements.

use super::entity_table::NAMED;

/// Longest named reference, in bytes after the `&`.
const LONGEST_NAME: usize = 32;

/// Decodes the character references in text content.
pub fn decode_html_entities(text: &str) -> String {
    decode(text, false)
}

/// Decodes the character references in an attribute value, where a named
/// reference without `;` followed by `=` or an alphanumeric stays as written
/// (`href="?a=1&copy=2"` keeps `&copy`).
pub fn decode_attribute_value(text: &str) -> String {
    decode(text, true)
}

fn decode(text: &str, in_attribute: bool) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        match reference(after, in_attribute) {
            Some((decoded, used)) => {
                out.push_str(&decoded);
                rest = &after[used..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text a reference right after `&` stands for, and how many bytes it used.
fn reference(after: &str, in_attribute: bool) -> Option<(String, usize)> {
    if let Some(numeric) = after.strip_prefix('#') {
        return numeric_reference(numeric).map(|(text, used)| (text, used + 1));
    }
    let candidate_len = after
        .char_indices()
        .take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == ';')
        .take(LONGEST_NAME)
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    // The longest name in the table that `after` starts with.
    for len in (1..=candidate_len).rev() {
        let name = &after[..len];
        let Ok(index) = NAMED.binary_search_by(|(entry, _)| entry.cmp(&name)) else { continue };
        if !name.ends_with(';') && in_attribute {
            let next = after[len..].chars().next();
            if next.is_some_and(|c| c == '=' || c.is_ascii_alphanumeric()) {
                return None;
            }
        }
        return Some((NAMED[index].1.to_string(), len));
    }
    None
}

/// Windows-1252 meanings the spec gives numeric references 0x80..=0x9F.
const C1_REPLACEMENTS: [(u32, char); 27] = [
    (0x80, '\u{20AC}'), (0x82, '\u{201A}'), (0x83, '\u{0192}'), (0x84, '\u{201E}'), (0x85, '\u{2026}'),
    (0x86, '\u{2020}'), (0x87, '\u{2021}'), (0x88, '\u{02C6}'), (0x89, '\u{2030}'), (0x8A, '\u{0160}'),
    (0x8B, '\u{2039}'), (0x8C, '\u{0152}'), (0x8E, '\u{017D}'), (0x91, '\u{2018}'), (0x92, '\u{2019}'),
    (0x93, '\u{201C}'), (0x94, '\u{201D}'), (0x95, '\u{2022}'), (0x96, '\u{2013}'), (0x97, '\u{2014}'),
    (0x98, '\u{02DC}'), (0x99, '\u{2122}'), (0x9A, '\u{0161}'), (0x9B, '\u{203A}'), (0x9C, '\u{0153}'),
    (0x9E, '\u{017E}'), (0x9F, '\u{0178}'),
];

/// After `&#`: decimal or `x`/`X` hexadecimal digits, `;` optional.
fn numeric_reference(numeric: &str) -> Option<(String, usize)> {
    let (digits_start, radix) = match numeric.as_bytes().first() {
        Some(b'x' | b'X') => (1, 16),
        _ => (0, 10),
    };
    let digits: &str = &numeric[digits_start..];
    let digit_len = digits.chars().take_while(|c| c.is_digit(radix)).count();
    if digit_len == 0 {
        return None;
    }
    let value = u32::from_str_radix(&digits[..digit_len.min(8)], radix).unwrap_or(u32::MAX);
    let value = if digit_len > 8 { u32::MAX } else { value };
    let mut used = digits_start + digit_len;
    if numeric[used..].starts_with(';') {
        used += 1;
    }
    let character = match value {
        0 | 0xD800..=0xDFFF | 0x110000.. => '\u{FFFD}',
        0x80..=0x9F => C1_REPLACEMENTS.iter().find(|(code, _)| *code == value).map(|(_, c)| *c).unwrap_or(char::from_u32(value)?),
        other => char::from_u32(other).unwrap_or('\u{FFFD}'),
    };
    Some((character.to_string(), used))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_references_decode_by_longest_match() {
        assert_eq!(decode_html_entities("You&rsquo;re &amp; &copy; &notin; &notit;"), "You\u{2019}re & \u{a9} \u{2209} \u{ac}it;");
        assert_eq!(decode_html_entities("&unknown; & stays"), "&unknown; & stays");
        assert_eq!(decode_html_entities("&lt&gt"), "<>");
        assert_eq!(decode_html_entities("&NotNestedGreaterGreater;"), "\u{2AA2}\u{338}");
    }

    #[test]
    fn numeric_references_follow_the_spec() {
        assert_eq!(decode_html_entities("&#8217;&#x2019;&#X2019"), "\u{2019}\u{2019}\u{2019}");
        assert_eq!(decode_html_entities("&#0;&#xD800;&#x110000;"), "\u{FFFD}\u{FFFD}\u{FFFD}");
        assert_eq!(decode_html_entities("&#150;&#x80;"), "\u{2013}\u{20AC}");
        assert_eq!(decode_html_entities("&#;&#x;"), "&#;&#x;");
    }

    #[test]
    fn attributes_keep_legacy_names_before_equals() {
        assert_eq!(decode_attribute_value("?a=1&copy=2&amp;b"), "?a=1&copy=2&b");
        assert_eq!(decode_attribute_value("&copy;2024"), "\u{a9}2024");
    }
}
