use super::selector::{Selector, SelectorComponent};
use super::{Color, Declaration, Rule, StyleSheet, Unit, Value};

pub struct CssParser {
    input: String,
    position: usize,
    function_depth: usize,
    media_depth: usize,
    /// Style rules nested in the rule just parsed, flattened, waiting to be
    /// added after it (see `take_nested`).
    nested: Vec<Rule>,
}

/// Splits a selector list at its top-level commas (not those inside `()`).
pub(crate) fn split_top_commas(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for c in text.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(current.trim().to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

/// Whether `text` is a whole selector list with nothing in it browsers do not know.
pub(crate) fn valid_selectors(text: &str) -> bool {
    let mut parser = CssParser::new(text.to_string());
    let parsed = parser.parse_selectors();
    parser.consume_whitespace();
    parser.eof() && !text.trim_end().ends_with(',') && parsed.is_some_and(|list| known(&list))
}

/// The first selector of `text`.
pub(crate) fn selector_of(text: &str) -> Option<Selector> {
    CssParser::new(text.to_string()).parse_selectors().and_then(|list| list.into_iter().next())
}

fn known(selectors: &[Selector]) -> bool {
    selectors.iter().all(|selector| selector.components.iter().all(SelectorComponent::is_known))
}

/// The selector list a nested rule means under `parent`: `&` stands for the
/// parent; without `&` the child is a compound of it (`:hover`, `[x]`), a
/// combinator child, or a descendant.
fn compose_selectors(parent: &str, child: &str) -> String {
    let mut out = Vec::new();
    for p in split_top_commas(parent) {
        for c in split_top_commas(child) {
            if c.contains('&') {
                out.push(c.replace('&', &p));
            } else if c.starts_with(':') || c.starts_with('[') {
                out.push(format!("{p}{c}"));
            } else {
                out.push(format!("{p} {c}"));
            }
        }
    }
    out.join(", ")
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn long_strings_comments_and_lists_do_not_end_the_sheet_early() {
        let long = "A".repeat(30_000);
        let css = format!("@font-face {{ src: url(\"data:font/woff;base64,{long}\") }} .a {{ color: red }} /* {long} */ .b {{ background: url(data:image/png;base64,{long}); width: 1px }} .c {{ content: \"x\" }}");
        let sheet = CssParser::new(css).parse();
        assert_eq!(sheet.rules().len(), 4);
        let frames: String = (0..=200).map(|i| format!("{}% {{ top: {i}px }}", i as f32 / 2.0)).collect();
        let sheet = CssParser::new(format!("@keyframes k {{ {frames} }} .d {{ color: red }}")).parse();
        assert_eq!(sheet.rules().len(), 2);
    }

    #[test]
    fn hex_alpha_colors_use_shared_validation_and_keep_following_declarations() {
        let sheet = CssParser::new("p{color:#0f08;background-color:#11223344} a{color:#fffx;width:12px}".into()).parse();
        let Rule::StyleRule { declarations, .. } = &sheet.rules()[0] else { panic!("style") };
        assert_eq!(declarations[0].value, Value::Color(Color::new(0,255,0,136)));
        assert_eq!(declarations[1].value, Value::Color(Color::new(17,34,51,68)));
        let Rule::StyleRule { declarations, .. } = &sheet.rules()[1] else { panic!("style") };
        assert!(!declarations.iter().any(|d| d.property == "color"));
        assert!(declarations.iter().any(|d| d.property == "width"));
    }

    #[test]
    fn nested_functions_keep_all_arguments_and_following_declarations() {
        let mut parser = CssParser::new("a { width: calc(100% - max(2px, 3px)); opacity: .5; margin-left: -2px; background: url(data:image/svg+xml;base64,AAA); color: red } b { display: block }".into());
        let sheet = parser.parse();
        assert_eq!(sheet.rules().len(), 2);
        let Rule::StyleRule { declarations, .. } = &sheet.rules()[0] else { panic!("style rule") };
        assert_eq!(declarations.len(), 5);
        assert_eq!(declarations[2].value, Value::Length(-2.0, Unit::Px));
        assert!(matches!(&declarations[3].value, Value::Function(name, args) if name == "url" && args == &vec![Value::String("data:image/svg+xml;base64,AAA".into())]));
        assert_eq!(declarations[4].property, "color");
    }

    #[test]
    fn utf8_before_comments_does_not_shift_comment_offsets() {
        let mut parser = CssParser::new("a { content: '한'; /* note */ color: red }".into());
        let sheet = parser.parse();
        let Rule::StyleRule { declarations, .. } = &sheet.rules()[0] else { panic!("style rule") };
        assert_eq!(declarations.len(), 2);
    }

    #[test]
    fn unsupported_selectors_do_not_discard_following_rules() {
        let mut input = String::new();
        for _ in 0..20 { input.push_str("svg|a { content: '}'; color: blue } "); }
        input.push_str("p { color: red }");
        let sheet = CssParser::new(input).parse();
        assert_eq!(sheet.rules().len(), 1);
        let Rule::StyleRule { selectors, .. } = &sheet.rules()[0] else { panic!("style rule") };
        assert_eq!(selectors[0].components, vec![SelectorComponent::Type("p".into())]);
    }

    #[test]
    fn escaped_brackets_do_not_swallow_the_rules_after_them() {
        let sheet = CssParser::new(r".a[%\:has\(\.x]:after{color:red}.b[*|\:has\(\.x\%20]:after{color:red}.c{color:red}".into()).parse();
        assert_eq!(sheet.rules().len(), 2);
    }

    #[test]
    fn names_hold_escapes_and_any_letters() {
        let of = |css: &str| {
            let sheet = CssParser::new(format!("{css} {{ color: red }}")).parse();
            let Some(Rule::StyleRule { selectors, .. }) = sheet.rules().first().cloned() else { panic!("{css}") };
            selectors[0].components.clone()
        };
        let class = |name: &str| vec![SelectorComponent::Class(name.into())];
        assert_eq!(of(".\u{66a0}1"), class("\u{66a0}1"));
        assert_eq!(of(r".\32 xl\:w"), class("2xl:w"));
        assert_eq!(of(r".a\00003Ab"), class("a:b"));
        assert_eq!(of("_x"), vec![SelectorComponent::Type("_x".into())]);
        CssParser::new("\\".into()).parse();
        CssParser::new(".a \\".into()).parse();
    }

    #[test]
    fn media_rule_recovers_after_an_unsupported_child() {
        let sheet = CssParser::new("@media screen { svg|a { color: blue } p { color: red } } h1 { color: black }".into()).parse();
        assert_eq!(sheet.rules().len(), 2);
        let Rule::AtRule(super::super::AtRule::Media { rules, .. }) = &sheet.rules()[0] else { panic!("media rule") };
        assert_eq!(rules.len(), 1);
    }

    #[test]
    fn parentless_nested_selectors_are_skipped_without_losing_rules() {
        let sheet = CssParser::new("&.x, .x { color: red } p { color: blue }".into()).parse();
        assert_eq!(sheet.rules().len(), 1);
    }

    #[test]
    fn sass_use_statements_are_dropped_without_losing_rules() {
        let sheet = CssParser::new("@use postcss-pxtorem; p { color: red } @USE 'theme' as t; a { color: blue }".into()).parse();
        assert_eq!(sheet.rules().len(), 2);
    }

    #[test]
    fn nested_style_rules_flatten_against_their_parent() {
        let sheet = CssParser::new(".card { color: red; &:hover { color: blue } .title { font-weight: bold } & .x { margin: 0 } }".into()).parse();
        assert_eq!(sheet.rules().len(), 4);
        for rule in sheet.rules() {
            let Rule::StyleRule { declarations, .. } = rule else { panic!("style rule") };
            assert_eq!(declarations.len(), 1);
        }
        let sheet = CssParser::new(".a { .b { .c { color: red } } }".into()).parse();
        assert_eq!(sheet.rules().len(), 3);
        let Rule::StyleRule { selectors, .. } = &sheet.rules()[2] else { panic!("style rule") };
        assert_eq!(selectors.len(), 1);
    }

    #[test]
    fn large_sheets_keep_every_rule_and_vendor_keyframes_parse() {
        let many: String = (0..12_000).map(|i| format!(".r{i} {{ color: red }}\n")).collect();
        let sheet = CssParser::new(many).parse();
        assert_eq!(sheet.rules().len(), 12_000, "no rule cap drops rules past 10000");
        let sheet = CssParser::new("@-webkit-keyframes spin { to { opacity: 1 } }".into()).parse();
        assert!(matches!(sheet.rules().first(), Some(Rule::AtRule(super::super::AtRule::Keyframes { .. }))));
    }

    #[test]
    fn attribute_case_flag_compares_ignoring_case() {
        let dom = crate::html::parser::Parser::new("<p data-x='ABC' id='a'></p><p data-x='ABD' id='b'></p>".into()).parse();
        let sheet = CssParser::new("[data-x=abc i] { color: red }".into()).parse();
        let styled = crate::css::style::StyleEngine::new(sheet).apply_styles(&dom.root().expect("root").children()[0].children()[1]);
        let first = styled.child(styled.node.children()[0].clone());
        let second = styled.child(styled.node.children()[1].clone());
        assert!(first.get_style("color").is_some(), "ABC matches abc with the i flag");
        assert!(second.get_style("color").is_none(), "ABD does not");
    }

    #[test]
    fn keyframes_with_percentage_and_list_selectors_parse() {
        let sheet = CssParser::new("@keyframes spin { 0%, 50% { opacity: 0 } to { opacity: 1 } }".into()).parse();
        assert_eq!(sheet.rules().len(), 1);
        let Rule::AtRule(super::super::AtRule::Keyframes { keyframes, .. }) = &sheet.rules()[0] else { panic!("keyframes") };
        assert_eq!(keyframes.len(), 2);
        assert_eq!(keyframes[0].selector, "0%, 50%");
    }

    #[test]
    fn large_media_groups_and_selector_lists_keep_their_tail() {
        let selectors = (0..75).map(|i| format!(".item{i}")).collect::<Vec<_>>().join(",");
        let input = format!("@media screen {{ {} }} {selectors} {{ color: red }}", ".item { display: block }".repeat(150));
        let sheet = CssParser::new(input).parse();
        assert_eq!(sheet.rules().len(), 2);
        let Rule::AtRule(super::super::AtRule::Media { rules, .. }) = &sheet.rules()[0] else { panic!("media") };
        assert_eq!(rules.len(), 150);
        let Rule::StyleRule { selectors, .. } = &sheet.rules()[1] else { panic!("style") };
        assert_eq!(selectors.len(), 75);
    }
}

impl CssParser {
    pub fn new(input: String) -> Self {
        Self { input, position: 0, function_depth: 0, media_depth: 0, nested: Vec::new() }
    }

    pub fn parse(&mut self) -> StyleSheet {
        let mut stylesheet = StyleSheet::new();
        let mut skipped = 0;
        while !self.eof() {
            self.consume_whitespace();
            if self.eof() { break; }
            let start = self.position;
            // Preprocessor leftovers (`@use` from Sass) are not CSS: dropped silently.
            if self.input.get(start..).unwrap_or("").get(..4).is_some_and(|s| s.eq_ignore_ascii_case("@use")) {
                self.skip_at_rule();
                if self.position == start {
                    self.next_char();
                }
                continue;
            }
            // A nested-style selector with no parent (`&.x`) means `:scope`, which
            // matches nothing in a document's stylesheet: skipped without a warning.
            if self.input.get(start..).unwrap_or("").starts_with('&') {
                self.skip_rule();
                if self.position == start {
                    self.next_char();
                }
                continue;
            }
            if let Some(rule) = self.parse_rule() {
                stylesheet.add_rule(rule);
                for nested in self.take_nested() {
                    stylesheet.add_rule(nested);
                }
            } else {
                skipped += 1;
                if log::log_enabled!(log::Level::Debug) {
                    let snippet: String = self.input.get(start..).unwrap_or("").chars().take(80).collect();
                    log::debug!(target: "css", "Skipped rule: {}", snippet.replace('\n', " "));
                }
                self.position = start;
                self.skip_rule();
            }
            if self.position == start { self.next_char(); }
        }
        if skipped > 0 {
            log::debug!(target: "css", "Skipped {} unsupported or malformed rules; continued parsing", skipped);
        }
        stylesheet
    }

    /// Skip a whole unsupported rule, preserving subsequent rules and strings.
    fn skip_rule(&mut self) {
        let mut braces = 0usize;
        let mut parentheses = 0usize;
        let mut quote = None;
        while !self.eof() {
            let ch = self.peek_char();
            if let Some(delimiter) = quote {
                self.next_char();
                if ch == '\\' && !self.eof() { self.next_char(); }
                else if ch == delimiter { quote = None; }
                continue;
            }
            if self.input[self.position..].starts_with("/*") {
                self.consume_whitespace();
                continue;
            }
            match ch {
                // An escaped bracket is part of a name.
                '\\' => { self.next_char(); if self.eof() { return; } }
                '\'' | '"' => { quote = Some(ch); }
                '(' | '[' => parentheses += 1,
                ')' | ']' => parentheses = parentheses.saturating_sub(1),
                '{' if parentheses == 0 => braces += 1,
                '}' if parentheses == 0 => {
                    if braces == 0 { return; }
                    braces -= 1;
                    self.next_char();
                    if braces == 0 { return; }
                    continue;
                }
                ';' if braces == 0 && parentheses == 0 => { self.next_char(); return; }
                _ => {}
            }
            self.next_char();
        }
    }

    fn parse_rule(&mut self) -> Option<Rule> {
        let start_pos = self.position;
        log::trace!(target: "css", "parse_rule: position={}, peek='{}'", self.position, self.peek_char());

        // Check for at-rule
        if self.peek_char() == '@' {
            return self.parse_at_rule();
        }

        // Regular style rule
        let prelude_start = self.position;
        let selectors = match self.parse_selectors() {
            Some(s) if !s.is_empty() => s,
            _ => {
                log::trace!(target: "css", "parse_rule: no selectors found, returning None");
                return None;
            }
        };
        let prelude = self.input.get(prelude_start..self.position).unwrap_or("").trim().to_string();
        self.consume_whitespace();

        if !self.expect_char('{') {
            log::trace!(target: "css", "parse_rule: expected '{{', found '{}'", self.peek_char());
            return None;
        }

        // One unknown selector in the list makes the whole rule invalid.
        if prelude.ends_with(',') || !known(&selectors) {
            return None;
        }

        let declarations = self.parse_block_with_nesting(Some(&prelude));

        if !self.expect_char('}') {
            log::trace!(target: "css", "parse_rule: expected '}}', found '{}'", self.peek_char());
            return None;
        }

        log::trace!(target: "css", "parse_rule: successfully parsed rule with {} selectors and {} declarations",
                   selectors.len(), declarations.len());

        // Safety check: ensure we made progress
        // If position didn't advance, we might be stuck - return None to prevent infinite loops
        if self.position == start_pos && !self.eof() {
            log::warn!(target: "css", "parse_rule: no progress made, position stuck at {}", self.position);
            return None;
        }

        Some(Rule::StyleRule {
            selectors,
            declarations,
        })
    }

    /// The style rules nested in the last rule parsed, in order.
    fn take_nested(&mut self) -> Vec<Rule> {
        std::mem::take(&mut self.nested)
    }

    /// A style block: declarations, and nested style rules, which are flattened
    /// against `parent` into `self.nested`. Same stopping rules as
    /// `parse_declarations`.
    fn parse_block_with_nesting(&mut self, parent: Option<&str>) -> Vec<Declaration> {
        let mut declarations = Vec::new();
        let mut iterations = 0;
        const MAX_DECLARATIONS: usize = 10000;
        loop {
            iterations += 1;
            if iterations > MAX_DECLARATIONS {
                break;
            }
            self.consume_whitespace();
            if self.peek_char() == '}' || self.eof() {
                break;
            }
            let start = self.position;
            if self.nested_rule_ahead() {
                self.parse_nested_rule(parent);
            } else if let Some(declaration) = self.parse_declaration() {
                declarations.push(declaration);
            } else if self.position == start && !self.eof() {
                self.next_char();
            }
            self.consume_whitespace();
            if self.peek_char() == ';' {
                self.next_char();
            }
        }
        declarations
    }

    /// Whether a `{` comes before any `;` or `}` from here: a nested rule.
    fn nested_rule_ahead(&self) -> bool {
        for c in self.input.get(self.position..).unwrap_or("").chars() {
            match c {
                '{' => return true,
                ';' | '}' => return false,
                _ => {}
            }
        }
        false
    }

    /// A nested style rule: its selectors composed with `parent`, its block
    /// parsed, and the rule (then its own nested rules) queued in `self.nested`.
    fn parse_nested_rule(&mut self, parent: Option<&str>) {
        let start = self.position;
        while !self.eof() && self.peek_char() != '{' && self.peek_char() != '}' {
            self.next_char();
        }
        let text = self.input.get(start..self.position).unwrap_or("").trim().to_string();
        let composed = match parent {
            Some(p) => compose_selectors(p, &text),
            None => text,
        };
        if !self.expect_char('{') {
            return;
        }
        let saved = std::mem::take(&mut self.nested);
        let declarations = self.parse_block_with_nesting(Some(&composed));
        self.expect_char('}');
        let grandchildren = std::mem::replace(&mut self.nested, saved);
        let selectors = CssParser::new(composed.clone()).parse_selectors().unwrap_or_default();
        if selectors.is_empty() || !known(&selectors) {
            return;
        }
        self.nested.push(Rule::StyleRule { selectors, declarations });
        self.nested.extend(grandchildren);
    }

    fn parse_at_rule(&mut self) -> Option<Rule> {
        self.next_char(); // consume '@'
        let rule_type = self.parse_identifier();

        match rule_type.to_lowercase().as_str() {
            "media" => self.parse_media_rule(),
            "keyframes" | "-webkit-keyframes" | "-moz-keyframes" => self.parse_keyframes_rule(),
            "font-face" => self.parse_font_face_rule(),
            "import" => self.parse_import_rule(),
            "layer" => self.parse_layer_rule(),
            "supports" => self.parse_conditional_group(|condition, rules| super::AtRule::Supports { condition, rules }),
            "container" => self.parse_container_rule(),
            "property" => self.parse_property_rule(),
            _ => {
                self.skip_at_rule();
                None
            }
        }
    }

    /// Skips an at-rule this parser does not model: a statement up to its
    /// `;`, or a block with its braces.
    fn skip_at_rule(&mut self) {
        while !self.eof() {
            match self.peek_char() {
                ';' => {
                    self.next_char();
                    return;
                }
                '{' => {
                    self.skip_to_closing_brace();
                    return;
                }
                '}' => return,
                _ => {
                    self.next_char();
                }
            }
        }
    }

    /// The prelude of an at-rule, up to (not including) its `{` or `;`.
    fn parse_prelude(&mut self) -> String {
        let mut prelude = String::new();
        let mut depth = 0usize;
        while !self.eof() {
            let c = self.peek_char();
            if depth == 0 && (c == '{' || c == ';' || c == '}') {
                break;
            }
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            prelude.push(self.next_char());
        }
        prelude.trim().to_string()
    }

    /// `@layer name { rules }` or the ordering statement `@layer a, b;`.
    fn parse_layer_rule(&mut self) -> Option<Rule> {
        self.consume_whitespace();
        let prelude = self.parse_prelude();
        if self.peek_char() == ';' {
            self.next_char();
            let names = prelude.split(',').map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect();
            return Some(Rule::AtRule(super::AtRule::LayerOrder { names }));
        }
        let rules = self.parse_block_rules()?;
        Some(Rule::AtRule(super::AtRule::Layer { name: prelude, rules }))
    }

    /// An at-rule whose prelude is a condition over a block of rules.
    fn parse_conditional_group(&mut self, make: fn(String, Vec<Box<Rule>>) -> super::AtRule) -> Option<Rule> {
        self.consume_whitespace();
        let condition = self.parse_prelude();
        let rules = self.parse_block_rules()?;
        Some(Rule::AtRule(make(condition, rules)))
    }

    /// `@container name (condition) { rules }`.
    fn parse_container_rule(&mut self) -> Option<Rule> {
        self.consume_whitespace();
        let prelude = self.parse_prelude();
        let (name, condition) = crate::css::container::split_prelude(&prelude);
        let rules = self.parse_block_rules()?;
        Some(Rule::AtRule(super::AtRule::Container { name, condition, rules }))
    }

    /// `@property --name { syntax; inherits; initial-value }`.
    fn parse_property_rule(&mut self) -> Option<Rule> {
        self.consume_whitespace();
        let name = self.parse_prelude();
        if !self.expect_char('{') {
            self.skip_at_rule();
            return None;
        }
        let declarations = self.parse_declarations();
        if !self.expect_char('}') {
            return None;
        }
        Some(Rule::AtRule(super::AtRule::Property { name, declarations }))
    }

    /// `{ rules }` of a grouping at-rule, nested at most 64 deep.
    fn parse_block_rules(&mut self) -> Option<Vec<Box<Rule>>> {
        if self.media_depth >= 64 || !self.expect_char('{') {
            self.skip_at_rule();
            return None;
        }
        self.media_depth += 1;
        let mut rules = Vec::new();
        let mut iterations = 0;
        while self.peek_char() != '}' && !self.eof() && iterations < 100_000 {
            self.consume_whitespace();
            if self.peek_char() == '}' || self.eof() {
                break;
            }
            let start = self.position;
            if let Some(rule) = self.parse_rule() {
                rules.push(Box::new(rule));
                rules.extend(self.take_nested().into_iter().map(Box::new));
            } else if self.position == start || self.peek_char() != '}' {
                self.position = start;
                self.skip_rule();
            }
            iterations += 1;
            if self.position == start && self.peek_char() != '}' {
                self.next_char();
            }
        }
        self.media_depth -= 1;
        if !self.expect_char('}') {
            return None;
        }
        Some(rules)
    }

    fn parse_media_rule(&mut self) -> Option<Rule> {
        if self.media_depth >= 64 { return None; }
        self.media_depth += 1;
        let result = self.parse_media_contents();
        self.media_depth -= 1;
        result
    }

    fn parse_media_contents(&mut self) -> Option<Rule> {
        self.consume_whitespace();
        let condition = match self.parse_until_char('{') {
            Some(cond) => cond,
            None => return None, // Failed to find opening brace or exceeded limits
        };
        if !self.expect_char('{') {
            return None;
        }

        let mut rules = Vec::new();
        let mut rule_iterations = 0;
        const MAX_MEDIA_RULES: usize = 10000; // Prevent excessive nested rules

        while self.peek_char() != '}' && !self.eof() && rule_iterations < MAX_MEDIA_RULES {
            self.consume_whitespace();
            if self.peek_char() == '}' || self.eof() { break; }
            let start = self.position;
            if let Some(rule) = self.parse_rule() {
                rules.push(Box::new(rule));
                rules.extend(self.take_nested().into_iter().map(Box::new));
            } else {
                self.position = start;
                self.skip_rule();
            }
            rule_iterations += 1;
            if self.position == start && self.peek_char() != '}' { self.next_char(); }
        }

        if rule_iterations >= MAX_MEDIA_RULES {
            log::warn!(target: "css", "Media rule exceeded maximum nested rules ({}), stopping", MAX_MEDIA_RULES);
        }

        if !self.expect_char('}') {
            return None;
        }
        Some(Rule::AtRule(super::AtRule::Media { condition, rules }))
    }

    fn parse_keyframes_rule(&mut self) -> Option<Rule> {
        self.consume_whitespace();
        let name = self.parse_identifier();
        self.consume_whitespace();
        if !self.expect_char('{') {
            return None;
        }

        let mut keyframes = Vec::new();
        let mut keyframe_iterations = 0;
        const MAX_KEYFRAMES: usize = 10000; // Prevent excessive keyframes

        loop {
            self.consume_whitespace();
            if self.peek_char() == '}' || self.eof() || keyframe_iterations >= MAX_KEYFRAMES {
                break;
            }
            // Keyframe selectors are percentages, `from`/`to`, or lists of them.
            let start = self.position;
            while !self.eof() && self.peek_char() != '{' && self.peek_char() != '}' {
                self.next_char();
            }
            let selector = self.input.get(start..self.position).unwrap_or("").trim().to_string();
            if !self.expect_char('{') {
                return None;
            }

            let declarations = self.parse_declarations();
            if !self.expect_char('}') {
                return None;
            }

            keyframes.push(super::Keyframe { selector, declarations });
            keyframe_iterations += 1;
        }

        if keyframe_iterations >= MAX_KEYFRAMES {
            log::warn!(target: "css", "Keyframes rule exceeded maximum keyframes ({}), stopping", MAX_KEYFRAMES);
        }

        if !self.expect_char('}') {
            return None;
        }
        Some(Rule::AtRule(super::AtRule::Keyframes { name, keyframes }))
    }

    fn parse_font_face_rule(&mut self) -> Option<Rule> {
        self.consume_whitespace();
        if !self.expect_char('{') {
            return None;
        }
        let start = self.position;
        self.skip_to_closing_brace();
        let block = self.input.get(start..self.position)?;
        let rule = crate::fonts::FontFaceRule::parse(block.strip_suffix('}').unwrap_or(block));
        Some(Rule::AtRule(super::AtRule::FontFace(rule)))
    }

    fn parse_import_rule(&mut self) -> Option<Rule> {
        self.consume_whitespace();
        let url = if self.peek_char() == '"' || self.peek_char() == '\'' {
            self.next_char();
            let url = self.consume_while(|c| c != '"' && c != '\'');
            self.next_char(); // consume closing quote
            url
        } else {
            self.parse_identifier()
        };
        Some(Rule::AtRule(super::AtRule::Import { url }))
    }

    fn parse_until_char(&mut self, target: char) -> Option<String> {
        let start = self.position;
        while !self.eof() && self.peek_char() != target {
            self.next_char();
        }
        if self.eof() {
            return None;
        }
        Some(self.input.get(start..self.position)?.trim().to_string())
    }

    fn skip_to_closing_brace(&mut self) {
        let mut brace_count = 0;
        while !self.eof() {
            match self.peek_char() {
                '{' => {
                    brace_count += 1;
                    self.next_char();
                }
                '}' => {
                    brace_count -= 1;
                    self.next_char();
                    if brace_count <= 0 {
                        break;
                    }
                }
                _ => {
                    self.next_char();
                }
            }
        }
    }

    fn parse_selectors(&mut self) -> Option<Vec<Selector>> {
        let mut selectors = Vec::new();
        let mut iterations = 0;
        const MAX_ITERATIONS: usize = 10000; // Prevent too many selectors

        loop {
            iterations += 1;
            if iterations > MAX_ITERATIONS {
                log::warn!(target: "css", "Selector parsing exceeded maximum iterations, stopping");
                break;
            }

            self.consume_whitespace();
            let components = match self.parse_selector_components() {
                Some(c) if !c.is_empty() => c,
                _ => break,
            };
            selectors.push(Selector::new(components));

            self.consume_whitespace();
            if !self.expect_char(',') {
                break;
            }
        }

        if selectors.is_empty() {
            None
        } else {
            Some(selectors)
        }
    }

    fn parse_selector_components(&mut self) -> Option<Vec<SelectorComponent>> {
        let mut components = Vec::new();
        let mut iterations = 0;
        const MAX_ITERATIONS: usize = 100; // Prevent infinite loops

        loop {
            iterations += 1;
            if iterations > MAX_ITERATIONS {
                log::warn!(target: "css", "Selector parsing exceeded maximum iterations, stopping to prevent infinite loop");
                break;
            }

            let before_whitespace = self.position;
            self.consume_whitespace();
            if self.position != before_whitespace && !components.is_empty()
                && !matches!(components.last(), Some(SelectorComponent::Descendant | SelectorComponent::Child | SelectorComponent::Adjacent | SelectorComponent::Sibling))
                && !matches!(self.peek_char(), '{' | ',' | '>' | '+' | '~' | '}') && !self.eof()
            { components.push(SelectorComponent::Descendant); }
            if self.eof() || self.peek_char() == '{' || self.peek_char() == ',' {
                break;
            }

            match self.peek_char() {
                '#' => {
                    self.next_char();
                    components.push(SelectorComponent::Id(self.parse_identifier()));
                }
                '.' => {
                    self.next_char();
                    components.push(SelectorComponent::Class(self.parse_identifier()));
                }
                '*' => {
                    self.next_char();
                    components.push(SelectorComponent::Universal);
                }
                '>' => {
                    self.next_char();
                    components.push(SelectorComponent::Child);
                }
                '+' => {
                    self.next_char();
                    components.push(SelectorComponent::Adjacent);
                }
                '~' => {
                    self.next_char();
                    components.push(SelectorComponent::Sibling);
                }
                ':' => {
                    self.next_char();
                    let element = self.expect_char(':');
                    let start = self.position;
                    let name = self.parse_identifier();
                    if name.is_empty() { return None; }
                    if self.peek_char() == '(' {
                        self.next_char();
                        let mut depth = 1;
                        let mut quote = None;
                        while !self.eof() && depth > 0 {
                            let ch = self.next_char();
                            if let Some(delimiter) = quote {
                                if ch == '\\' { self.next_char(); }
                                else if ch == delimiter { quote = None; }
                            } else {
                                match ch {
                                    '\'' | '"' => quote = Some(ch),
                                    '(' => depth += 1,
                                    ')' => depth -= 1,
                                    _ => {}
                                }
                            }
                        }
                        if depth != 0 { return None; }
                    }
                    let name = self.input[start..self.position].to_string();
                    components.push(if element { SelectorComponent::PseudoElement(name) }
                        else { SelectorComponent::PseudoClass(name) });
                }
                '[' => {
                    self.next_char();
                    // `[*|name]`: the name in any namespace.
                    if self.input[self.position..].starts_with("*|") {
                        self.next_char();
                        self.next_char();
                    }
                    let attr_name = self.parse_identifier();
                    if attr_name.is_empty() {
                        break;
                    }
                    self.consume_whitespace();

                    let attr_value = if self.peek_char() == '=' || self.peek_char() == '~' || self.peek_char() == '|' || self.peek_char() == '^' || self.peek_char() == '$' || self.peek_char() == '*' {
                        let mut operator = self.next_char().to_string();
                        if operator != "=" {
                            if !self.expect_char('=') { return None; }
                            operator.push('=');
                        }
                        self.consume_whitespace();
                        if self.peek_char() == '"' || self.peek_char() == '\'' {
                            let quote_char = self.next_char();
                            let value = self.consume_while(|c| c != quote_char);
                            if self.peek_char() == quote_char {
                                self.next_char(); // consume closing quote
                                Some(format!("{}{}", operator, value))
                            } else {
                                // Malformed - no closing quote, use what we have
                                Some(format!("{}{}", operator, value))
                            }
                        } else {
                            let value = self.parse_identifier();
                            Some(format!("{}{}", operator, value))
                        }
                    } else {
                        None
                    };

                    self.consume_whitespace();
                    // `[attr=value i]`: the value compares ASCII case-insensitively. The flag rides on
                    // the value as a marker character that cannot appear in a selector.
                    let mut attr_value = attr_value;
                    if attr_value.is_some() && matches!(self.peek_char(), 'i' | 'I' | 's' | 'S') {
                        let flag = self.next_char();
                        if flag.eq_ignore_ascii_case(&'i') {
                            attr_value = attr_value.map(|value| format!("{value}\u{1}"));
                        }
                        self.consume_whitespace();
                    }
                    if !self.expect_char(']') { return None; }
                    components.push(SelectorComponent::Attribute(crate::dom::attribute_name(&attr_name).into_owned(), attr_value));
                }
                c if c.is_ascii_alphabetic() || matches!(c, '_' | '\\') || !c.is_ascii() => {
                    let name = self.parse_identifier();
                    if name.is_empty() {
                        return None;
                    }
                    components.push(SelectorComponent::Type(name));
                }
                _ => break,
            }
        }

        if components.is_empty() {
            None
        } else {
            Some(components)
        }
    }

    fn parse_declarations(&mut self) -> Vec<Declaration> {
        let mut declarations = Vec::new();
        let mut iterations = 0;
        // Increased limit to handle large CSS files (e.g., Google's CSS)
        // With proper parsing logic, this should not cause memory issues
        const MAX_DECLARATIONS: usize = 10000; // Increased from 1000 to handle real-world CSS

        loop {
            iterations += 1;
            if iterations > MAX_DECLARATIONS {
                log::warn!(target: "css", "Exceeded maximum declarations ({}), stopping", MAX_DECLARATIONS);
                break;
            }

            self.consume_whitespace();
            if self.peek_char() == '}' {
                break;
            }

            let pos_before = self.position;
            if let Some(declaration) = self.parse_declaration() {
                declarations.push(declaration);
            } else {
                // If parsing failed, ensure we make progress to avoid infinite loops
                if self.position == pos_before && !self.eof() {
                    // Skip the problematic character
                    self.next_char();
                }
            }

            self.consume_whitespace();
            
            // Check for closing brace before expecting semicolon
            if self.peek_char() == '}' {
                break;
            }
            
            // Try to consume semicolon, but don't fail if it's missing
            if self.peek_char() == ';' {
                self.next_char();
            }
        }

        declarations
    }

    fn parse_declaration(&mut self) -> Option<Declaration> {
        let property = self.parse_identifier();
        self.consume_whitespace();

        if !self.expect_char(':') {
            return None;
        }

        self.consume_whitespace();
        // A custom property may be empty (`--x: ;`), which is a valid value.
        if property.starts_with("--") && (self.eof() || matches!(self.peek_char(), ';' | '}')) {
            return Some(Declaration::new(property, Value::None));
        }
        let value = self.parse_value()?;

        // Check for !important
        let important = self.check_important();

        Some(Declaration::new(property, value).important(important))
    }

    fn check_important(&mut self) -> bool {
        self.consume_whitespace();
        if self.peek_char() == '!' {
            self.next_char();
            self.consume_whitespace();
            let important_keyword = self.parse_identifier();
            important_keyword.to_lowercase() == "important"
        } else {
            false
        }
    }

    fn parse_value(&mut self) -> Option<Value> {
        // Skip whitespace
        self.consume_whitespace();
        
        if self.eof() {
            return None;
        }

        // Try to parse first value
        let first_value = match self.peek_char() {
            '0'..='9' | '.' => self.parse_length(),
            '+' | '-' if self.input[self.position + 1..].chars().next().is_some_and(|c| c.is_ascii_digit() || c == '.') => self.parse_length(),
            '#' => self.parse_color(),
            '(' => self.parse_function(),
            'v' => self.parse_var_reference(),
            _ => self.parse_single_value(),
        }?;
        
        self.consume_whitespace();

        // Check for multiple values (space-separated or comma-separated)
        if !self.eof() && self.peek_char() != '\0' && self.peek_char() != ';' && self.peek_char() != '}' && self.peek_char() != ')' {
            // Multiple values
            let mut values = vec![first_value.clone()];
            let mut iterations = 0;
            const MAX_VALUES: usize = 10000;
            
            while !self.eof() && self.peek_char() != '\0' && self.peek_char() != ';' && self.peek_char() != '}' && self.peek_char() != ')' && iterations < MAX_VALUES {
                iterations += 1;
                if matches!(self.peek_char(), ',' | '/') {
                    // Lists (`a, b`) and slashes (`14px/1.5`) separate values.
                    values.push(Value::Keyword(self.next_char().to_string()));
                    self.consume_whitespace();
                    continue;
                }
                if let Some(val) = self.parse_single_value() {
                    values.push(val);
                } else {
                    break;
                }
                self.consume_whitespace();
            }
            
            if values.len() > 1 {
                Some(Value::Multiple(values))
            } else {
                Some(first_value)
            }
        } else {
            Some(first_value)
        }
    }

    fn parse_single_value(&mut self) -> Option<Value> {
        match self.peek_char() {
            '0'..='9' | '.' => self.parse_length(),
            '+' | '-' if self.input[self.position + 1..].chars().next().is_some_and(|c| c.is_ascii_digit() || c == '.') => self.parse_length(),
            '#' => self.parse_color(),
            '(' => {
                // Anonymous function call (shouldn't happen in valid CSS, but handle gracefully)
                self.parse_function()
            },
            'v' => {
                // Could be var() or a keyword starting with 'v'
                let saved_pos = self.position;
                if let Some(val) = self.parse_var_reference() {
                    // Check if it's actually a var() or just a keyword
                    if matches!(&val, Value::Variable(_)) || matches!(&val, Value::Function(name, _) if name == "var") {
                        Some(val)
                    } else {
                        // Was a keyword, restore position and parse as keyword
                        self.position = saved_pos;
                        Some(Value::Keyword(self.parse_identifier()))
                    }
                } else {
                    self.position = saved_pos;
                    Some(Value::Keyword(self.parse_identifier()))
                }
            },
            'a'..='z' | 'A'..='Z' | '_' | '\u{80}'.. => {
                // Could be a keyword or function name
                let identifier = self.parse_identifier();
                if identifier.is_empty() {
                    return None;
                }
                
                self.consume_whitespace();
                if self.peek_char() == '(' {
                    self.parse_named_function(identifier)
                } else {
                    // Just a keyword
                    Some(Value::Keyword(identifier))
                }
            },
            '"' | '\'' => {
                // Parse quoted string
                let quote_char = self.next_char();
                let mut value = String::new();
                while !self.eof() && self.peek_char() != quote_char {
                    if self.peek_char() == '\\' && self.position + 1 < self.input.len() {
                        value.extend(self.parse_escape());
                    } else {
                        value.push(self.next_char());
                    }
                }
                
                if self.peek_char() == quote_char {
                    self.next_char(); // consume closing quote
                    Some(Value::String(value))
                } else {
                    // Unclosed string, return what we have
                    Some(Value::String(value))
                }
            },
            // The names of a grid line stay one word: `[first second]`.
            '[' => {
                let mut names = String::new();
                while !self.eof() && !matches!(self.peek_char(), ']' | ';' | '}') {
                    names.push(self.next_char());
                }
                self.expect_char(']').then(|| Value::Keyword(names + "]"))
            },
            _ => {
                // Try to parse as identifier/keyword
                let identifier = self.parse_identifier();
                if identifier.is_empty() {
                    None
                } else {
                    Some(Value::Keyword(identifier))
                }
            },
        }
    }

    fn parse_length(&mut self) -> Option<Value> {
        let numeric = self.consume_while(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-'));
        let num: f32 = numeric.parse().ok()?;
        if self.expect_char('%') { return Some(Value::Length(num, Unit::Percent)); }
        let unit = self.parse_identifier().to_lowercase();
        if unit.is_empty() {
            return Some(if num == 0.0 { Value::Length(num, Unit::Px) }
                else { Value::Keyword(numeric) });
        }
        Some(match Unit::from_string(&unit) {
            Some(unit) => Value::Length(num, unit),
            None => Value::Keyword(format!("{numeric}{unit}")),
        })
    }

    fn parse_color(&mut self) -> Option<Value> {
        self.next_char(); // consume '#'
        // Consume the whole hash token so an invalid suffix cannot turn an
        // invalid color such as #fffx into the valid prefix #fff.
        let hex = self.consume_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-') || !c.is_ascii());
        Color::from_hex(&format!("#{hex}")).map(Value::Color)
    }

    fn parse_function(&mut self) -> Option<Value> {
        self.parse_named_function(String::new())
    }

    fn parse_named_function(&mut self, name: String) -> Option<Value> {
        if self.function_depth >= 64 || !self.expect_char('(') { return None; }
        self.function_depth += 1;
        let result = self.parse_function_arguments(name);
        self.function_depth -= 1;
        result
    }

    fn parse_function_arguments(&mut self, name: String) -> Option<Value> {
        self.consume_whitespace();
        if name.eq_ignore_ascii_case("url") && !matches!(self.peek_char(), '\'' | '"') {
            let mut url = String::new();
            while !self.eof() && !matches!(self.peek_char(), ')' | '}') {
                let ch = self.next_char();
                if ch == '\\' && !self.eof() { url.push(self.next_char()); }
                else { url.push(ch); }
            }
            if !self.expect_char(')') { return None; }
            return Some(Value::Function(name, vec![Value::String(url.trim().to_owned())]));
        }
        let mut args = Vec::new();
        while !self.eof() && !matches!(self.peek_char(), ')' | ';' | '}') {
            let before = self.position;
            if matches!(self.peek_char(), ',' | '/') {
                let separator = self.next_char();
                if separator == '/' { args.push(Value::Keyword("/".to_owned())); }
            } else if let Some(arg) = self.parse_single_value() {
                args.push(arg);
            } else {
                // Preserve operators and unsupported tokens inside the function.
                args.push(Value::Keyword(self.next_char().to_string()));
            }
            self.consume_whitespace();
            if self.position == before { return None; }
        }
        if !self.expect_char(')') { return None; }
        Some(Value::Function(name, args))
    }

    fn parse_var_reference(&mut self) -> Option<Value> {
        // Check if it's 'var('
        let identifier = self.parse_identifier();
        if identifier.to_lowercase() == "var" {
            if !self.expect_char('(') {
                return None;
            }
            self.consume_whitespace();
            
            // Parse variable name (can start with -- or be any identifier)
            let var_name = if self.peek_char() == '-' {
                self.next_char();
                if self.peek_char() == '-' {
                    self.next_char();
                    format!("--{}", self.parse_identifier())
                } else {
                    // Single dash, treat as part of identifier
                    format!("-{}", self.parse_identifier())
                }
            } else {
                self.parse_identifier()
            };
            
            self.consume_whitespace();
            
            // A fallback makes `var(name, fallback...)`.
            if self.peek_char() == ',' {
                self.next_char();
                self.consume_whitespace();
                let mut args = vec![Value::Keyword(var_name)];
                while !self.eof() && self.peek_char() != ')' {
                    let before = self.position;
                    if self.peek_char() == ',' {
                        self.next_char();
                        args.push(Value::Keyword(",".into()));
                    } else if let Some(value) = self.parse_single_value() {
                        args.push(value);
                    } else {
                        self.next_char();
                    }
                    self.consume_whitespace();
                    if self.position == before {
                        break;
                    }
                }
                if !self.expect_char(')') {
                    return None;
                }
                return Some(Value::Function("var".into(), args));
            }

            if !self.expect_char(')') {
                return None;
            }
            Some(Value::Variable(var_name))
        } else {
            // Not a var(), treat as keyword
            Some(Value::Keyword(identifier))
        }
    }

    /// Reads `\` and what it escapes: 1 to 6 hex digits, and a space after them, are a code point,
    /// a line end is nothing, and any other character is itself.
    fn parse_escape(&mut self) -> Option<char> {
        self.next_char();
        let mut hex = String::new();
        while hex.len() < 6 && self.peek_char().is_ascii_hexdigit() {
            hex.push(self.next_char());
        }
        if hex.is_empty() {
            return if self.eof() { None } else { Some(self.next_char()).filter(|escaped| *escaped != '\n') };
        }
        if self.peek_char().is_whitespace() {
            self.next_char();
        }
        let code = u32::from_str_radix(&hex, 16).unwrap_or(0);
        Some(char::from_u32(code).filter(|c| *c != '\0').unwrap_or('\u{FFFD}'))
    }

    fn parse_identifier(&mut self) -> String {
        let mut result = String::new();
        let mut iterations = 0;
        const MAX_ITERATIONS: usize = 1000;
        
        while !self.eof() && iterations < MAX_ITERATIONS {
            let ch = self.peek_char();
            
            // Handle escape sequences
            if ch == '\\' && self.position + 1 < self.input.len() {
                result.extend(self.parse_escape());
                iterations += 1;
                continue;
            }
            
            // Valid identifier characters
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || !ch.is_ascii() {
                result.push(self.next_char());
                iterations += 1;
            } else {
                break;
            }
        }
        
        result
    }

    fn consume_whitespace(&mut self) {
        loop {
            self.consume_while(|c| c.is_whitespace());
            
            // Skip CSS comments /* ... */
            if self.peek_char() == '/' && self.position + 1 < self.input.len() {
                let next_char = self.input[self.position + 1..].chars().next();
                if next_char == Some('*') {
                    // Found comment start, skip until */
                    self.next_char(); // consume '/'
                    self.next_char(); // consume '*'
                    
                    while !self.eof() {
                        if self.peek_char() == '*' && self.position + 1 < self.input.len() {
                            let next = self.input[self.position + 1..].chars().next();
                            if next == Some('/') {
                                self.next_char(); // consume '*'
                                self.next_char(); // consume '/'
                                break; // Comment ended
                            }
                        }
                        self.next_char();
                    }
                    continue; // Check for more whitespace/comments
                }
            }
            break; // No more whitespace or comments
        }
    }

    fn consume_while<F>(&mut self, test: F) -> String
    where
        F: Fn(char) -> bool,
    {
        let start = self.position;
        while !self.eof() && test(self.peek_char()) {
            self.next_char();
        }
        self.input.get(start..self.position).unwrap_or("").to_string()
    }

    fn next_char(&mut self) -> char {
        if self.eof() {
            return '\0';
        }

        let mut iter = self.input[self.position..].char_indices();
        if let Some((_, cur_char)) = iter.next() {
            if let Some((next_pos, _)) = iter.next() {
                self.position += next_pos;
            } else {
                // End of input
                self.position = self.input.len();
            }
            cur_char
        } else {
            '\0'
        }
    }

    fn peek_char(&self) -> char {
        self.input[self.position..].chars().next().unwrap_or('\0')
    }

    fn expect_char(&mut self, expected: char) -> bool {
        if self.peek_char() == expected {
            self.next_char();
            true
        } else {
            false
        }
    }

    fn eof(&self) -> bool {
        self.position >= self.input.len()
    }
}
