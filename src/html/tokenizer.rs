use crate::dom::Attribute;

#[derive(Debug, PartialEq)]
pub enum Token {
    StartTag {
        name: String,
        attributes: Vec<Attribute>,
        self_closing: bool,
        namespace: Option<String>,
    },
    EndTag {
        name: String,
        namespace: Option<String>,
    },
    Text(String),
    Comment(String),
    Doctype {
        name: Option<String>,
        public_id: Option<String>,
        system_id: Option<String>,
        force_quirks: bool,
    },
    CData(String), // For SVG/MathML
    ProcessingInstruction {
        target: String,
        data: String,
    },
    CharacterReference(String), // &#123; or &amp;
    EntityReference(String), // &amp;
}

pub struct Tokenizer {
    input: Vec<char>,
    position: usize,
    pending_text: Option<String>,
    /// Whether the document runs scripts: then `<noscript>` holds text.
    scripting: bool,
}

/// How an element's content is tokenized after its start tag.
enum TextContent {
    /// Text up to the end tag, with no character references (`<style>`).
    Raw,
    /// Text up to the end tag, with character references (`<title>`).
    Escapable,
}

impl Tokenizer {
    pub fn new(input: String) -> Self {
        Self {
            input: input.chars().collect(),
            position: 0,
            pending_text: None,
            scripting: true,
        }
    }

    /// Scripting on (the default) makes `<noscript>` content plain text, as
    /// a browser that runs scripts parses it.
    pub fn set_scripting(&mut self, scripting: bool) {
        self.scripting = scripting;
    }

    fn text_content(&self, tag: &str) -> Option<TextContent> {
        match tag {
            "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" => Some(TextContent::Raw),
            "noscript" if self.scripting => Some(TextContent::Raw),
            "title" | "textarea" => Some(TextContent::Escapable),
            _ => None,
        }
    }

    pub fn next_token(&mut self) -> Option<Token> {
        // If we have pending text from a script/style tag, return it first
        if let Some(text) = self.pending_text.take() {
            return Some(Token::Text(text));
        }

        // Whitespace is text too: it separates words across inline elements.
        if self.position >= self.input.len() {
            return None;
        }

        match self.current_char() {
            '<' => {
                self.position += 1;
                match self.current_char() {
                    '!' => self.consume_comment_or_doctype(),
                    '/' => self.consume_end_tag(),
                    '?' => Some(self.consume_bogus_comment()),
                    _ => self.consume_start_tag(),
                }
            }
            _ => self.consume_text(),
        }
    }

    fn consume_start_tag(&mut self) -> Option<Token> {
        let mut name = String::new();
        let mut attributes = Vec::new();

        // Parse tag name
        while !self.eof() && !self.current_char().is_whitespace() && self.current_char() != '>' && self.current_char() != '/' {
            name.push(self.consume_char());
        }

        // Parse attributes
        self.consume_whitespace();
        while !self.eof() && self.current_char() != '>' {
            // Handle self-closing tag marker (/>)
            if self.current_char() == '/' {
                self.position += 1;
                // Only "/>" closes the tag; a stray '/' is ignored and attributes continue
                if self.eof() || self.current_char() == '>' {
                    break;
                }
                self.consume_whitespace();
                continue;
            }
            
            if let Some(attr) = self.consume_attribute() {
                attributes.push(attr);
            }
            self.consume_whitespace();
        }

        // Consume '>'
        if !self.eof() && self.current_char() == '>' {
            self.position += 1;
        }

        // Determine namespace based on tag name and context
        let namespace = self.determine_namespace(&name);

        // Check if self-closing (ends with />)
        let self_closing = self.peek_back(2) == Some('/') && self.peek_back(1) == Some('>');

        // Elements whose content is text, not markup (in HTML; SVG and
        // MathML elements of the same names hold markup).
        let tag_lower = name.to_lowercase();
        let content = if namespace.is_none() && !self_closing { self.text_content(&tag_lower) } else { None };
        if let Some(content) = content
            && let Some(text) = self.consume_raw_text(&tag_lower)
        {
            self.pending_text = Some(match content {
                TextContent::Raw => text,
                TextContent::Escapable => super::entities::decode_html_entities(&text),
            });
        }

        Some(Token::StartTag {
            name,
            attributes,
            self_closing,
            namespace,
        })
    }

    fn consume_end_tag(&mut self) -> Option<Token> {
        self.position += 1; // Consume '/'
        let mut name = String::new();

        while !self.eof() && self.current_char() != '>' {
            name.push(self.consume_char());
        }

        // Consume '>'
        if !self.eof() {
            self.position += 1;
        }

        let namespace = self.determine_namespace(&name);

        Some(Token::EndTag { name, namespace })
    }

    fn consume_text(&mut self) -> Option<Token> {
        let mut text = String::new();

        while !self.eof() && self.current_char() != '<' {
            text.push(self.consume_char());
        }

        if text.is_empty() {
            None
        } else {
            // Character references belong to the text itself; raw script
            // and style content arrives through `pending_text` untouched.
            Some(Token::Text(super::entities::decode_html_entities(&text)))
        }
    }

    fn consume_attribute(&mut self) -> Option<Attribute> {
        let mut name = String::new();

        // Parse attribute name (stop at '/' for self-closing tags)
        while !self.eof()
            && !self.current_char().is_whitespace()
            && self.current_char() != '='
            && self.current_char() != '>'
            && self.current_char() != '/'
        {
            name.push(self.consume_char());
        }

        // Empty name means we hit '/' or '>' immediately
        if name.is_empty() {
            return None;
        }
        let name = crate::dom::attribute_name(&name).into_owned();

        self.consume_whitespace();

        // Check for '='
        if self.current_char() != '=' {
            return Some(Attribute {
                name,
                value: String::new(),
            });
        }

        self.position += 1; // Consume '='
        self.consume_whitespace();

        // Parse attribute value
        let value = if self.current_char() == '"' || self.current_char() == '\'' {
            let quote = self.consume_char();
            let mut value = String::new();
            while !self.eof() && self.current_char() != quote {
                value.push(self.consume_char());
            }
            if !self.eof() {
                self.position += 1; // Consume closing quote
            }
            value
        } else {
            let mut value = String::new();
            // Unquoted values end only at whitespace or '>'; '/' is part of the value (src=/a.js)
            while !self.eof() && !self.current_char().is_whitespace() && self.current_char() != '>'
            {
                value.push(self.consume_char());
            }
            value
        };

        // Character references mean the same in attributes as in text:
        // `href="?a=1&amp;b=2"` is the URL `?a=1&b=2`.
        let value = super::entities::decode_attribute_value(&value);
        Some(Attribute { name, value })
    }

    fn consume_comment_or_doctype(&mut self) -> Option<Token> {
        self.position += 1; // Consume '!'
        if self.current_char() == '-' && self.peek_char() == '-' {
            self.position += 2; // Consume '--'
            self.consume_comment()
        } else if self.current_char() == '[' {
            let cdata_check = self.peek_chars(6);
            if cdata_check == Some("CDATA[".to_string()) {
                self.position += 6; // Consume "CDATA["
                self.consume_cdata()
            } else {
                self.consume_doctype()
            }
        } else if self.current_char() == 'D' || self.current_char() == 'd' {
            self.consume_doctype()
        } else {
            Some(self.consume_bogus_comment())
        }
    }

    /// `<?...>` and `<!...>` that is neither: a comment up to the next `>`.
    fn consume_bogus_comment(&mut self) -> Token {
        let mut content = String::new();
        while !self.eof() && self.current_char() != '>' {
            content.push(self.consume_char());
        }
        self.position += 1;
        Token::Comment(content)
    }

    fn consume_comment(&mut self) -> Option<Token> {
        let mut content = String::new();

        while !self.eof() {
            if self.current_char() == '-' && self.peek_char() == '-' && self.peek_next_char() == '>'
            {
                self.position += 3; // Consume '-->'
                break;
            }
            content.push(self.consume_char());
        }

        Some(Token::Comment(content))
    }

    fn consume_doctype(&mut self) -> Option<Token> {
        let mut content = String::new();

        while !self.eof() && self.current_char() != '>' {
            content.push(self.consume_char());
        }

        if !self.eof() {
            self.position += 1; // Consume '>'
        }

        Some(Token::Doctype {
            name: Some(content),
            public_id: None,
            system_id: None,
            force_quirks: false,
        })
    }

    fn consume_whitespace(&mut self) {
        while !self.eof() && self.current_char().is_whitespace() {
            self.position += 1;
        }
    }

    fn current_char(&self) -> char {
        self.input.get(self.position).copied().unwrap_or('\0')
    }

    fn peek_char(&self) -> char {
        self.input.get(self.position + 1).copied().unwrap_or('\0')
    }

    fn peek_next_char(&self) -> char {
        self.input.get(self.position + 2).copied().unwrap_or('\0')
    }

    fn consume_char(&mut self) -> char {
        let c = self.current_char();
        self.position += 1;
        c
    }

    fn eof(&self) -> bool {
        self.position >= self.input.len()
    }

    // Consume raw text content for <script> and <style> tags until their closing tag
    fn consume_raw_text(&mut self, tag_name: &str) -> Option<String> {
        let mut content = String::new();
        let closing: Vec<char> = format!("</{tag_name}").chars().collect();

        while !self.eof() {
            // The end tag is `</name` followed by whitespace, `/` or `>`;
            // it is left for the normal flow.
            let end = self.position + closing.len();
            if end <= self.input.len()
                && self.input[self.position..end].iter().zip(&closing).all(|(a, b)| a.to_ascii_lowercase() == *b)
                && matches!(self.input.get(end), None | Some('>' | '/' | ' ' | '\t' | '\n' | '\r' | '\u{c}'))
            {
                break;
            }
            content.push(self.consume_char());
        }

        if content.is_empty() {
            None
        } else {
            Some(content)
        }
    }

    fn peek_next(&self) -> Option<char> {
        if self.position + 1 < self.input.len() {
            Some(self.input[self.position + 1])
        } else {
            None
        }
    }

    fn peek_back(&self, offset: usize) -> Option<char> {
        if self.position >= offset {
            Some(self.input[self.position - offset])
        } else {
            None
        }
    }

    fn peek_chars(&self, count: usize) -> Option<String> {
        if self.position + count <= self.input.len() {
            Some(self.input[self.position..self.position + count].iter().collect())
        } else {
            None
        }
    }

    fn consume_cdata(&mut self) -> Option<Token> {
        let mut content = String::new();
        while !self.eof() {
            if self.position + 2 < self.input.len() &&
               self.input[self.position] == ']' &&
               self.input[self.position + 1] == ']' &&
               self.input[self.position + 2] == '>' {
                self.position += 3; // consume "]]>"
                break;
            }
            content.push(self.consume_char());
        }

        Some(Token::CData(content))
    }

    fn determine_namespace(&self, tag_name: &str) -> Option<String> {
        let tag_lower = tag_name.to_lowercase();
        match tag_lower.as_str() {
            // SVG elements
            "svg" | "g" | "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon"
            | "text" | "tspan" | "textpath" | "defs" | "use" | "symbol" | "marker" | "pattern"
            | "lineargradient" | "radialgradient" | "stop" | "clippath" | "mask" | "filter"
            | "feblend" | "fecolormatrix" | "fecomponenttransfer" | "fecomposite" | "feconvolvematrix"
            | "fediffuselighting" | "fedisplacementmap" | "fedistantlight" | "fedropshadow"
            | "feflood" | "fefunca" | "fefuncb" | "fefuncg" | "fefuncr" | "fegaussianblur"
            | "feimage" | "femerge" | "femergenode" | "femorphology" | "feoffset" | "fepointlight"
            | "fespecularlighting" | "fespotlight" | "fetile" | "feturbulence" => Some("svg".to_string()),

            // MathML elements
            "math" | "mi" | "mn" | "mo" | "ms" | "mtext" | "mspace" | "msline" | "mrow" | "mfrac"
            | "msqrt" | "mroot" | "mstyle" | "merror" | "mpadded" | "mphantom" | "mfenced" | "menclose"
            | "msub" | "msup" | "msubsup" | "munder" | "mover" | "munderover" | "mmultiscripts"
            | "mtable" | "mtr" | "mtd" | "maligngroup" | "malignmark" | "maction" | "mstack" | "mlongdiv"
            | "msgroup" | "msrow" | "mscarries" | "mscarry" | "msline" => Some("mathml".to_string()),

            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_start_tag(html: &str) -> (Vec<(String, String)>, bool) {
        let mut tokenizer = Tokenizer::new(html.to_string());
        while let Some(token) = tokenizer.next_token() {
            if let Token::StartTag { attributes, self_closing, .. } = token {
                let attrs = attributes.into_iter().map(|a| (a.name, a.value)).collect();
                return (attrs, self_closing);
            }
        }
        panic!("no start tag in {html}");
    }

    #[test]
    fn svg_and_math_children_are_markup_not_raw_source_text() {
        let mut tokenizer=Tokenizer::new("<svg><path d='M0 0' /><text>Label</text></svg><math><mi>x</mi></math><p>After</p>".into());
        let mut starts=Vec::new();
        let mut texts=Vec::new();
        while let Some(token)=tokenizer.next_token() {
            match token {
                Token::StartTag{name,..} => starts.push(name),
                Token::Text(text) => texts.push(text),
                _=>(),
            }
        }
        assert_eq!(starts,["svg","path","text","math","mi","p"]);
        assert_eq!(texts,["Label","x","After"]);
    }

    #[test]
    fn attribute_values_decode_character_references() {
        let (attrs, _) = first_start_tag("<a href=\"/s?a=1&amp;b=2&#38;c=3\">");
        assert_eq!(attrs, [("href".to_string(), "/s?a=1&b=2&c=3".to_string())]);
    }

    #[test]
    fn unquoted_value_keeps_slashes() {
        let (attrs, _) = first_start_tag("<script src=/s.js></script>");
        assert_eq!(attrs, [("src".to_string(), "/s.js".to_string())]);
    }

    #[test]
    fn stray_slash_does_not_drop_attributes() {
        let (attrs, self_closing) = first_start_tag("<a / href=x>");
        assert_eq!(attrs, [("href".to_string(), "x".to_string())]);
        assert!(!self_closing);
    }

    #[test]
    fn slash_gt_is_self_closing() {
        let (attrs, self_closing) = first_start_tag("<br class=a />");
        assert_eq!(attrs, [("class".to_string(), "a".to_string())]);
        assert!(self_closing);
    }

    fn texts(html: &str, scripting: bool) -> Vec<String> {
        let mut tokenizer = Tokenizer::new(html.to_string());
        tokenizer.set_scripting(scripting);
        let mut out = Vec::new();
        while let Some(token) = tokenizer.next_token() {
            match token {
                Token::StartTag { name, .. } => out.push(format!("<{name}>")),
                Token::EndTag { name, .. } => out.push(format!("</{name}>")),
                Token::Text(text) => out.push(text),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn noscript_holds_text_when_scripts_run() {
        let html = "<noscript><style>body{display:none}</style></noscript>";
        assert_eq!(texts(html, true), ["<noscript>", "<style>body{display:none}</style>", "</noscript>"]);
        assert_eq!(texts(html, false), ["<noscript>", "<style>", "body{display:none}", "</style>", "</noscript>"]);
    }

    #[test]
    fn title_and_textarea_decode_references_but_keep_tags_as_text() {
        assert_eq!(texts("<title>a &amp; <b>b</title>", true), ["<title>", "a & <b>b", "</title>"]);
        assert_eq!(texts("<textarea>x</textareax></textarea >", true), ["<textarea>", "x</textareax>", "</textarea >"]);
    }
}
