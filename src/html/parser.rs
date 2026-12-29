//! Builds the tree from the tokens by the HTML standard's tree construction rules: implied and
//! misnested tags, tables, and SVG and MathML inside HTML end up where every browser puts them.

use super::tokenizer::{RawText, Tag, Token, Tokenizer};
use crate::dom::{Attribute, DomTree, Node, NodeType, attribute_name};
use log::info;

/// Below this depth elements go beside, not into, each other, so that no page can make a tree
/// too deep to walk.
const MAX_DEPTH: usize = 512;

/// The place of a node in the tree under construction.
type Id = usize;
const DOCUMENT: Id = 0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Space {
    Html,
    Svg,
    Math,
}

struct Entry {
    node: Node,
    name: String,
    space: Space,
    parent: Option<Id>,
    children: Vec<Id>,
}

/// Where in the document the next token stands.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    InTable,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
}

/// What ends the search for an element an end tag names.
#[derive(Clone, Copy)]
enum Scope {
    Plain,
    ListItem,
    Button,
    Table,
}

fn is_special(name: &str) -> bool {
    matches!(
        name,
        "address" | "applet" | "area" | "article" | "aside" | "base" | "basefont" | "bgsound" | "blockquote" | "body" | "br" | "button" | "caption"
            | "center" | "col" | "colgroup" | "dd" | "details" | "dir" | "div" | "dl" | "dt" | "embed" | "fieldset" | "figcaption" | "figure" | "footer"
            | "form" | "frame" | "frameset" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "head" | "header" | "hgroup" | "hr" | "html" | "iframe" | "img"
            | "input" | "keygen" | "li" | "link" | "listing" | "main" | "marquee" | "menu" | "meta" | "nav" | "noembed" | "noframes" | "noscript"
            | "object" | "ol" | "p" | "param" | "plaintext" | "pre" | "script" | "search" | "section" | "select" | "source" | "style" | "summary"
            | "table" | "tbody" | "td" | "template" | "textarea" | "tfoot" | "th" | "thead" | "title" | "tr" | "track" | "ul" | "wbr" | "xmp"
    )
}

fn is_heading(name: &str) -> bool {
    matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn is_formatting(name: &str) -> bool {
    matches!(name, "a" | "b" | "big" | "code" | "em" | "font" | "i" | "nobr" | "s" | "small" | "strike" | "strong" | "tt" | "u")
}

/// Elements that end by themselves when something else begins or ends.
fn is_implied_end(name: &str) -> bool {
    matches!(name, "dd" | "dt" | "li" | "optgroup" | "option" | "p" | "rb" | "rp" | "rt" | "rtc")
}

fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0c' | '\r')
}

/// The SVG elements with capitals in their names.
const CASED_SVG: &[&str] = &[
    "altGlyph", "altGlyphDef", "altGlyphItem", "animateColor", "animateMotion", "animateTransform", "clipPath", "feBlend", "feColorMatrix",
    "feComponentTransfer", "feComposite", "feConvolveMatrix", "feDiffuseLighting", "feDisplacementMap", "feDistantLight", "feDropShadow", "feFlood",
    "feFuncA", "feFuncB", "feFuncG", "feFuncR", "feGaussianBlur", "feImage", "feMerge", "feMergeNode", "feMorphology", "feOffset", "fePointLight",
    "feSpecularLighting", "feSpotLight", "feTile", "feTurbulence", "foreignObject", "glyphRef", "linearGradient", "radialGradient", "textPath",
];

/// The doctype's name, public and system identifiers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doctype {
    pub name: String,
    pub public: Option<String>,
    pub system: Option<String>,
}

impl Doctype {
    fn read(text: &str) -> Self {
        let text = text.trim_start_matches(is_blank);
        let at = text.find(is_blank).unwrap_or(text.len());
        let (name, rest) = text.split_at(at);
        let rest = rest.trim_matches(is_blank);
        let mut ids = Vec::new();
        let mut left = rest.get(6..).unwrap_or("").trim_start_matches(is_blank);
        while let Some(quote) = left.chars().next().filter(|c| matches!(c, '"' | '\'')) {
            let inside = &left[1..];
            let end = inside.find(quote).unwrap_or(inside.len());
            ids.push(inside[..end].to_string());
            left = inside.get(end + 1..).unwrap_or("").trim_start_matches(is_blank);
        }
        let mut ids = ids.into_iter();
        let word = rest.get(..6).unwrap_or("");
        let public = if word.eq_ignore_ascii_case("public") { ids.next() } else { None };
        let system = if public.is_some() || word.eq_ignore_ascii_case("system") { ids.next() } else { None };
        Self { name: name.to_ascii_lowercase(), public, system }
    }

    /// Whether it asks for the layout rules browsers had before there were standards.
    fn asks_for_quirks(&self) -> bool {
        if self.name != "html" {
            return true;
        }
        let public = self.public.as_deref().unwrap_or_default().to_ascii_lowercase();
        if ["-//w3c//dtd html 4.01 transitional//", "-//w3c//dtd html 4.01 frameset//"].iter().any(|id| public.starts_with(id)) {
            return self.system.is_none();
        }
        ["-//ietf//", "-//w3c//dtd html 3", "-//w3c//dtd html 4.0 ", "-//w3c//dtd w3 html", "-//w3o//", "-//netscape", "-//microsoft"]
            .iter()
            .any(|id| public.starts_with(id))
            && public != "-//w3c//dtd html 4.0//en"
    }
}

fn element(name: String, attributes: Vec<Attribute>) -> Node {
    Node::new(NodeType::Element { tag_name: name, attributes, events: Vec::new() })
}

pub struct Parser {
    tokenizer: Tokenizer,
    entries: Vec<Entry>,
    /// The open elements, the outermost first.
    stack: Vec<Id>,
    /// Open formatting elements, which begin again after a block ends them; `None` is a marker
    /// that keeps those outside a cell or the like from coming in.
    formatting: Vec<Option<Id>>,
    mode: Mode,
    template_modes: Vec<Mode>,
    /// The element whose content is parsed, for a fragment.
    context: Option<(String, Space)>,
    form: Option<Id>,
    /// Content a table cannot hold is put in front of it.
    foster: bool,
    frameset_ok: bool,
    /// The document runs scripts, so `<noscript>` holds text.
    scripting: bool,
    /// No doctype, or an old one: the page is laid out by the rules browsers had then.
    quirks: bool,
    doctype: Option<Doctype>,
}

impl Parser {
    pub fn new(html: String) -> Self {
        let document = Entry { node: element("#document".into(), Vec::new()), name: "#document".into(), space: Space::Html, parent: None, children: Vec::new() };
        Self {
            tokenizer: Tokenizer::new(html),
            entries: vec![document],
            stack: Vec::new(),
            formatting: Vec::new(),
            mode: Mode::Initial,
            template_modes: Vec::new(),
            context: None,
            form: None,
            foster: false,
            frameset_ok: true,
            scripting: true,
            quirks: true,
            doctype: None,
        }
    }

    /// Parses markup that goes inside a `<div>`.
    pub fn parse_fragment(html: String) -> Vec<Node> {
        Self::parse_fragment_in(html, "div", false)
    }

    /// Parses markup that goes inside an element named `context`, one of SVG's when `svg`.
    pub fn parse_fragment_in(html: String, context: &str, svg: bool) -> Vec<Node> {
        let mut parser = Self::new(html);
        // Without tags it is all text, which most elements take as it is.
        if !parser.tokenizer.has_markup() && !matches!(context, "html" | "table" | "tbody" | "thead" | "tfoot" | "tr" | "colgroup" | "frameset") {
            return match parser.tokenizer.next_token() {
                Some(Token::Text(text)) if !text.is_empty() => vec![Node::new(NodeType::Text(text))],
                _ => Vec::new(),
            };
        }
        parser.quirks = false;
        let space = if svg { Space::Svg } else { Space::Html };
        parser.context = Some((context.to_ascii_lowercase(), space));
        let root = parser.create("html".into(), Vec::new(), Space::Html);
        parser.attach(root, (DOCUMENT, None));
        parser.stack.push(root);
        if context == "template" {
            parser.template_modes.push(Mode::InTemplate);
        }
        parser.reset_mode();
        let raw = match context {
            _ if svg => None,
            "title" | "textarea" => Some(RawText::Escapable),
            "style" | "xmp" | "iframe" | "noembed" | "noframes" | "script" => Some(RawText::Raw),
            _ => None,
        };
        if raw.is_some() {
            let text = parser.tokenizer.plain_text();
            let text = if raw == Some(RawText::Escapable) { super::entities::decode_html_entities(&text) } else { text };
            return if text.is_empty() { Vec::new() } else { vec![Node::new(NodeType::Text(text))] };
        }
        parser.run();
        let mut root = parser.assemble(root);
        std::mem::take(root.children_mut())
    }

    /// Parses XML: names as written, and nothing implied.
    pub fn parse_xml(xml: String) -> Vec<Node> {
        let mut parser = Self::new(String::new());
        parser.tokenizer = Tokenizer::xml(xml);
        parser.stack.push(DOCUMENT);
        while let Some(token) = parser.tokenizer.next_token() {
            match token {
                Token::Start(tag) => {
                    let attributes = cased(tag.attributes);
                    parser.insert(tag.name, attributes, Space::Svg);
                    if tag.self_closing {
                        parser.stack.pop();
                    }
                }
                Token::End(name) => {
                    if let Some(at) = parser.stack.iter().rposition(|id| parser.entries[*id].name == name).filter(|at| *at > 0) {
                        parser.stack.truncate(at);
                    }
                }
                Token::Text(text) => parser.append_text(&text),
                Token::Comment(text) => parser.comment(text),
                Token::Doctype(_) => {}
            }
        }
        let mut root = parser.assemble(DOCUMENT);
        std::mem::take(root.children_mut())
    }

    /// Whether the document will run scripts (the default): it decides how `<noscript>` parses.
    pub fn set_scripting(&mut self, scripting: bool) {
        self.scripting = scripting;
    }

    pub fn parse(&mut self) -> DomTree {
        self.run();
        let mut dom = DomTree::new();
        dom.set_root(self.assemble(DOCUMENT));
        info!(target: "html", "HTML parsing complete");
        dom
    }

    /// Whether the parsed page is in quirks mode.
    pub fn quirks(&self) -> bool {
        self.quirks
    }

    pub fn doctype(&self) -> Option<&Doctype> {
        self.doctype.as_ref()
    }

    fn run(&mut self) {
        loop {
            let foreign = self.adjusted_space() != Space::Html;
            self.tokenizer.set_foreign(foreign);
            let Some(token) = self.tokenizer.next_token() else { break };
            self.token(token);
        }
        // The html, head and body the markup left out.
        while let Mode::Initial | Mode::BeforeHtml | Mode::BeforeHead | Mode::InHead | Mode::InHeadNoscript | Mode::AfterHead = self.mode {
            self.imply_next();
        }
    }

    /// The tree under `root`, put together from the leaves up.
    fn assemble(&mut self, root: Id) -> Node {
        let mut order = vec![root];
        let mut at = 0;
        while at < order.len() {
            order.extend_from_slice(&self.entries[order[at]].children);
            at += 1;
        }
        // Children come after their parents in `order`, so going back every child is whole when
        // it is moved into its parent.
        let mut done: Vec<Option<Node>> = Vec::new();
        done.resize_with(self.entries.len(), || None);
        for id in order.into_iter().rev() {
            let entry = &mut self.entries[id];
            let placeholder = Node::with_id(NodeType::Text(String::new()), 0);
            let mut node = std::mem::replace(&mut entry.node, placeholder);
            let children = std::mem::take(&mut entry.children);
            *node.children_mut() = children.into_iter().filter_map(|child| done[child].take()).collect();
            done[id] = Some(node);
        }
        done[root].take().unwrap_or_else(|| element("#document".into(), Vec::new()))
    }

    // ---- the tree

    fn create(&mut self, name: String, attributes: Vec<Attribute>, space: Space) -> Id {
        let node = element(name.clone(), attributes);
        self.entries.push(Entry { node, name, space, parent: None, children: Vec::new() });
        self.entries.len() - 1
    }

    fn detach(&mut self, id: Id) {
        if let Some(parent) = self.entries[id].parent.take() {
            self.entries[parent].children.retain(|child| *child != id);
        }
    }

    /// Puts a node into `place`: a parent, and the child it goes in front of.
    fn attach(&mut self, id: Id, (parent, before): (Id, Option<Id>)) {
        self.detach(id);
        self.entries[id].parent = Some(parent);
        let children = &mut self.entries[parent].children;
        match before.and_then(|before| children.iter().rposition(|child| *child == before)) {
            Some(at) => children.insert(at, id),
            None => children.push(id),
        }
    }

    fn name(&self, id: Id) -> &str {
        &self.entries[id].name
    }

    /// Whether `id` is the HTML element `name`.
    fn is(&self, id: Id, name: &str) -> bool {
        let entry = &self.entries[id];
        entry.space == Space::Html && entry.name == name
    }

    fn current(&self) -> Id {
        self.stack.last().copied().unwrap_or(DOCUMENT)
    }

    fn current_is(&self, names: &[&str]) -> bool {
        let entry = &self.entries[self.current()];
        entry.space == Space::Html && names.contains(&entry.name.as_str())
    }

    /// The namespace of the current element; of the context, at the top of a fragment.
    fn adjusted_space(&self) -> Space {
        match &self.context {
            Some((_, space)) if self.stack.len() == 1 => *space,
            _ if self.stack.is_empty() => Space::Html,
            _ => self.entries[self.current()].space,
        }
    }

    /// Where a node goes that is added inside `target`.
    fn place(&self, target: Option<Id>) -> (Id, Option<Id>) {
        let target = target.unwrap_or_else(|| self.current());
        if self.foster && self.entries[target].space == Space::Html && matches!(self.name(target), "table" | "tbody" | "tfoot" | "thead" | "tr") {
            let last = |name: &str| self.stack.iter().rposition(|id| self.is(*id, name));
            let (template, table) = (last("template"), last("table"));
            if let Some(template) = template
                && table.is_none_or(|table| template > table)
            {
                return (self.stack[template], None);
            }
            let Some(table) = table else { return (self.stack[0], None) };
            if let Some(parent) = self.entries[self.stack[table]].parent {
                return (parent, Some(self.stack[table]));
            }
            return (self.stack[table.saturating_sub(1)], None);
        }
        if self.stack.len() > MAX_DEPTH
            && let Some(parent) = self.entries[self.stack[MAX_DEPTH]].parent
        {
            return (parent, None);
        }
        (target, None)
    }

    fn insert(&mut self, name: String, attributes: Vec<Attribute>, space: Space) -> Id {
        let id = self.create(name, attributes, space);
        self.attach(id, self.place(None));
        self.stack.push(id);
        id
    }

    fn insert_html(&mut self, tag: Tag) -> Id {
        self.insert(tag.name, tag.attributes, Space::Html)
    }

    /// Inserts an element that holds nothing.
    fn insert_void(&mut self, tag: Tag) {
        self.insert_html(tag);
        self.stack.pop();
    }

    /// Inserts an element that holds text up to its end tag.
    fn insert_raw(&mut self, tag: Tag, how: RawText) {
        let name = tag.name.clone();
        self.insert_html(tag);
        if name == "textarea" {
            self.tokenizer.skip_line_break();
        }
        let text = self.tokenizer.raw_text(&name, how);
        let foster = std::mem::replace(&mut self.foster, false);
        self.append_text(&text);
        self.foster = foster;
        self.stack.pop();
    }

    fn append_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let (parent, before) = self.place(None);
        let children = &self.entries[parent].children;
        let at = before.and_then(|before| children.iter().rposition(|child| *child == before)).unwrap_or(children.len());
        if let Some(previous) = at.checked_sub(1).map(|at| children[at])
            && let NodeType::Text(known) = self.entries[previous].node.node_type_mut()
        {
            known.push_str(text);
            return;
        }
        let id = self.add_leaf(NodeType::Text(text.to_string()));
        self.attach(id, (parent, before));
    }

    fn add_leaf(&mut self, kind: NodeType) -> Id {
        self.entries.push(Entry { node: Node::new(kind), name: String::new(), space: Space::Html, parent: None, children: Vec::new() });
        self.entries.len() - 1
    }

    fn comment(&mut self, text: String) {
        let id = self.add_leaf(NodeType::Comment(text));
        self.attach(id, self.place(None));
    }

    fn merge_attributes(&mut self, id: Id, attributes: Vec<Attribute>) {
        for attribute in attributes {
            if self.entries[id].node.get_attribute(&attribute.name).is_none() {
                self.entries[id].node.set_attribute(&attribute.name, &attribute.value);
            }
        }
    }

    // ---- the open elements

    fn open(&self, name: &str) -> bool {
        self.stack.iter().any(|id| self.is(*id, name))
    }

    /// The body, when it is the second open element.
    fn body(&self) -> Option<Id> {
        self.stack.get(1).copied().filter(|id| self.is(*id, "body"))
    }

    fn in_scope_where(&self, wanted: impl Fn(Id) -> bool, scope: Scope) -> bool {
        for &id in self.stack.iter().rev() {
            if wanted(id) {
                return true;
            }
            let entry = &self.entries[id];
            let name = entry.name.as_str();
            let stops = match (entry.space, scope) {
                (Space::Html, Scope::Table) => matches!(name, "html" | "table" | "template"),
                (_, Scope::Table) => false,
                (Space::Html, _) => {
                    matches!(name, "applet" | "caption" | "html" | "table" | "td" | "th" | "marquee" | "object" | "select" | "template")
                        || matches!(scope, Scope::ListItem) && matches!(name, "ol" | "ul")
                        || matches!(scope, Scope::Button) && name == "button"
                }
                (Space::Svg, _) => matches!(name, "foreignObject" | "desc" | "title"),
                (Space::Math, _) => matches!(name, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml"),
            };
            if stops {
                return false;
            }
        }
        false
    }

    fn in_scope(&self, name: &str, scope: Scope) -> bool {
        self.in_scope_where(|id| self.is(id, name), scope)
    }

    /// Closes open elements up to and including the innermost named one of `names`.
    fn pop_until(&mut self, names: &[&str]) {
        while let Some(id) = self.stack.pop() {
            if self.entries[id].space == Space::Html && names.contains(&self.name(id)) {
                break;
            }
        }
    }

    /// Closes open elements until one of `names`, `template` or `html` is the current one.
    fn clear_to(&mut self, names: &[&str]) {
        while !self.stack.is_empty() && !self.current_is(names) && !self.current_is(&["template", "html"]) {
            self.stack.pop();
        }
    }

    fn imply_end_tags(&mut self, except: &str) {
        while self.entries[self.current()].space == Space::Html && is_implied_end(self.name(self.current())) && self.name(self.current()) != except {
            self.stack.pop();
        }
    }

    fn close_p(&mut self) {
        if self.in_scope("p", Scope::Button) {
            self.imply_end_tags("p");
            self.pop_until(&["p"]);
        }
    }

    fn close_cell(&mut self) {
        self.imply_end_tags("");
        self.pop_until(&["td", "th"]);
        self.clear_formatting();
        self.mode = Mode::InRow;
    }

    /// Finds the mode again from the elements that are open.
    fn reset_mode(&mut self) {
        for at in (0..self.stack.len()).rev() {
            let id = self.stack[at];
            let last = at == 0;
            let name = match &self.context {
                Some((name, Space::Html)) if last => name.as_str(),
                Some(_) if last => "",
                _ if self.entries[id].space != Space::Html => continue,
                _ => self.name(id),
            };
            self.mode = match name {
                "td" | "th" if !last => Mode::InCell,
                "tr" => Mode::InRow,
                "tbody" | "thead" | "tfoot" => Mode::InTableBody,
                "caption" => Mode::InCaption,
                "colgroup" => Mode::InColumnGroup,
                "table" => Mode::InTable,
                "template" => self.template_modes.last().copied().unwrap_or(Mode::InTemplate),
                "head" if !last => Mode::InHead,
                "body" => Mode::InBody,
                "frameset" => Mode::InFrameset,
                "html" => Mode::BeforeHead,
                _ if last => Mode::InBody,
                _ => continue,
            };
            return;
        }
        self.mode = Mode::InBody;
    }

    // ---- formatting elements

    fn clear_formatting(&mut self) {
        while let Some(Some(_)) = self.formatting.pop() {}
    }

    fn push_formatting(&mut self, id: Id) {
        // At most three alike since the last marker.
        let mut alike = 0;
        for at in (0..self.formatting.len()).rev() {
            let Some(known) = self.formatting[at] else { break };
            if self.name(known) == self.name(id) && self.same_attributes(known, id) {
                alike += 1;
                if alike == 3 {
                    self.formatting.remove(at);
                    break;
                }
            }
        }
        self.formatting.push(Some(id));
    }

    fn same_attributes(&self, a: Id, b: Id) -> bool {
        match (self.entries[a].node.node_type(), self.entries[b].node.node_type()) {
            (NodeType::Element { attributes: a, .. }, NodeType::Element { attributes: b, .. }) => a.len() == b.len() && a.iter().all(|x| b.iter().any(|y| x.name == y.name && x.value == y.value)),
            _ => false,
        }
    }

    /// Another element like `id`, not in the tree yet.
    fn copy(&mut self, id: Id) -> Id {
        let name = self.entries[id].name.clone();
        let attributes = match self.entries[id].node.node_type() {
            NodeType::Element { attributes, .. } => attributes.clone(),
            _ => Vec::new(),
        };
        self.create(name, attributes, Space::Html)
    }

    /// Begins the formatting elements again that a block ended.
    fn reconstruct(&mut self) {
        let from = self.formatting.iter().rposition(|entry| entry.is_none_or(|id| self.stack.contains(&id))).map_or(0, |at| at + 1);
        for at in from..self.formatting.len() {
            let Some(id) = self.formatting[at] else { continue };
            let copy = self.copy(id);
            self.attach(copy, self.place(None));
            self.stack.push(copy);
            self.formatting[at] = Some(copy);
        }
    }

    /// Ends the formatting element `name`, also when blocks began inside it: they keep what they
    /// have so far in a copy of the element. This is the standard's adoption agency algorithm.
    fn end_formatting(&mut self, name: &str) {
        let current = self.current();
        if self.is(current, name) && !self.formatting.contains(&Some(current)) {
            self.stack.pop();
            return;
        }
        for _ in 0..8 {
            let since = self.formatting.iter().rposition(Option::is_none).map_or(0, |at| at + 1);
            let Some(listed) = (since..self.formatting.len()).rev().find(|at| self.formatting[*at].is_some_and(|id| self.name(id) == name)) else {
                self.end_any(name);
                return;
            };
            let Some(element) = self.formatting[listed] else { return };
            let Some(open) = self.stack.iter().rposition(|id| *id == element) else {
                self.formatting.remove(listed);
                return;
            };
            if !self.in_scope_where(|id| id == element, Scope::Plain) {
                return;
            }
            let furthest = (open + 1..self.stack.len()).find(|at| {
                let entry = &self.entries[self.stack[*at]];
                match entry.space {
                    Space::Html => is_special(&entry.name),
                    Space::Svg => matches!(entry.name.as_str(), "foreignObject" | "desc" | "title"),
                    Space::Math => matches!(entry.name.as_str(), "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml"),
                }
            });
            let Some(furthest_at) = furthest else {
                self.stack.truncate(open);
                self.formatting.remove(listed);
                return;
            };
            let block = self.stack[furthest_at];
            let above = self.stack[open.saturating_sub(1)];
            let mut bookmark = listed;
            let mut last = block;
            let mut at = furthest_at;
            let mut inner = 0;
            loop {
                inner += 1;
                at -= 1;
                let node = self.stack[at];
                if node == element {
                    break;
                }
                let mut entry = self.formatting.iter().position(|known| *known == Some(node));
                if inner > 3
                    && let Some(gone) = entry.take()
                {
                    self.formatting.remove(gone);
                    if gone < bookmark {
                        bookmark -= 1;
                    }
                }
                let Some(entry) = entry else {
                    self.stack.remove(at);
                    continue;
                };
                let copy = self.copy(node);
                self.formatting[entry] = Some(copy);
                self.stack[at] = copy;
                if last == block {
                    bookmark = entry + 1;
                }
                self.attach(last, (copy, None));
                last = copy;
            }
            self.attach(last, self.place(Some(above)));
            let copy = self.copy(element);
            for child in std::mem::take(&mut self.entries[block].children) {
                self.entries[child].parent = Some(copy);
                self.entries[copy].children.push(child);
            }
            self.attach(copy, (block, None));
            if let Some(old) = self.formatting.iter().position(|known| *known == Some(element)) {
                self.formatting.remove(old);
                if old < bookmark {
                    bookmark -= 1;
                }
            }
            self.formatting.insert(bookmark.min(self.formatting.len()), Some(copy));
            self.stack.retain(|id| *id != element);
            let after = self.stack.iter().position(|id| *id == block).map_or(self.stack.len(), |at| at + 1);
            self.stack.insert(after, copy);
        }
    }

    /// An end tag with no rule of its own.
    fn end_any(&mut self, name: &str) {
        for at in (0..self.stack.len()).rev() {
            let id = self.stack[at];
            if self.is(id, name) {
                self.imply_end_tags(name);
                self.stack.truncate(at.max(usize::from(self.context.is_some())));
                return;
            }
            if self.entries[id].space == Space::Html && is_special(self.name(id)) {
                return;
            }
        }
    }

    // ---- tokens

    fn token(&mut self, token: Token) {
        match token {
            Token::Text(text) => {
                if self.adjusted_space() != Space::Html && !self.takes_html_text() {
                    if text.contains(|c| !is_blank(c)) {
                        self.frameset_ok = false;
                    }
                    self.append_text(&text.replace('\0', "\u{FFFD}"));
                } else if text.contains('\0') {
                    self.text(&text.replace('\0', ""));
                } else {
                    self.text(&text);
                }
            }
            Token::Comment(text) => match self.mode {
                Mode::AfterBody if self.context.is_none() => {
                    let id = self.add_leaf(NodeType::Comment(text));
                    self.attach(id, (self.stack.first().copied().unwrap_or(DOCUMENT), None));
                }
                _ => self.comment(text),
            },
            Token::Doctype(text) => {
                if self.mode == Mode::Initial {
                    let doctype = Doctype::read(&text);
                    self.quirks = doctype.asks_for_quirks();
                    self.doctype = Some(doctype);
                    self.mode = Mode::BeforeHtml;
                }
            }
            Token::Start(tag) => {
                if self.adjusted_space() != Space::Html && !self.takes_html_tag(&tag.name) {
                    self.start_foreign(tag);
                } else {
                    self.start(tag);
                }
            }
            Token::End(name) => {
                if self.adjusted_space() != Space::Html && !self.stack.is_empty() {
                    self.end_foreign(&name);
                } else {
                    self.end(&name);
                }
            }
        }
    }

    /// Whether text here follows HTML's rules though the current element is SVG or MathML.
    fn takes_html_text(&self) -> bool {
        self.is_html_point() || self.entries[self.current()].space == Space::Math && matches!(self.name(self.current()), "mi" | "mo" | "mn" | "ms" | "mtext")
    }

    fn takes_html_tag(&self, tag: &str) -> bool {
        let entry = &self.entries[self.current()];
        self.is_html_point()
            || entry.space == Space::Math
                && (matches!(entry.name.as_str(), "mi" | "mo" | "mn" | "ms" | "mtext") && !matches!(tag, "mglyph" | "malignmark") || entry.name == "annotation-xml" && tag == "svg")
    }

    /// An SVG or MathML element that holds HTML.
    fn is_html_point(&self) -> bool {
        if self.stack.len() == 1
            && let Some((name, Space::Svg)) = &self.context
        {
            return matches!(name.as_str(), "foreignobject" | "desc" | "title");
        }
        let entry = &self.entries[self.current()];
        match entry.space {
            Space::Html => false,
            Space::Svg => matches!(entry.name.as_str(), "foreignObject" | "desc" | "title"),
            Space::Math => entry.name == "annotation-xml" && entry.node.get_attribute("encoding").is_some_and(|e| e.eq_ignore_ascii_case("text/html") || e.eq_ignore_ascii_case("application/xhtml+xml")),
        }
    }

    fn start_foreign(&mut self, mut tag: Tag) {
        let name = tag.name.as_str();
        let breaks_out = matches!(
            name,
            "b" | "big" | "blockquote" | "body" | "br" | "center" | "code" | "dd" | "div" | "dl" | "dt" | "em" | "embed" | "h1" | "h2" | "h3" | "h4" | "h5"
                | "h6" | "head" | "hr" | "i" | "img" | "li" | "listing" | "menu" | "meta" | "nobr" | "ol" | "p" | "pre" | "ruby" | "s" | "small" | "span"
                | "strong" | "strike" | "sub" | "sup" | "table" | "tt" | "u" | "ul" | "var"
        ) || name == "font" && tag.attributes.iter().any(|a| matches!(a.name.as_str(), "color" | "face" | "size"));
        if breaks_out {
            self.leave_foreign();
            self.start(tag);
            return;
        }
        let space = self.adjusted_space();
        if space == Space::Svg
            && let Some(cased) = CASED_SVG.iter().find(|cased| cased.eq_ignore_ascii_case(name))
        {
            tag.name = cased.to_string();
        }
        let attributes = cased(tag.attributes);
        self.insert(tag.name, attributes, space);
        if tag.self_closing {
            self.stack.pop();
        }
    }

    /// Closes the SVG and MathML elements down to one that holds HTML.
    fn leave_foreign(&mut self) {
        while self.stack.len() > 1 && self.entries[self.current()].space != Space::Html && !self.takes_html_text() {
            self.stack.pop();
        }
    }

    fn end_foreign(&mut self, name: &str) {
        if matches!(name, "br" | "p") {
            self.leave_foreign();
            self.end(name);
            return;
        }
        for at in (0..self.stack.len()).rev() {
            let id = self.stack[at];
            if at == 0 && self.context.is_some() {
                return;
            }
            if self.entries[id].space == Space::Html {
                self.end(name);
                return;
            }
            if self.name(id).eq_ignore_ascii_case(name) {
                self.stack.truncate(at);
                return;
            }
        }
    }

    // ---- text

    fn text(&mut self, text: &str) {
        let content = text.trim_start_matches(is_blank);
        match self.mode {
            Mode::Initial | Mode::BeforeHtml | Mode::BeforeHead => {
                if !content.is_empty() {
                    self.imply_next();
                    self.text(content);
                }
            }
            Mode::InHead | Mode::InHeadNoscript | Mode::AfterHead | Mode::InColumnGroup => {
                self.append_text(&text[..text.len() - content.len()]);
                if !content.is_empty() {
                    let before = self.mode;
                    self.imply_next();
                    if self.mode != before {
                        self.text(content);
                    }
                }
            }
            Mode::InTable | Mode::InTableBody | Mode::InRow => {
                if content.is_empty() || !self.current_is(&["table", "tbody", "template", "tfoot", "thead", "tr"]) {
                    if content.is_empty() {
                        self.append_text(text);
                    } else {
                        self.text_in_body(text);
                    }
                } else {
                    self.foster = true;
                    self.text_in_body(text);
                    self.foster = false;
                }
            }
            Mode::InFrameset | Mode::AfterFrameset => {
                let blanks: String = text.chars().filter(|c| is_blank(*c)).collect();
                self.append_text(&blanks);
            }
            Mode::AfterBody => {
                if !content.is_empty() {
                    self.mode = Mode::InBody;
                }
                self.text_in_body(text);
            }
            Mode::InBody | Mode::InCaption | Mode::InCell | Mode::InTemplate => self.text_in_body(text),
        }
    }

    fn text_in_body(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.reconstruct();
        if self.frameset_ok && text.contains(|c| !is_blank(c)) {
            self.frameset_ok = false;
        }
        self.append_text(text);
    }

    /// Does what a token that does not belong in this mode implies: the element it left out
    /// begins, or the open one ends.
    fn imply_next(&mut self) {
        match self.mode {
            Mode::Initial => self.mode = Mode::BeforeHtml,
            Mode::BeforeHtml => {
                let html = self.create("html".into(), Vec::new(), Space::Html);
                self.attach(html, (DOCUMENT, None));
                self.stack.push(html);
                self.mode = Mode::BeforeHead;
            }
            Mode::BeforeHead => {
                self.insert("head".into(), Vec::new(), Space::Html);
                self.mode = Mode::InHead;
            }
            Mode::InHead => {
                self.stack.pop();
                self.mode = Mode::AfterHead;
            }
            Mode::InHeadNoscript => {
                self.stack.pop();
                self.mode = Mode::InHead;
            }
            Mode::AfterHead => {
                self.insert("body".into(), Vec::new(), Space::Html);
                self.mode = Mode::InBody;
            }
            Mode::InColumnGroup if self.current_is(&["colgroup"]) => {
                self.stack.pop();
                self.mode = Mode::InTable;
            }
            _ => {}
        }
    }

    // ---- start tags

    fn start(&mut self, tag: Tag) {
        let name = tag.name.as_str();
        match self.mode {
            Mode::Initial => {
                self.mode = Mode::BeforeHtml;
                self.start(tag);
            }
            Mode::BeforeHtml => {
                self.imply_next();
                if name == "html" {
                    self.merge_attributes(self.stack[0], tag.attributes);
                } else {
                    self.start(tag);
                }
            }
            Mode::BeforeHead => match name {
                "html" => self.start_in_body(tag),
                "head" => {
                    self.insert_html(tag);
                    self.mode = Mode::InHead;
                }
                _ => {
                    self.imply_next();
                    self.start(tag);
                }
            },
            Mode::InHead => match name {
                "html" => self.start_in_body(tag),
                "head" => {}
                "base" | "basefont" | "bgsound" | "link" | "meta" | "title" | "noscript" | "noframes" | "style" | "script" | "template" => self.start_in_head(tag),
                _ => {
                    self.imply_next();
                    self.start(tag);
                }
            },
            Mode::InHeadNoscript => match name {
                "basefont" | "bgsound" | "link" | "meta" | "noframes" | "style" => self.start_in_head(tag),
                "head" | "noscript" => {}
                _ => {
                    self.imply_next();
                    self.start(tag);
                }
            },
            Mode::AfterHead => match name {
                "html" => self.start_in_body(tag),
                "body" => {
                    self.insert_html(tag);
                    self.frameset_ok = false;
                    self.mode = Mode::InBody;
                }
                "frameset" => {
                    self.insert_html(tag);
                    self.mode = Mode::InFrameset;
                }
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template" | "title" => {
                    // They still go into the head.
                    let head = self.entries[self.stack[0]].children.iter().copied().find(|id| self.is(*id, "head"));
                    let Some(head) = head else { return };
                    self.stack.push(head);
                    self.start_in_head(tag);
                    self.stack.retain(|id| *id != head);
                }
                "head" => {}
                _ => {
                    self.imply_next();
                    self.start(tag);
                }
            },
            Mode::InBody => self.start_in_body(tag),
            Mode::InTable => self.start_in_table(tag),
            Mode::InTableBody => match name {
                "tr" => {
                    self.clear_to(&["tbody", "tfoot", "thead"]);
                    self.insert_html(tag);
                    self.mode = Mode::InRow;
                }
                "th" | "td" => {
                    self.start(Tag { name: "tr".into(), attributes: Vec::new(), self_closing: false });
                    self.start(tag);
                }
                "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" => {
                    if ["tbody", "thead", "tfoot"].iter().any(|name| self.in_scope(name, Scope::Table)) {
                        self.clear_to(&["tbody", "tfoot", "thead"]);
                        self.stack.pop();
                        self.mode = Mode::InTable;
                        self.start(tag);
                    }
                }
                _ => self.start_in_table(tag),
            },
            Mode::InRow => match name {
                "th" | "td" => {
                    self.clear_to(&["tr"]);
                    self.insert_html(tag);
                    self.mode = Mode::InCell;
                    self.formatting.push(None);
                }
                "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr" => {
                    if self.end_row() {
                        self.start(tag);
                    }
                }
                _ => self.start_in_table(tag),
            },
            Mode::InCell => match name {
                "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {
                    if self.in_scope("td", Scope::Table) || self.in_scope("th", Scope::Table) {
                        self.close_cell();
                        self.start(tag);
                    }
                }
                _ => self.start_in_body(tag),
            },
            Mode::InCaption => match name {
                "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {
                    if self.end_caption() {
                        self.start(tag);
                    }
                }
                _ => self.start_in_body(tag),
            },
            Mode::InColumnGroup => match name {
                "html" => self.start_in_body(tag),
                "col" => self.insert_void(tag),
                "template" => self.start_in_head(tag),
                _ => {
                    self.imply_next();
                    if self.mode != Mode::InColumnGroup {
                        self.start(tag);
                    }
                }
            },
            Mode::InTemplate => {
                let mode = match name {
                    "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template" | "title" => {
                        self.start_in_head(tag);
                        return;
                    }
                    "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => Mode::InTable,
                    "col" => Mode::InColumnGroup,
                    "tr" => Mode::InTableBody,
                    "td" | "th" => Mode::InRow,
                    _ => Mode::InBody,
                };
                self.template_modes.pop();
                self.template_modes.push(mode);
                self.mode = mode;
                self.start(tag);
            }
            Mode::AfterBody => {
                if name == "html" {
                    self.start_in_body(tag);
                } else {
                    self.mode = Mode::InBody;
                    self.start(tag);
                }
            }
            Mode::InFrameset => match name {
                "html" => self.start_in_body(tag),
                "frameset" => {
                    self.insert_html(tag);
                }
                "frame" => self.insert_void(tag),
                "noframes" => self.start_in_head(tag),
                _ => {}
            },
            Mode::AfterFrameset => match name {
                "html" => self.start_in_body(tag),
                "noframes" => self.start_in_head(tag),
                _ => {}
            },
        }
    }

    fn start_in_head(&mut self, tag: Tag) {
        match tag.name.as_str() {
            "title" => self.insert_raw(tag, RawText::Escapable),
            "noscript" if !self.scripting => {
                self.insert_html(tag);
                self.mode = Mode::InHeadNoscript;
            }
            "noscript" | "noframes" | "style" => self.insert_raw(tag, RawText::Raw),
            "script" => self.insert_raw(tag, RawText::Script),
            "template" => {
                self.insert_html(tag);
                self.formatting.push(None);
                self.frameset_ok = false;
                self.mode = Mode::InTemplate;
                self.template_modes.push(Mode::InTemplate);
            }
            _ => self.insert_void(tag),
        }
    }

    fn start_in_table(&mut self, tag: Tag) {
        let implied = |name: &str| Tag { name: name.into(), attributes: Vec::new(), self_closing: false };
        match tag.name.as_str() {
            "caption" => {
                self.clear_to(&["table"]);
                self.formatting.push(None);
                self.insert_html(tag);
                self.mode = Mode::InCaption;
            }
            "colgroup" => {
                self.clear_to(&["table"]);
                self.insert_html(tag);
                self.mode = Mode::InColumnGroup;
            }
            "col" => {
                self.start_in_table(implied("colgroup"));
                self.start(tag);
            }
            "tbody" | "tfoot" | "thead" => {
                self.clear_to(&["table"]);
                self.insert_html(tag);
                self.mode = Mode::InTableBody;
            }
            "td" | "th" | "tr" => {
                self.start_in_table(implied("tbody"));
                self.start(tag);
            }
            "table" => {
                if self.in_scope("table", Scope::Table) {
                    self.pop_until(&["table"]);
                    self.reset_mode();
                    self.start(tag);
                }
            }
            "style" | "script" | "template" => self.start_in_head(tag),
            "input" if tag.attributes.iter().any(|a| a.name == "type" && a.value.eq_ignore_ascii_case("hidden")) => self.insert_void(tag),
            "form" => {
                if !self.open("template") && self.form.is_none() {
                    let id = self.insert_html(tag);
                    self.form = Some(id);
                    self.stack.pop();
                }
            }
            _ => {
                self.foster = true;
                self.start_in_body(tag);
                self.foster = false;
            }
        }
    }

    fn start_in_body(&mut self, mut tag: Tag) {
        let name = tag.name.clone();
        let name = name.as_str();
        match name {
            "html" => {
                if !self.open("template")
                    && let Some(&html) = self.stack.first()
                {
                    self.merge_attributes(html, tag.attributes);
                }
            }
            "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template" | "title" => self.start_in_head(tag),
            "body" => {
                if let Some(body) = self.body()
                    && !self.open("template")
                {
                    self.frameset_ok = false;
                    self.merge_attributes(body, tag.attributes);
                }
            }
            "frameset" => {
                if let Some(body) = self.body()
                    && self.frameset_ok
                {
                    self.detach(body);
                    self.stack.truncate(1);
                    self.insert_html(tag);
                    self.mode = Mode::InFrameset;
                }
            }
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog" | "dir" | "div" | "dl" | "fieldset" | "figcaption" | "figure"
            | "footer" | "header" | "hgroup" | "main" | "menu" | "nav" | "ol" | "p" | "search" | "section" | "summary" | "ul" => {
                self.close_p();
                self.insert_html(tag);
            }
            _ if is_heading(name) => {
                self.close_p();
                if self.entries[self.current()].space == Space::Html && is_heading(self.name(self.current())) {
                    self.stack.pop();
                }
                self.insert_html(tag);
            }
            "pre" | "listing" => {
                self.close_p();
                self.insert_html(tag);
                self.tokenizer.skip_line_break();
                self.frameset_ok = false;
            }
            "form" => {
                let template = self.open("template");
                if self.form.is_none() || template {
                    self.close_p();
                    let id = self.insert_html(tag);
                    if !template {
                        self.form = Some(id);
                    }
                }
            }
            "li" | "dd" | "dt" => {
                self.frameset_ok = false;
                for at in (0..self.stack.len()).rev() {
                    let id = self.stack[at];
                    if self.entries[id].space != Space::Html {
                        continue;
                    }
                    let open = self.name(id);
                    if if name == "li" { open == "li" } else { matches!(open, "dd" | "dt") } {
                        let open = open.to_string();
                        self.imply_end_tags(&open);
                        self.pop_until(&[&open]);
                        break;
                    }
                    if is_special(open) && !matches!(open, "address" | "div" | "p") {
                        break;
                    }
                }
                self.close_p();
                self.insert_html(tag);
            }
            "plaintext" => {
                self.close_p();
                self.insert_html(tag);
                let text = self.tokenizer.plain_text();
                self.append_text(&text);
            }
            "button" => {
                if self.in_scope("button", Scope::Plain) {
                    self.imply_end_tags("");
                    self.pop_until(&["button"]);
                }
                self.reconstruct();
                self.insert_html(tag);
                self.frameset_ok = false;
            }
            "a" => {
                let since = self.formatting.iter().rposition(Option::is_none).map_or(0, |at| at + 1);
                if let Some(open) = self.formatting[since..].iter().rev().flatten().copied().find(|id| self.name(*id) == "a") {
                    self.end_formatting("a");
                    self.formatting.retain(|known| *known != Some(open));
                    self.stack.retain(|id| *id != open);
                }
                self.reconstruct();
                let id = self.insert_html(tag);
                self.push_formatting(id);
            }
            "nobr" => {
                self.reconstruct();
                if self.in_scope("nobr", Scope::Plain) {
                    self.end_formatting("nobr");
                    self.reconstruct();
                }
                let id = self.insert_html(tag);
                self.push_formatting(id);
            }
            _ if is_formatting(name) => {
                self.reconstruct();
                let id = self.insert_html(tag);
                self.push_formatting(id);
            }
            "applet" | "marquee" | "object" => {
                self.reconstruct();
                self.insert_html(tag);
                self.formatting.push(None);
                self.frameset_ok = false;
            }
            "table" => {
                if !self.quirks {
                    self.close_p();
                }
                self.insert_html(tag);
                self.frameset_ok = false;
                self.mode = Mode::InTable;
            }
            "area" | "br" | "embed" | "img" | "keygen" | "wbr" => {
                self.reconstruct();
                self.insert_void(tag);
                self.frameset_ok = false;
            }
            "input" => {
                if self.in_scope("select", Scope::Plain) {
                    self.pop_until(&["select"]);
                }
                self.reconstruct();
                if !tag.attributes.iter().any(|a| a.name == "type" && a.value.eq_ignore_ascii_case("hidden")) {
                    self.frameset_ok = false;
                }
                self.insert_void(tag);
            }
            "param" | "source" | "track" => self.insert_void(tag),
            "hr" => {
                self.close_p();
                if self.open("select") {
                    self.imply_end_tags("");
                }
                self.insert_void(tag);
                self.frameset_ok = false;
            }
            "image" => {
                tag.name = "img".into();
                self.start_in_body(tag);
            }
            "textarea" => {
                self.reconstruct();
                self.frameset_ok = false;
                self.insert_raw(tag, RawText::Escapable);
            }
            "xmp" => {
                self.close_p();
                self.reconstruct();
                self.frameset_ok = false;
                self.insert_raw(tag, RawText::Raw);
            }
            "iframe" => {
                self.frameset_ok = false;
                self.insert_raw(tag, RawText::Raw);
            }
            "noembed" => self.insert_raw(tag, RawText::Raw),
            "noscript" if self.scripting => self.insert_raw(tag, RawText::Raw),
            "select" => {
                if self.stack.iter().any(|id| self.is(*id, "select")) && self.in_select() {
                    self.pop_until(&["select"]);
                    return;
                }
                self.reconstruct();
                self.insert_html(tag);
                self.frameset_ok = false;
            }
            "option" | "optgroup" => {
                if self.in_select() {
                    self.imply_end_tags(if name == "option" { "optgroup" } else { "" });
                } else if self.current_is(&["option"]) {
                    self.stack.pop();
                }
                self.reconstruct();
                self.insert_html(tag);
            }
            "rb" | "rtc" | "rp" | "rt" => {
                if self.in_scope("ruby", Scope::Plain) {
                    self.imply_end_tags(if matches!(name, "rp" | "rt") { "rtc" } else { "" });
                }
                self.insert_html(tag);
            }
            "math" | "svg" => {
                self.reconstruct();
                let space = if name == "svg" { Space::Svg } else { Space::Math };
                let closed = tag.self_closing;
                self.insert(tag.name, cased(tag.attributes), space);
                if closed {
                    self.stack.pop();
                }
            }
            "caption" | "col" | "colgroup" | "frame" | "head" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {}
            _ => {
                self.reconstruct();
                self.insert_html(tag);
            }
        }
    }

    /// Whether the innermost thing with a scope is a select.
    fn in_select(&self) -> bool {
        self.in_scope("select", Scope::Plain)
    }

    // ---- end tags

    fn end_caption(&mut self) -> bool {
        if !self.in_scope("caption", Scope::Table) {
            return false;
        }
        self.imply_end_tags("");
        self.pop_until(&["caption"]);
        self.clear_formatting();
        self.mode = Mode::InTable;
        true
    }

    fn end_row(&mut self) -> bool {
        if !self.in_scope("tr", Scope::Table) {
            return false;
        }
        self.clear_to(&["tr"]);
        self.stack.pop();
        self.mode = Mode::InTableBody;
        true
    }

    fn end(&mut self, name: &str) {
        match self.mode {
            Mode::Initial | Mode::BeforeHtml | Mode::BeforeHead => {
                if matches!(name, "head" | "body" | "html" | "br") {
                    self.imply_next();
                    self.end(name);
                }
            }
            Mode::InHead => match name {
                "head" => self.imply_next(),
                "body" | "html" | "br" => {
                    self.imply_next();
                    self.end(name);
                }
                "template" => self.end_template(),
                _ => {}
            },
            Mode::InHeadNoscript => match name {
                "noscript" => self.imply_next(),
                "br" => {
                    self.imply_next();
                    self.end(name);
                }
                _ => {}
            },
            Mode::AfterHead => match name {
                "template" => self.end_template(),
                "body" | "html" | "br" => {
                    self.imply_next();
                    self.end(name);
                }
                _ => {}
            },
            Mode::InBody => self.end_in_body(name),
            Mode::InTable => self.end_in_table(name),
            Mode::InTableBody => match name {
                "tbody" | "tfoot" | "thead" => {
                    if self.in_scope(name, Scope::Table) {
                        self.clear_to(&["tbody", "tfoot", "thead"]);
                        self.stack.pop();
                        self.mode = Mode::InTable;
                    }
                }
                "table" => {
                    if ["tbody", "thead", "tfoot"].iter().any(|name| self.in_scope(name, Scope::Table)) {
                        self.clear_to(&["tbody", "tfoot", "thead"]);
                        self.stack.pop();
                        self.mode = Mode::InTable;
                        self.end(name);
                    }
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" | "tr" => {}
                _ => self.end_in_table(name),
            },
            Mode::InRow => match name {
                "tr" => {
                    self.end_row();
                }
                "table" => {
                    if self.end_row() {
                        self.end(name);
                    }
                }
                "tbody" | "tfoot" | "thead" => {
                    if self.in_scope(name, Scope::Table) && self.end_row() {
                        self.end(name);
                    }
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" => {}
                _ => self.end_in_table(name),
            },
            Mode::InCell => match name {
                "td" | "th" => {
                    if self.in_scope(name, Scope::Table) {
                        self.imply_end_tags("");
                        self.pop_until(&[name]);
                        self.clear_formatting();
                        self.mode = Mode::InRow;
                    }
                }
                "body" | "caption" | "col" | "colgroup" | "html" => {}
                "table" | "tbody" | "tfoot" | "thead" | "tr" => {
                    if self.in_scope(name, Scope::Table) {
                        self.close_cell();
                        self.end(name);
                    }
                }
                _ => self.end_in_body(name),
            },
            Mode::InCaption => match name {
                "caption" => {
                    self.end_caption();
                }
                "table" => {
                    if self.end_caption() {
                        self.end(name);
                    }
                }
                "body" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {}
                _ => self.end_in_body(name),
            },
            Mode::InColumnGroup => match name {
                "colgroup" => self.imply_next(),
                "col" => {}
                "template" => self.end_template(),
                _ => {
                    self.imply_next();
                    if self.mode != Mode::InColumnGroup {
                        self.end(name);
                    }
                }
            },
            Mode::InTemplate => {
                if name == "template" {
                    self.end_template();
                }
            }
            Mode::AfterBody => {
                if name != "html" {
                    self.mode = Mode::InBody;
                    self.end(name);
                }
            }
            Mode::InFrameset => {
                if name == "frameset" && self.stack.len() > 1 {
                    self.stack.pop();
                    if self.context.is_none() && !self.current_is(&["frameset"]) {
                        self.mode = Mode::AfterFrameset;
                    }
                }
            }
            Mode::AfterFrameset => {}
        }
    }

    fn end_template(&mut self) {
        if !self.open("template") {
            return;
        }
        while is_implied_end(self.name(self.current())) || matches!(self.name(self.current()), "caption" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr") {
            self.stack.pop();
        }
        self.pop_until(&["template"]);
        self.clear_formatting();
        self.template_modes.pop();
        self.reset_mode();
    }

    fn end_in_table(&mut self, name: &str) {
        match name {
            "table" => {
                if self.in_scope("table", Scope::Table) {
                    self.pop_until(&["table"]);
                    self.reset_mode();
                }
            }
            "body" | "caption" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {}
            "template" => self.end_template(),
            _ => {
                self.foster = true;
                self.end_in_body(name);
                self.foster = false;
            }
        }
    }

    fn end_in_body(&mut self, name: &str) {
        match name {
            "template" => self.end_template(),
            "body" | "html" => {
                if self.in_scope("body", Scope::Plain) {
                    self.mode = Mode::AfterBody;
                }
            }
            "address" | "article" | "aside" | "blockquote" | "button" | "center" | "details" | "dialog" | "dir" | "div" | "dl" | "fieldset" | "figcaption"
            | "figure" | "footer" | "header" | "hgroup" | "listing" | "main" | "menu" | "nav" | "ol" | "pre" | "search" | "section" | "select" | "summary"
            | "ul" => {
                if self.in_scope(name, Scope::Plain) {
                    self.imply_end_tags("");
                    self.pop_until(&[name]);
                }
            }
            "form" => {
                if self.open("template") {
                    if self.in_scope("form", Scope::Plain) {
                        self.imply_end_tags("");
                        self.pop_until(&["form"]);
                    }
                } else if let Some(form) = self.form.take()
                    && self.in_scope_where(|id| id == form, Scope::Plain)
                {
                    self.imply_end_tags("");
                    self.stack.retain(|id| *id != form);
                }
            }
            "p" => {
                if !self.in_scope("p", Scope::Button) {
                    self.insert("p".into(), Vec::new(), Space::Html);
                }
                self.close_p();
            }
            "li" => {
                if self.in_scope("li", Scope::ListItem) {
                    self.imply_end_tags("li");
                    self.pop_until(&["li"]);
                }
            }
            "dd" | "dt" => {
                if self.in_scope(name, Scope::Plain) {
                    self.imply_end_tags(name);
                    self.pop_until(&[name]);
                }
            }
            _ if is_heading(name) => {
                if self.in_scope_where(|id| self.entries[id].space == Space::Html && is_heading(self.name(id)), Scope::Plain) {
                    self.imply_end_tags("");
                    self.pop_until(&["h1", "h2", "h3", "h4", "h5", "h6"]);
                }
            }
            _ if is_formatting(name) => self.end_formatting(name),
            "applet" | "marquee" | "object" => {
                if self.in_scope(name, Scope::Plain) {
                    self.imply_end_tags("");
                    self.pop_until(&[name]);
                    self.clear_formatting();
                }
            }
            "br" => self.start_in_body(Tag { name: "br".into(), attributes: Vec::new(), self_closing: false }),
            _ => self.end_any(name),
        }
    }
}

/// The attributes of an SVG or MathML element, whose names can have capitals.
fn cased(mut attributes: Vec<Attribute>) -> Vec<Attribute> {
    for attribute in &mut attributes {
        if let std::borrow::Cow::Borrowed(name) = attribute_name(&attribute.name)
            && name != attribute.name
        {
            attribute.name = name.to_string();
        }
    }
    attributes
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn inside(context: &str, html: &str) -> String {
        outline(&Parser::parse_fragment_in(html.into(), context, false))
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
        let read = Doctype::read(" HTML PUBLIC \"a\" 'b'");
        assert_eq!((read.name.as_str(), read.public.as_deref(), read.system.as_deref()), ("html", Some("a"), Some("b")));
        assert_eq!(Doctype::read(" html SYSTEM 'about:legacy-compat'").system.as_deref(), Some("about:legacy-compat"));
    }

    #[test]
    fn content_after_body_and_html_goes_into_the_body() {
        assert_eq!(document("<html><head></head><body><p>a</p></body></html> <script>x()</script><div>late</div>"), "html(head() body(p(a)   script(x()) div(late)))");
    }

    #[test]
    fn missing_html_head_and_body_are_implied() {
        assert_eq!(document("<!doctype html><title>t</title><style>a{}</style><p>x"), "html(head(title(t) style(a{})) body(p(x)))");
        assert_eq!(document("plain"), "html(head() body(plain))");
        assert_eq!(document(""), "html(head() body())");
        assert_eq!(document("<!doctype html><!--a-->"), "# html(head() body())");
        assert_eq!(document("<html><body><p>x</p></body></html>"), "html(head() body(p(x)))");
        assert_eq!(document("<head></head><link><h1>x</h1>"), "html(head(link()) body(h1(x)))");
        assert_eq!(document("<p>a<meta><body class=k>b"), "html(head() body(p(a meta() b)))");
        assert_eq!(document("<frameset><frame></frameset>"), "html(head() frameset(frame()))");
        assert_eq!(inside("html", ""), "head() body()");
    }

    #[test]
    fn optional_end_tags_close_themselves() {
        assert_eq!(fragment("<ul><li>a<li>b<ul><li>c</ul><li>d</ul>"), "ul(li(a) li(b ul(li(c))) li(d))");
        assert_eq!(fragment("<p>a<p>b<div>c</div>d"), "p(a) p(b) div(c) d");
        assert_eq!(fragment("<dl><dt>a<dd>b<dt>c</dl>"), "dl(dt(a) dd(b) dt(c))");
        assert_eq!(fragment("<select><option>a<option>b<optgroup><option>c</select>"), "select(option(a) option(b) optgroup(option(c)))");
        assert_eq!(fragment("<h1>a</h2>b"), "h1(a) b");
        assert_eq!(fragment("<ruby>a<rp>(<rt>b<rp>)</ruby>"), "ruby(a rp(() rt(b) rp()))");
    }

    #[test]
    fn tables_get_their_sections_rows_and_cells() {
        assert_eq!(fragment("<table><caption>k<tr><th>a<td>b<tr><td>c</table>d"), "table(caption(k) tbody(tr(th(a) td(b)) tr(td(c)))) d");
        assert_eq!(fragment("<table><thead><tr><td>a<tbody><tr><td><table><tr><td>b</table>c</table>"), "table(thead(tr(td(a))) tbody(tr(td(table(tbody(tr(td(b)))) c))))");
        assert_eq!(fragment("<table>x<div>y</div><tr><td>a</table>"), "x div(y) table(tbody(tr(td(a))))");
        assert_eq!(fragment("<table><form><input type=hidden><input></form><div></div></table>"), "input() div() table(form() input())");
        assert_eq!(fragment("<table><tr><td><b>a<td>c</table>"), "table(tbody(tr(td(b(a)) td(c))))");
        // Parts of a table count only where they can stand.
        assert_eq!(fragment("<tr><td>a<td>b"), "ab");
        assert_eq!(inside("tbody", "<tr><td>a<td>b"), "tr(td(a) td(b))");
        assert_eq!(inside("table", "<col>"), "colgroup(col())");
        assert_eq!(inside("template", "<td>a</td>"), "td(a)");
        assert_eq!(fragment("<template><tr><td>a</template>b"), "template(tr(td(a))) b");
    }

    #[test]
    fn inline_elements_cross_block_boundaries() {
        assert_eq!(fragment("<b>a<i>b</b>c</i>d"), "b(a i(b)) i(c) d");
        assert_eq!(fragment("<p><b>a<p>b</b>c"), "p(b(a)) p(b(b) c)");
        assert_eq!(fragment("<b>a<div>b</b>c</div>d"), "b(a) div(b(b) c) d");
        assert_eq!(fragment("<a>a<div>b</div></a>c"), "a(a div(b)) c");
        assert_eq!(fragment("<a>a<a>b</a>"), "a(a) a(b)");
        assert_eq!(fragment("<i>A<b>B<p></i>C</b>D"), "i(A b(B)) b() p(b(i() C) D)");
        // The standard's own example.
        assert_eq!(fragment("<p>1<b>2<i>3</b>4</i>5</p>"), "p(1 b(2 i(3)) i(4) 5)");
        assert_eq!(fragment("<b>1<p>2</b>3</p>"), "b(1) p(b(2) 3)");
        let html = "<table><b><tr><td>aaa</td></tr>bbb</table>ccc";
        assert_eq!(fragment(html), "b() b(bbb) table(tbody(tr(td(aaa)))) b(ccc)");
    }

    #[test]
    fn stray_end_tags_and_self_closing_tags_follow_html() {
        assert_eq!(fragment("<div>a</span></section>b</div>c</div>d"), "div(ab) cd");
        assert_eq!(fragment("<div/>a"), "div(a)");
        assert_eq!(fragment("<svg><g/><path/></svg>a"), "svg(g() path()) a");
        assert_eq!(fragment("a</p>b</br>c"), "a p() b br() c");
        assert_eq!(fragment("&nbsp;x"), "\u{a0}x");
        assert_eq!(fragment("<pre>\n\na</pre><textarea>\nb</textarea>"), "pre(\na) textarea(b)");
    }

    #[test]
    fn svg_and_mathml_have_rules_of_their_own() {
        assert_eq!(fragment("<svg><LINEARGRADIENT/><title><b>x</b></title><style>a</style><![CDATA[<c>]]></svg>"), "svg(linearGradient() title(b(x)) style(a) <c>)");
        assert_eq!(fragment("<svg><g><p>x</svg>y"), "svg(g()) p(xy)");
        assert_eq!(fragment("<svg><foreignObject><div>x</div></foreignObject><path/></svg>"), "svg(foreignObject(div(x)) path())");
        assert_eq!(fragment("<math><mi>x<b>y</b></mi></math>z"), "math(mi(x b(y))) z");
        assert_eq!(outline(&Parser::parse_fragment_in("<path/><g><rect/></g>".into(), "g", true)), "path() g(rect())");
        let nodes = Parser::parse_fragment("<svg VIEWBOX='0 0 1 1'></svg>".into());
        assert_eq!(nodes[0].get_attribute("viewBox"), Some("0 0 1 1"));
    }

    #[test]
    fn xml_keeps_names_and_implies_nothing() {
        let nodes = Parser::parse_xml("<?xml version='1.0'?><Feed><p>a<Item/>b</p><link>x</link><![CDATA[<k>]]></Feed>".into());
        assert_eq!(outline(&nodes), "Feed(p(a Item() b) link(x) <k>)");
    }

    #[test]
    fn a_very_deep_page_stays_shallow_enough_to_walk() {
        let nodes = Parser::parse_fragment("<div>".repeat(5000));
        let (mut depth, mut open, mut count) = (0, nodes.iter().collect::<Vec<_>>(), 0);
        while !open.is_empty() {
            depth += 1;
            count += open.len();
            open = open.into_iter().flat_map(|node| node.children()).collect();
        }
        assert_eq!(count, 5000);
        assert!(depth <= MAX_DEPTH + 1, "{depth}");
    }
}
