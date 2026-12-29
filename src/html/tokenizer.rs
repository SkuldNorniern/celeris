//! Splits markup into tags, text and comments as the HTML standard does. What an element holds
//! can change how its content is read, so the tree builder asks for raw text itself.

use super::entities::{decode_attribute_value, decode_html_entities};
use crate::dom::Attribute;

#[derive(Debug, PartialEq)]
pub struct Tag {
    pub name: String,
    pub attributes: Vec<Attribute>,
    pub self_closing: bool,
}

#[derive(Debug, PartialEq)]
pub enum Token {
    Start(Tag),
    End(String),
    Text(String),
    Comment(String),
    /// What stands between `<!doctype` and `>`.
    Doctype(String),
}

/// How an element's content is read when it is text up to the element's end tag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RawText {
    /// With no character references (`<style>`).
    Raw,
    /// With character references (`<title>`).
    Escapable,
    /// A script, which may hold a commented-out script with its own end tag.
    Script,
}

pub struct Tokenizer {
    input: String,
    at: usize,
    /// Names are kept as written and `<![CDATA[` holds text: XML, or SVG and MathML in HTML.
    xml: bool,
    foreign: bool,
}

const fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')
}

impl Tokenizer {
    pub fn new(mut input: String) -> Self {
        if input.contains('\r') {
            input = input.replace("\r\n", "\n").replace('\r', "\n");
        }
        Self { input, at: 0, xml: false, foreign: false }
    }

    pub fn xml(input: String) -> Self {
        Self { xml: true, ..Self::new(input) }
    }

    /// Whether the next token stands inside an SVG or MathML element.
    pub fn set_foreign(&mut self, foreign: bool) {
        self.foreign = foreign;
    }

    fn rest(&self) -> &str {
        &self.input[self.at..]
    }

    fn byte(&self, ahead: usize) -> Option<u8> {
        self.input.as_bytes().get(self.at + ahead).copied()
    }

    /// Whether the `<` that `after` follows begins markup, and not text.
    fn begins_markup(&self, after: Option<u8>) -> bool {
        after.is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'!' | b'/' | b'?') || self.xml && (b == b'_' || b >= 0x80))
    }

    pub fn next_token(&mut self) -> Option<Token> {
        loop {
            let first = self.byte(0)?;
            if first != b'<' || !self.begins_markup(self.byte(1)) {
                return Some(self.text());
            }
            match self.byte(1) {
                Some(b'!') => return Some(self.declaration()),
                Some(b'?') => {
                    self.at += 1;
                    let comment = self.up_to(">");
                    if self.xml {
                        continue;
                    }
                    return Some(Token::Comment(comment));
                }
                Some(b'/') => {
                    let begins = self.byte(2);
                    if begins == Some(b'>') {
                        self.at += 3;
                        continue;
                    }
                    if begins.is_none() {
                        self.at += 2;
                        return Some(Token::Text("</".into()));
                    }
                    self.at += 2;
                    if !begins.is_some_and(|b| b.is_ascii_alphabetic() || self.xml) {
                        return Some(Token::Comment(self.up_to(">")));
                    }
                    match self.tag() {
                        Some(tag) => return Some(Token::End(tag.name)),
                        None => self.at = self.input.len(),
                    }
                }
                _ => {
                    self.at += 1;
                    match self.tag() {
                        Some(tag) => return Some(Token::Start(tag)),
                        None => self.at = self.input.len(),
                    }
                }
            }
        }
    }

    /// The text before `end`, or all that is left; goes past `end`.
    fn up_to(&mut self, end: &str) -> String {
        let rest = self.rest();
        let (text, used) = match rest.find(end) {
            Some(at) => (rest[..at].to_string(), at + end.len()),
            None => (rest.to_string(), rest.len()),
        };
        self.at += used;
        text
    }

    fn text(&mut self) -> Token {
        let start = self.at;
        let mut from = start + 1;
        let end = loop {
            // The first character is text whatever it is; from there up to a `<` that begins markup.
            let Some(at) = self.input.as_bytes()[from.min(self.input.len())..].iter().position(|b| *b == b'<') else { break self.input.len() };
            let at = from.min(self.input.len()) + at;
            if self.begins_markup(self.input.as_bytes().get(at + 1).copied()) {
                break at;
            }
            from = at + 1;
        };
        self.at = end;
        Token::Text(decode_html_entities(&self.input[start..end]))
    }

    /// `<!` and what it begins.
    fn declaration(&mut self) -> Token {
        self.at += 2;
        let rest = self.rest();
        if rest.starts_with("--") {
            self.at += 2;
            return Token::Comment(self.comment());
        }
        if (self.foreign || self.xml) && rest.starts_with("[CDATA[") {
            self.at += 7;
            return Token::Text(self.up_to("]]>"));
        }
        if rest.get(..7).is_some_and(|word| word.eq_ignore_ascii_case("doctype")) {
            self.at += 7;
            return Token::Doctype(self.up_to(">"));
        }
        Token::Comment(self.up_to(">"))
    }

    fn comment(&mut self) -> String {
        let rest = self.rest();
        // `<!-->` and `<!--->` are empty.
        for short in [">", "->"] {
            if rest.starts_with(short) {
                self.at += short.len();
                return String::new();
            }
        }
        let mut from = 0;
        while let Some(at) = rest[from..].find("--") {
            let at = from + at;
            let after = &rest[at + 2..];
            let used = if after.starts_with('>') {
                1
            } else if after.starts_with("!>") {
                2
            } else {
                from = at + 1;
                continue;
            };
            let text = rest[..at].to_string();
            self.at += at + 2 + used;
            return text;
        }
        self.up_to("-->")
    }

    /// The tag whose name begins here. `None` when the input ends inside it.
    fn tag(&mut self) -> Option<Tag> {
        let bytes = self.input.as_bytes();
        let start = self.at;
        while self.at < bytes.len() && !is_space(bytes[self.at]) && !matches!(bytes[self.at], b'>' | b'/') {
            self.at += 1;
        }
        let mut name = self.input[start..self.at].to_string();
        if !self.xml {
            name.make_ascii_lowercase();
        }
        let mut attributes: Vec<Attribute> = Vec::new();
        loop {
            match self.byte(0)? {
                b'>' => {
                    self.at += 1;
                    return Some(Tag { name, attributes, self_closing: false });
                }
                b'/' if self.byte(1) == Some(b'>') => {
                    self.at += 2;
                    return Some(Tag { name, attributes, self_closing: true });
                }
                b if b == b'/' || is_space(b) => self.at += 1,
                _ => {
                    let attribute = self.attribute()?;
                    // The first of two with one name counts.
                    if !attributes.iter().any(|known| known.name == attribute.name) {
                        attributes.push(attribute);
                    }
                }
            }
        }
    }

    fn attribute(&mut self) -> Option<Attribute> {
        let bytes = self.input.as_bytes();
        let start = self.at;
        // A `=` in front belongs to the name.
        self.at += 1;
        while self.at < bytes.len() && !is_space(bytes[self.at]) && !matches!(bytes[self.at], b'>' | b'/' | b'=') {
            self.at += 1;
        }
        let mut name = self.input[start..self.at].to_string();
        name.make_ascii_lowercase();
        let space = |mut at: usize| {
            while at < bytes.len() && is_space(bytes[at]) {
                at += 1;
            }
            at
        };
        let after = space(self.at);
        if bytes.get(after) != Some(&b'=') {
            return Some(Attribute { name, value: String::new() });
        }
        self.at = space(after + 1);
        let raw = match *bytes.get(self.at)? {
            quote @ (b'"' | b'\'') => {
                let from = self.at + 1;
                let end = from + bytes[from..].iter().position(|b| *b == quote)?;
                self.at = end + 1;
                &self.input[from..end]
            }
            _ => {
                let from = self.at;
                while self.at < bytes.len() && !is_space(bytes[self.at]) && bytes[self.at] != b'>' {
                    self.at += 1;
                }
                &self.input[from..self.at]
            }
        };
        Some(Attribute { name, value: decode_attribute_value(raw) })
    }

    /// The text an element named `name` holds, going past its end tag.
    pub fn raw_text(&mut self, name: &str, how: RawText) -> String {
        let start = self.at;
        let bytes = self.input.as_bytes();
        // Whether `name` stands at `at` as a whole tag name.
        let named = |at: usize, name: &str| {
            bytes.get(at..at + name.len()).is_some_and(|word| word.eq_ignore_ascii_case(name.as_bytes()))
                && bytes.get(at + name.len()).is_none_or(|b| is_space(*b) || matches!(b, b'>' | b'/'))
        };
        // In a script: inside `<!--`, and inside a `<script>` there.
        let (mut commented, mut nested) = (false, false);
        let mut at = start;
        let end = loop {
            match bytes.get(at) {
                None => break None,
                Some(b'<') if bytes.get(at + 1) == Some(&b'/') && named(at + 2, name) => {
                    if !nested {
                        break Some(at);
                    }
                    nested = false;
                    at += 2;
                }
                Some(b'<') if how == RawText::Script && bytes[at..].starts_with(b"<!--") => {
                    commented = true;
                    at += 2;
                }
                Some(b'<') if commented && !nested && named(at + 1, name) => {
                    nested = true;
                    at += 1;
                }
                Some(b'-') if commented && bytes[at..].starts_with(b"-->") => {
                    (commented, nested) = (false, false);
                    at += 3;
                }
                Some(_) => at += 1,
            }
        };
        let text = &self.input[start..end.unwrap_or(bytes.len())];
        let text = if how == RawText::Escapable { decode_html_entities(text) } else { text.to_string() };
        self.at = end.unwrap_or(bytes.len());
        if end.is_some() {
            self.at += 2;
            let _ = self.tag();
        }
        text
    }

    /// Whether anything ahead can be a tag or a comment.
    pub fn has_markup(&self) -> bool {
        self.rest().contains('<')
    }

    /// Everything that is left, as text.
    pub fn plain_text(&mut self) -> String {
        let text = self.rest().to_string();
        self.at = self.input.len();
        text
    }

    /// Goes past one line break, which some elements do not count as content.
    pub fn skip_line_break(&mut self) {
        if self.byte(0) == Some(b'\n') {
            self.at += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(html: &str) -> Vec<Token> {
        let mut tokenizer = Tokenizer::new(html.into());
        std::iter::from_fn(|| tokenizer.next_token()).collect()
    }

    fn start(html: &str) -> (String, Vec<(String, String)>, bool) {
        match tokens(html).into_iter().next() {
            Some(Token::Start(tag)) => (tag.name, tag.attributes.into_iter().map(|a| (a.name, a.value)).collect(), tag.self_closing),
            other => panic!("no start tag in {html}: {other:?}"),
        }
    }

    fn pair(name: &str, value: &str) -> (String, String) {
        (name.into(), value.into())
    }

    #[test]
    fn tag_and_attribute_names_take_odd_characters() {
        assert_eq!(start("<div<div>").0, "div<div");
        assert_eq!(start("<div foo<bar=''>").1, [pair("foo<bar", "")]);
        assert_eq!(start("<div \"foo=''>").1, [pair("\"foo", "")]);
        assert_eq!(start("<div foo=`bar`>").1, [pair("foo", "`bar`")]);
        assert_eq!(start("<DIV ID=a id=b =c>").1, [pair("id", "a"), pair("=c", "")]);
    }

    #[test]
    fn attribute_values_and_slashes() {
        assert_eq!(start("<a href=\"/s?a=1&amp;b=2&#38;c=3\">").1, [pair("href", "/s?a=1&b=2&c=3")]);
        assert_eq!(start("<script src=/s.js></script>").1, [pair("src", "/s.js")]);
        assert_eq!(start("<a / href=x>"), ("a".into(), vec![pair("href", "x")], false));
        assert_eq!(start("<br class=a />"), ("br".into(), vec![pair("class", "a")], true));
        assert_eq!(start("<a b = 'c' d>").1, [pair("b", "c"), pair("d", "")]);
    }

    #[test]
    fn text_keeps_what_begins_no_markup() {
        assert_eq!(tokens("a < b <3 &lt;c"), [Token::Text("a < b <3 <c".into())]);
        assert_eq!(tokens("x</>y</"), [Token::Text("x".into()), Token::Text("y".into()), Token::Text("</".into())]);
        assert_eq!(tokens("a\r\nb\rc"), [Token::Text("a\nb\nc".into())]);
        assert_eq!(tokens("한글<b title='끝"), [Token::Text("한글".into())]);
    }

    #[test]
    fn comments_end_where_the_standard_says() {
        let comment = |text: &str| Token::Comment(text.into());
        assert_eq!(tokens("<!--foo--bar--><!--><!---><!--a--!><?x y><![CDATA[x]]><!x></ x>"), [
            comment("foo--bar"),
            comment(""),
            comment(""),
            comment("a"),
            comment("?x y"),
            comment("[CDATA[x]]"),
            comment("x"),
            comment(" x"),
        ]);
        assert_eq!(tokens("<!DocType html>"), [Token::Doctype(" html".into())]);
        assert_eq!(tokens("<!--a"), [comment("a")]);
    }

    #[test]
    fn raw_text_ends_at_its_own_end_tag() {
        let raw = |html: &str, name: &str, how| {
            let mut tokenizer = Tokenizer::new(html.into());
            let text = tokenizer.raw_text(name, how);
            (text, tokenizer.plain_text())
        };
        assert_eq!(raw("a &amp; <b></titlex></TITLE >c", "title", RawText::Escapable), ("a & <b></titlex>".into(), "c".into()));
        assert_eq!(raw("a &amp;</style>c", "style", RawText::Raw), ("a &amp;".into(), "c".into()));
        assert_eq!(raw("<!--<script>x</script>-->y</script>z", "script", RawText::Script), ("<!--<script>x</script>-->y".into(), "z".into()));
        assert_eq!(raw("<!--x</script>z", "script", RawText::Script), ("<!--x".into(), "z".into()));
        assert_eq!(raw("open", "style", RawText::Raw), ("open".into(), "".into()));
    }
}
