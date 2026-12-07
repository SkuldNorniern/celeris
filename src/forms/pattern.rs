//! A small backtracking matcher for the `pattern` attribute. The attribute must match the whole
//! value. It supports literals, `.`, character classes with ranges and `\d \w \s` (and their
//! negations), groups, alternation and the quantifiers `* + ? {n} {n,} {n,m}`. A pattern this
//! subset cannot parse is ignored, as an invalid `pattern` is in HTML.

#[derive(Debug, Clone)]
enum Re {
    Char(char),
    Any,
    Class { items: Vec<ClassItem>, negated: bool },
    Seq(Vec<Re>),
    Alt(Vec<Re>),
    Repeat { node: Box<Re>, min: usize, max: Option<usize> },
}

#[derive(Debug, Clone)]
enum ClassItem {
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

impl ClassItem {
    fn matches(&self, c: char) -> bool {
        match *self {
            ClassItem::Range(lo, hi) => lo <= c && c <= hi,
            ClassItem::Digit(negated) => c.is_ascii_digit() != negated,
            ClassItem::Word(negated) => (c.is_ascii_alphanumeric() || c == '_') != negated,
            ClassItem::Space(negated) => c.is_whitespace() != negated,
        }
    }
}

/// Whether `value` matches the whole of `pattern`. `None` when the pattern is not supported.
pub fn matches_whole(pattern: &str, value: &str) -> Option<bool> {
    let mut parser = Parser { chars: pattern.chars().collect(), pos: 0 };
    let re = parser.alternation()?;
    if parser.pos != parser.chars.len() {
        return None;
    }
    let text: Vec<char> = value.chars().collect();
    Some(match_node(&re, &text, 0, &mut |end| end == text.len()))
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn alternation(&mut self) -> Option<Re> {
        let mut alts = vec![self.sequence()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            alts.push(self.sequence()?);
        }
        Some(if alts.len() == 1 { alts.pop()? } else { Re::Alt(alts) })
    }

    fn sequence(&mut self) -> Option<Re> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom()?;
            items.push(self.quantified(atom)?);
        }
        Some(Re::Seq(items))
    }

    fn quantified(&mut self, atom: Re) -> Option<Re> {
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                let close = self.chars[self.pos..].iter().position(|&c| c == '}')? + self.pos;
                let body: String = self.chars[self.pos + 1..close].iter().collect();
                self.pos = close;
                let (min, max) = match body.split_once(',') {
                    None => {
                        let n = body.trim().parse().ok()?;
                        (n, Some(n))
                    }
                    Some((lo, hi)) => (lo.trim().parse().ok()?, if hi.trim().is_empty() { None } else { Some(hi.trim().parse().ok()?) }),
                };
                (min, max)
            }
            _ => return Some(atom),
        };
        self.pos += 1;
        // A lazy marker changes which match is found first, not whether the whole value matches.
        if self.peek() == Some('?') {
            self.pos += 1;
        }
        Some(Re::Repeat { node: Box::new(atom), min, max })
    }

    fn atom(&mut self) -> Option<Re> {
        let c = self.peek()?;
        self.pos += 1;
        Some(match c {
            '(' => {
                if self.chars.get(self.pos..self.pos + 2) == Some(&['?', ':']) {
                    self.pos += 2;
                }
                let inner = self.alternation()?;
                if self.peek() != Some(')') {
                    return None;
                }
                self.pos += 1;
                inner
            }
            '[' => self.class()?,
            '.' => Re::Any,
            '^' | '$' => Re::Seq(Vec::new()),
            '\\' => {
                let e = self.peek()?;
                self.pos += 1;
                match escape_class(e) {
                    Some(item) => Re::Class { items: vec![item], negated: false },
                    None => Re::Char(escape_char(e)),
                }
            }
            '*' | '+' | '?' | '{' | ')' | ']' | '}' => return None,
            other => Re::Char(other),
        })
    }

    fn class(&mut self) -> Option<Re> {
        let negated = self.peek() == Some('^');
        if negated {
            self.pos += 1;
        }
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let c = self.peek()?;
            if c == ']' && !first {
                self.pos += 1;
                break;
            }
            first = false;
            self.pos += 1;
            let lo = if c == '\\' {
                let e = self.peek()?;
                self.pos += 1;
                if let Some(item) = escape_class(e) {
                    items.push(item);
                    continue;
                }
                escape_char(e)
            } else {
                c
            };
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&n| n != ']') {
                self.pos += 1;
                let mut hi = self.peek()?;
                self.pos += 1;
                if hi == '\\' {
                    hi = escape_char(self.peek()?);
                    self.pos += 1;
                }
                if hi < lo {
                    return None;
                }
                items.push(ClassItem::Range(lo, hi));
            } else {
                items.push(ClassItem::Range(lo, lo));
            }
        }
        Some(Re::Class { items, negated })
    }
}

fn escape_class(e: char) -> Option<ClassItem> {
    Some(match e {
        'd' => ClassItem::Digit(false),
        'D' => ClassItem::Digit(true),
        'w' => ClassItem::Word(false),
        'W' => ClassItem::Word(true),
        's' => ClassItem::Space(false),
        'S' => ClassItem::Space(true),
        _ => return None,
    })
}

fn escape_char(e: char) -> char {
    match e {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        'f' => '\u{c}',
        'v' => '\u{b}',
        other => other,
    }
}

/// Matches `re` at `i` and calls `k` with each end position it can reach, until `k` accepts one.
fn match_node(re: &Re, s: &[char], i: usize, k: &mut dyn FnMut(usize) -> bool) -> bool {
    match re {
        Re::Char(c) => i < s.len() && s[i] == *c && k(i + 1),
        Re::Any => i < s.len() && k(i + 1),
        Re::Class { items, negated } => i < s.len() && (items.iter().any(|item| item.matches(s[i])) != *negated) && k(i + 1),
        Re::Seq(items) => match_seq(items, s, i, k),
        Re::Alt(alts) => alts.iter().any(|alt| match_node(alt, s, i, k)),
        Re::Repeat { node, min, max } => match_repeat(node, *min, *max, 0, s, i, k),
    }
}

fn match_seq(items: &[Re], s: &[char], i: usize, k: &mut dyn FnMut(usize) -> bool) -> bool {
    match items.split_first() {
        None => k(i),
        Some((first, rest)) => match_node(first, s, i, &mut |j| match_seq(rest, s, j, k)),
    }
}

fn match_repeat(node: &Re, min: usize, max: Option<usize>, count: usize, s: &[char], i: usize, k: &mut dyn FnMut(usize) -> bool) -> bool {
    if max.is_none_or(|m| count < m)
        && match_node(node, s, i, &mut |j| (j > i || count < min) && match_repeat(node, min, max, count + 1, s, j, k))
    {
        return true;
    }
    count >= min && k(i)
}

#[cfg(test)]
mod tests {
    use super::matches_whole;

    #[test]
    fn matches_the_whole_value_only() {
        assert_eq!(matches_whole("[a-z]{3}", "abc"), Some(true));
        assert_eq!(matches_whole("[a-z]{3}", "abcd"), Some(false));
        assert_eq!(matches_whole("\\d+-\\d{2,}", "12-345"), Some(true));
        assert_eq!(matches_whole("\\d+-\\d{2,}", "12-3"), Some(false));
        assert_eq!(matches_whole("(?:ab|cd)+x?", "abcdab"), Some(true));
        assert_eq!(matches_whole("[^0-9]*", "abc"), Some(true));
        assert_eq!(matches_whole("[^0-9]*", "a1"), Some(false));
        assert_eq!(matches_whole("a(b", "ab"), None);
    }
}
