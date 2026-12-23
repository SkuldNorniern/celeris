use super::tokenizer::{Token, Tokenizer};
use crate::dom::{Attribute, DomTree, Node, NodeType};
use log::{debug, info};

/// Start tags that end an open `<p>`.
const CLOSES_P: &[&str] = &[
    "address", "article", "aside", "blockquote", "center", "details", "dialog", "dir", "div", "dl", "dd", "dt", "fieldset", "figcaption",
    "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hgroup", "hr", "li", "listing", "main", "menu", "nav", "ol", "p",
    "plaintext", "pre", "search", "section", "summary", "table", "ul", "xmp",
];
/// Elements that stop the search for an inline element's end tag.
const SPECIAL: &[&str] = &[
    "address", "applet", "article", "aside", "blockquote", "body", "button", "caption", "center", "colgroup", "dd", "details", "dir", "div", "dl",
    "dt", "fieldset", "figcaption", "figure", "footer", "form", "frameset", "h1", "h2", "h3", "h4", "h5", "h6", "head", "header", "hgroup", "html",
    "iframe", "li", "listing", "main", "marquee", "menu", "nav", "noscript", "object", "ol", "p", "plaintext", "pre", "script", "search", "section",
    "select", "style", "summary", "table", "tbody", "td", "template", "textarea", "tfoot", "th", "thead", "title", "tr", "ul", "xmp",
];
/// Elements an end tag cannot reach past.
const SCOPE: &[&str] = &["applet", "caption", "html", "table", "td", "th", "marquee", "object", "template", "foreignobject"];
const FORMATTING: &[&str] = &["a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u"];
const HEAD_CONTENT: &[&str] = &["base", "basefont", "bgsound", "link", "meta", "title", "noscript", "noframes", "style", "script", "template"];
const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
const TABLE_SECTIONS: &[&str] = &["tbody", "thead", "tfoot"];
/// The most inline elements reopened after a block ends them.
const MAX_REOPENED: usize = 16;

/// An element whose end has not been seen.
struct Open {
    node: Node,
    /// The tag name in lower case.
    name: String,
    /// The index of the open element this one goes into, when that is not the one below it.
    parent: Option<usize>,
}

/// Whether the text of a doctype asks for quirks mode.
fn old_doctype(text: &str) -> bool {
    let text = text.trim().to_ascii_lowercase();
    let text = text.trim_start_matches("<!").trim_start_matches("doctype").trim_start();
    let Some(rest) = text.strip_prefix("html").filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace)) else { return true };
    let mut quoted = rest.split(['"', '\'']).skip(1).step_by(2);
    if !rest.trim_start().starts_with("public") {
        return false;
    }
    let (public, system) = (quoted.next().unwrap_or_default(), quoted.next());
    let loose = ["-//w3c//dtd html 4.01 transitional//", "-//w3c//dtd html 4.01 frameset//"].iter().any(|id| public.starts_with(id));
    if loose {
        return system.is_none();
    }
    ["-//ietf//", "-//w3c//dtd html 3", "-//w3c//dtd html 4.0 ", "-//w3c//dtd w3 html", "-//w3o//", "-//netscape", "-//microsoft"]
        .iter()
        .any(|id| public.starts_with(id))
        && public != "-//w3c//dtd html 4.0//en"
}

pub struct Parser {
    tokenizer: Tokenizer,
    stack: Vec<Open>,
    /// Inline elements a block's end closed too early; they open again before the next content.
    reopen: Vec<Node>,
    fragment: bool,
    /// No doctype, or an old one: the page is laid out by the rules browsers had then.
    quirks: bool,
}

impl Parser {
    pub fn new(html: String) -> Self {
        debug!(target: "html", "Creating new HTML parser");
        let document = Node::new(NodeType::Element { tag_name: String::from("#document"), attributes: Vec::new(), events: Vec::new() });
        Self {
            tokenizer: Tokenizer::new(html),
            stack: vec![Open { node: document, name: String::from("#document"), parent: None }],
            reopen: Vec::new(),
            fragment: false,
            quirks: true,
        }
    }

    /// Parses markup that goes inside an element: no html, head or body is implied.
    pub fn parse_fragment(html: String) -> Vec<Node> {
        let mut parser = Self::new(html);
        parser.fragment = true;
        parser.run();
        parser.stack.pop().map(|mut open| std::mem::take(open.node.children_mut())).unwrap_or_default()
    }

    /// Whether the document will run scripts (the default): it decides
    /// how `<noscript>` parses.
    pub fn set_scripting(&mut self, scripting: bool) {
        self.tokenizer.set_scripting(scripting);
    }

    pub fn parse(&mut self) -> DomTree {
        info!(target: "html", "Starting HTML parsing");
        self.run();
        let mut dom = DomTree::new();
        if let Some(root) = self.stack.pop() {
            dom.set_root(root.node);
        }
        info!(target: "html", "HTML parsing complete");
        dom
    }

    fn run(&mut self) {
        while let Some(token) = self.tokenizer.next_token() {
            match token {
                Token::StartTag { name, attributes, self_closing, .. } => self.start_tag(name, attributes, self_closing),
                Token::EndTag { name, .. } => self.end_tag(&name),
                Token::Text(text) | Token::CData(text) | Token::CharacterReference(text) => self.text(text),
                Token::EntityReference(entity) => self.text(super::entities::decode_html_entities(&format!("&{entity}"))),
                Token::Comment(text) => self.insert(Node::new(NodeType::Comment(text))),
                Token::Doctype { name, .. } => {
                    // Only a doctype ahead of everything counts.
                    if self.stack.len() == 1 && !self.current_has_element() {
                        self.quirks = old_doctype(name.as_deref().unwrap_or_default());
                    }
                }
                Token::ProcessingInstruction { .. } => {}
            }
        }
        if !self.fragment {
            self.ensure_body();
        }
        while self.stack.len() > 1 {
            self.pop();
        }
    }

    /// Whether the parsed page is in quirks mode.
    pub fn quirks(&self) -> bool {
        self.quirks
    }

    fn current_has_element(&self) -> bool {
        self.stack.last().is_some_and(|open| open.node.children().iter().any(|n| matches!(n.node_type(), NodeType::Element { .. })))
    }

    fn current(&self) -> &str {
        self.stack.last().map_or("", |open| open.name.as_str())
    }

    fn current_is(&self, names: &[&str]) -> bool {
        names.contains(&self.current())
    }

    fn insert(&mut self, node: Node) {
        if let Some(open) = self.stack.last_mut() {
            open.node.add_child(node);
        }
    }

    fn push(&mut self, name: String, attributes: Vec<Attribute>) {
        let lower = name.to_ascii_lowercase();
        let node = Node::new(NodeType::Element { tag_name: name, attributes, events: Vec::new() });
        self.stack.push(Open { node, name: lower, parent: None });
    }

    /// Closes the innermost open element.
    fn pop(&mut self) {
        if self.stack.len() < 2 {
            return;
        }
        if let Some(open) = self.stack.pop() {
            let below = self.stack.len() - 1;
            self.stack[open.parent.unwrap_or(below).min(below)].node.add_child(open.node);
        }
    }

    /// Closes open elements down to and including the one at `index`. Inline elements
    /// closed on the way continue in the content that follows.
    fn close_to(&mut self, index: usize) {
        let mut cut = Vec::new();
        while self.stack.len() > index.max(1) {
            if self.stack.len() - 1 > index
                && let Some(open) = self.stack.last()
                && FORMATTING.contains(&open.name.as_str())
            {
                cut.push(Node::new(open.node.node_type().clone()));
            }
            self.pop();
        }
        cut.reverse();
        cut.append(&mut self.reopen);
        cut.truncate(MAX_REOPENED);
        self.reopen = cut;
    }

    fn reopen_inline(&mut self) {
        for node in std::mem::take(&mut self.reopen) {
            let name = node.tag_name().unwrap_or("").to_ascii_lowercase();
            self.stack.push(Open { node, name, parent: None });
        }
    }

    /// The innermost open element among `names`, unless one of `stops` is nearer.
    fn find(&self, names: &[&str], stops: &[&str]) -> Option<usize> {
        for (index, open) in self.stack.iter().enumerate().skip(1).rev() {
            if names.contains(&open.name.as_str()) {
                return Some(index);
            }
            if stops.contains(&open.name.as_str()) {
                return None;
            }
        }
        None
    }

    fn close(&mut self, names: &[&str], stops: &[&str]) -> bool {
        let Some(index) = self.find(names, stops) else { return false };
        self.close_to(index);
        true
    }

    fn close_p(&mut self) {
        let mut stops = SCOPE.to_vec();
        stops.push("button");
        self.close(&["p"], &stops);
    }

    /// Whether the insertion point is inside `<svg>` or `<math>`, whose elements follow no HTML rules.
    fn in_foreign(&self) -> bool {
        for open in self.stack.iter().skip(1).rev() {
            match open.name.as_str() {
                "svg" | "math" => return true,
                "foreignobject" | "annotation-xml" | "desc" => return false,
                _ => {}
            }
        }
        false
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.stack.iter().position(|open| open.name == name)
    }

    fn ensure_html(&mut self) {
        if self.stack.len() == 1 {
            self.push("html".into(), Vec::new());
        }
    }

    fn ensure_head(&mut self) {
        self.ensure_html();
        if self.current() == "html" {
            self.push("head".into(), Vec::new());
        }
    }

    /// Ends the head and opens the body, unless the body (or a frameset) is open.
    fn ensure_body(&mut self) {
        if self.position("body").is_none() && self.position("frameset").is_none() {
            self.ensure_head();
            while self.stack.len() > 2 {
                self.pop();
            }
            self.push("body".into(), Vec::new());
        }
    }

    /// Whether the document has no body yet and nothing in the head is open.
    fn before_body(&self) -> bool {
        !self.fragment && self.stack.len() <= 3 && self.current_is(&["#document", "html", "head"])
    }

    fn merge_attributes(&mut self, index: usize, attributes: Vec<Attribute>) {
        for attribute in attributes {
            if self.stack[index].node.get_attribute(&attribute.name).is_none() {
                self.stack[index].node.set_attribute(&attribute.name, &attribute.value);
            }
        }
    }

    fn text(&mut self, text: String) {
        let blank = text.trim_matches([' ', '\t', '\n', '\r', '\x0c']).is_empty();
        if self.before_body() {
            if blank {
                return;
            }
            self.ensure_body();
        }
        if !blank && !self.current_is(&["script", "style", "title", "textarea"]) && !self.in_foreign() {
            if self.current_is(&["table", "tbody", "thead", "tfoot", "tr"])
                && let Some(table) = self.position_of_table()
            {
                self.stack[table - 1].node.add_child(Node::new(NodeType::Text(text)));
                return;
            }
            self.reopen_inline();
        }
        self.insert(Node::new(NodeType::Text(text)));
    }

    /// The innermost open table; content misplaced in it goes in front of it.
    fn position_of_table(&self) -> Option<usize> {
        self.find(&["table"], &["template"])
    }

    /// Opens the table structure a row or cell needs around it.
    fn table_context(&mut self, name: &str) {
        let stops = ["table", "template", "html"];
        match name {
            "td" | "th" => {
                self.close(&["td", "th"], &["tr", "table", "template", "html"]);
                if self.position_of_table().is_some() {
                    while !self.current_is(&["tr", "tbody", "thead", "tfoot", "table", "template"]) {
                        self.pop();
                    }
                }
                if self.current() == "table" {
                    self.push("tbody".into(), Vec::new());
                }
                if self.current_is(TABLE_SECTIONS) {
                    self.push("tr".into(), Vec::new());
                }
            }
            "tr" => {
                self.close(&["tr"], &stops);
                self.close(&["caption", "colgroup"], &stops);
                if self.current() == "table" {
                    self.push("tbody".into(), Vec::new());
                }
            }
            "col" => {
                if self.current() == "table" {
                    self.push("colgroup".into(), Vec::new());
                }
            }
            _ => {
                self.close(&["tbody", "thead", "tfoot", "caption", "colgroup"], &stops);
            }
        }
        // Inline elements left open in one cell do not continue in the next.
        self.reopen.clear();
    }

    fn start_tag(&mut self, name: String, attributes: Vec<Attribute>, self_closing: bool) {
        let lower = name.to_ascii_lowercase();
        let tag = lower.as_str();
        if self.in_foreign() {
            self.push(name, attributes);
            if self_closing {
                self.pop();
            }
            return;
        }
        if !self.fragment {
            match tag {
                "html" => {
                    if self.stack.len() > 1 {
                        self.merge_attributes(1, attributes);
                    } else {
                        self.push(name, attributes);
                    }
                    return;
                }
                "head" => {
                    if self.before_body() && self.current() != "head" {
                        self.ensure_html();
                        self.push(name, attributes);
                    }
                    return;
                }
                "body" => {
                    if let Some(body) = self.position("body") {
                        self.merge_attributes(body, attributes);
                    } else {
                        self.ensure_body();
                        self.merge_attributes(2, attributes);
                    }
                    return;
                }
                "frameset" if self.before_body() => {
                    self.ensure_head();
                    self.pop();
                }
                _ if self.before_body() && HEAD_CONTENT.contains(&tag) => self.ensure_head(),
                _ if self.before_body() => self.ensure_body(),
                _ => {}
            }
        }
        if CLOSES_P.contains(&tag) {
            self.close_p();
        }
        match tag {
            "li" => {
                self.close_item(&["li"]);
            }
            "dd" | "dt" => {
                self.close_item(&["dd", "dt"]);
            }
            "option" if self.current() == "option" => self.pop(),
            "optgroup" => {
                if self.current() == "option" {
                    self.pop();
                }
                if self.current() == "optgroup" {
                    self.pop();
                }
            }
            "button" => {
                self.close(&["button"], SCOPE);
            }
            "a" | "nobr" => {
                if self.find(&[tag], SCOPE).is_some() {
                    self.end_formatting(tag);
                }
                self.reopen.retain(|node| !node.is_element(tag));
            }
            "rt" | "rp" if self.current_is(&["rt", "rp"]) => self.pop(),
            "tr" | "td" | "th" | "tbody" | "thead" | "tfoot" | "caption" | "colgroup" | "col" => self.table_context(tag),
            _ if HEADINGS.contains(&tag) && self.current_is(HEADINGS) => self.pop(),
            _ => {}
        }
        // Content that a table cannot hold goes in front of the table.
        let mut parent = None;
        if self.current_is(&["table", "tbody", "thead", "tfoot", "tr"])
            && !["tr", "td", "th", "tbody", "thead", "tfoot", "caption", "colgroup", "col", "script", "style", "template", "form"].contains(&tag)
            && !(tag == "input" && attributes.iter().any(|a| a.name.eq_ignore_ascii_case("type") && a.value.eq_ignore_ascii_case("hidden")))
        {
            parent = self.position_of_table().map(|table| table - 1);
        }
        if parent.is_none() && !SPECIAL.contains(&tag) && !HEAD_CONTENT.contains(&tag) {
            self.reopen_inline();
        }
        let name = if tag == "image" { String::from("img") } else { name };
        self.push(name, attributes);
        if let Some(open) = self.stack.last_mut() {
            open.parent = parent;
        }
        let foreign = matches!(tag, "svg" | "math");
        if is_void_element(tag) || (foreign && self_closing) || tag == "image" {
            self.pop();
        }
    }

    /// Ends the open list item among `names` that a new one follows.
    fn close_item(&mut self, names: &[&str]) {
        for (index, open) in self.stack.iter().enumerate().skip(1).rev() {
            let name = open.name.as_str();
            if names.contains(&name) {
                self.close_to(index);
                return;
            }
            if SPECIAL.contains(&name) && !["address", "div", "p"].contains(&name) {
                return;
            }
        }
    }

    fn end_tag(&mut self, name: &str) {
        let lower = name.trim().to_ascii_lowercase();
        let tag = lower.as_str();
        if self.in_foreign() {
            if let Some(index) = self.find(&[tag], &["foreignobject"]) {
                while self.stack.len() > index {
                    self.pop();
                }
            }
            return;
        }
        match tag {
            // These only end the document's content model: anything after them (often scripts)
            // still goes into the head or body, which close at the end.
            "body" | "html" | "head" if !self.fragment => {}
            "br" => self.start_tag("br".into(), Vec::new(), false),
            _ if is_void_element(tag) => {}
            "p" => {
                let mut stops = SCOPE.to_vec();
                stops.push("button");
                if !self.close(&["p"], &stops) && !self.before_body() {
                    self.insert(Node::new(NodeType::Element { tag_name: "p".into(), attributes: Vec::new(), events: Vec::new() }));
                }
            }
            "li" => {
                let mut stops = SCOPE.to_vec();
                stops.extend(["ol", "ul"]);
                self.close(&["li"], &stops);
            }
            "table" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" | "caption" | "colgroup" => {
                let stops: &[&str] = if tag == "table" { &["template"] } else { &["table", "template"] };
                self.close(&[tag], stops);
                self.reopen.clear();
            }
            "template" => {
                self.close(&["template"], &[]);
                self.reopen.clear();
            }
            _ if HEADINGS.contains(&tag) => {
                self.close(HEADINGS, SCOPE);
            }
            _ if FORMATTING.contains(&tag) => self.end_formatting(tag),
            _ if SPECIAL.contains(&tag) => {
                self.close(&[tag], SCOPE);
            }
            _ => {
                self.close(&[tag], SPECIAL);
            }
        }
    }

    /// Ends an inline element. A block opened inside it stays open: what the block holds so far
    /// keeps the element's style, what follows does not.
    fn end_formatting(&mut self, tag: &str) {
        let Some(index) = self.find(&[tag], SCOPE) else {
            if let Some(at) = self.reopen.iter().rposition(|node| node.is_element(tag)) {
                self.reopen.remove(at);
            }
            return;
        };
        let block = (index + 1..self.stack.len()).find(|at| SPECIAL.contains(&self.stack[*at].name.as_str()));
        let Some(block) = block else {
            self.close_to(index);
            return;
        };
        let above = self.stack.split_off(block);
        let element = self.stack[index].node.node_type().clone();
        while self.stack.len() > index {
            self.pop();
        }
        let removed = block - index;
        for (at, mut open) in above.into_iter().enumerate() {
            open.parent = open.parent.and_then(|parent| if parent >= block { Some(parent - removed) } else if parent < index { Some(parent) } else { None });
            if at == 0 && !open.node.children().is_empty() {
                let mut wrapper = Node::new(element.clone());
                *wrapper.children_mut() = std::mem::take(open.node.children_mut());
                open.node.add_child(wrapper);
            }
            self.stack.push(open);
        }
    }
}

fn is_void_element(tag_name: &str) -> bool {
    matches!(
        tag_name.to_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn node_is_element_named(node: &Node, expected: &str) -> bool {
    match node.node_type() {
        NodeType::Element { tag_name, .. } => tag_name.eq_ignore_ascii_case(expected),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(node: &Node, out: &mut Vec<String>) {
        if let NodeType::Element { tag_name, .. } = node.node_type() {
            out.push(tag_name.clone());
        }
        for child in node.children() {
            tags(child, out);
        }
    }

    #[test]
    fn old_doctypes_ask_for_quirks_mode() {
        let quirks = |html: &str| {
            let mut parser = Parser::new(html.into());
            parser.parse();
            parser.quirks()
        };
        assert!(quirks("<html><body>x</body></html>"));
        assert!(quirks("<p>x</p><!DOCTYPE html>"));
        assert!(quirks("<!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 4.01 Transitional//EN'><p>x"));
        assert!(quirks("<!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 3.2 Final//EN'><p>x"));
        assert!(!quirks("<!-- note --><!doctype html><p>x"));
        assert!(!quirks("<!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 4.01 Transitional//EN' 'http://www.w3.org/TR/html4/loose.dtd'><p>x"));
        assert!(!quirks("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'><p>x"));
    }

    #[test]
    fn content_after_body_and_html_goes_into_the_body() {
        let dom = Parser::new("<html><head></head><body><p>a</p></body></html> <script>x()</script><div>late</div>".into()).parse();
        let root = dom.root().expect("root");
        let html = root.children().iter().find(|c| node_is_element_named(c, "html")).expect("html");
        let body = html.children().iter().find(|c| node_is_element_named(c, "body")).expect("body");
        let mut found = Vec::new();
        tags(body, &mut found);
        assert_eq!(found, ["body", "p", "script", "div"]);
    }

    /// The tree as short markup: text as is, elements as `name(children)`.
    fn outline(nodes: &[Node]) -> String {
        let parts: Vec<String> = nodes
            .iter()
            .map(|node| match node.node_type() {
                NodeType::Element { tag_name, .. } => format!("{tag_name}({})", outline(node.children())),
                NodeType::Text(text) => text.clone(),
                NodeType::Comment(_) => "#".into(),
            })
            .collect();
        parts.join(" ")
    }

    fn document(html: &str) -> String {
        outline(Parser::new(html.into()).parse().root().expect("root").children())
    }

    fn fragment(html: &str) -> String {
        outline(&Parser::parse_fragment(html.into()))
    }

    #[test]
    fn missing_html_head_and_body_are_implied() {
        assert_eq!(document("<!doctype html><title>t</title><style>a{}</style><p>x"), "html(head(title(t) style(a{})) body(p(x)))");
        assert_eq!(document("plain"), "html(head() body(plain))");
        assert_eq!(document("<html><body><p>x</p></body></html>"), "html(head() body(p(x)))");
        assert_eq!(document("<head></head><link><h1>x</h1>"), "html(head(link()) body(h1(x)))");
        assert_eq!(document("<p>a<meta><body class=k>b"), "html(head() body(p(a meta() b)))");
    }

    #[test]
    fn optional_end_tags_close_themselves() {
        assert_eq!(fragment("<ul><li>a<li>b<ul><li>c</ul><li>d</ul>"), "ul(li(a) li(b ul(li(c))) li(d))");
        assert_eq!(fragment("<p>a<p>b<div>c</div>d"), "p(a) p(b) div(c) d");
        assert_eq!(fragment("<dl><dt>a<dd>b<dt>c</dl>"), "dl(dt(a) dd(b) dt(c))");
        assert_eq!(fragment("<select><option>a<option>b<optgroup><option>c</select>"), "select(option(a) option(b) optgroup(option(c)))");
        assert_eq!(fragment("<h1>a</h2>b"), "h1(a) b");
    }

    #[test]
    fn tables_get_their_sections_rows_and_cells() {
        assert_eq!(fragment("<table><caption>k<tr><th>a<td>b<tr><td>c</table>d"), "table(caption(k) tbody(tr(th(a) td(b)) tr(td(c)))) d");
        assert_eq!(fragment("<table><thead><tr><td>a<tbody><tr><td><table><tr><td>b</table>c</table>"), "table(thead(tr(td(a))) tbody(tr(td(table(tbody(tr(td(b)))) c))))");
        assert_eq!(fragment("<table>x<div>y</div><tr><td>a</table>"), "x div(y) table(tbody(tr(td(a))))");
        assert_eq!(fragment("<tr><td>a<td>b"), "tr(td(a) td(b))");
    }

    #[test]
    fn inline_elements_cross_block_boundaries() {
        assert_eq!(fragment("<b>a<i>b</b>c</i>d"), "b(a i(b)) i(c) d");
        assert_eq!(fragment("<p><b>a<p>b</b>c"), "p(b(a)) p(b(b) c)");
        assert_eq!(fragment("<b>a<div>b</b>c</div>d"), "b(a) div(b(b) c) d");
        assert_eq!(fragment("<a>a<div>b</div></a>c"), "a(a div(b)) c");
        assert_eq!(fragment("<a>a<a>b</a>"), "a(a) a(b)");
    }

    #[test]
    fn stray_end_tags_and_self_closing_tags_follow_html() {
        assert_eq!(fragment("<div>a</span></section>b</div>c</div>d"), "div(a b) c d");
        assert_eq!(fragment("<div/>a"), "div(a)");
        assert_eq!(fragment("<svg><g/><path/></svg>a"), "svg(g() path()) a");
        assert_eq!(fragment("a</p>b</br>c"), "a p() b br() c");
    }
}
