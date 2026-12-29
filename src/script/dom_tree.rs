//! Tree work behind the DOM bindings: finding nodes by their numeric ID,
//! moving them between the document and detached trees, text, markup and
//! selectors. Nothing here touches the script engine.

use crate::css::selector::Selector;
use crate::css::style::matches_selector;
use crate::dom::{Node, NodeType};
use crate::html::parser::Parser;
use std::cell::RefCell;
use liora::fast_hash::HashMap;

/// Tag name of the element standing in for a `DocumentFragment`.
pub(super) const FRAGMENT: &str = "#document-fragment";

/// Tag name of a document node.
pub(super) const DOCUMENT: &str = "#document";

/// Trees outside the document, by the ID of their root node.
pub(super) type Detached = HashMap<usize, Node>;

/// Where each node was last seen: its parent's ID and its index there. Only a hint, checked on
/// every use, so changes made without the forest (the parser, form state) cannot mislead it.
pub(super) type Hints = RefCell<Spots>;

const PAGE: usize = 256;

/// `(parent, index)` by node ID, in pages: a document's nodes have IDs close to each other.
#[derive(Default)]
pub(super) struct Spots {
    pages: Vec<Option<Box<[(u32, u32); PAGE]>>>,
    count: usize,
}

impl Spots {
    /// No node.
    const NONE: (u32, u32) = (u32::MAX, 0);

    fn get(&self, id: usize) -> Option<(usize, usize)> {
        let spot = self.pages.get(id / PAGE)?.as_ref()?[id % PAGE];
        (spot != Self::NONE).then_some((spot.0 as usize, spot.1 as usize))
    }

    /// IDs beyond 32 bits are not kept, and their nodes not found.
    fn insert(&mut self, id: usize, parent: usize, index: usize) {
        let (Ok(_), Ok(parent), Ok(index)) = (u32::try_from(id), u32::try_from(parent), u32::try_from(index)) else { return };
        if parent == Self::NONE.0 {
            return;
        }
        if self.pages.len() <= id / PAGE {
            self.pages.resize_with(id / PAGE + 1, || None);
        }
        let spot = &mut self.pages[id / PAGE].get_or_insert_with(|| Box::new([Self::NONE; PAGE]))[id % PAGE];
        self.count += usize::from(*spot == Self::NONE);
        *spot = (parent, index);
    }

    pub(super) fn remove(&mut self, id: usize) {
        if let Some(Some(page)) = self.pages.get_mut(id / PAGE)
            && page[id % PAGE] != Self::NONE
        {
            page[id % PAGE] = Self::NONE;
            self.count -= 1;
        }
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

/// The document plus nodes scripts created or removed and still hold.
pub(super) struct Forest<'a> {
    pub root: &'a mut Node,
    pub detached: &'a mut Detached,
    pub hints: &'a Hints,
    /// Set once the forest hands out a node for mutation: the page may have changed.
    pub mutated: bool,
    /// Set when a node in the document is handed out for mutation: only then can the layout change.
    pub layout_touched: bool,
    /// Elements with a custom name that were inserted or removed, once a page defines any.
    pub customs: Option<&'a RefCell<Vec<usize>>>,
    /// Links and scripts that came into the document, for their files to be loaded.
    pub loads: Option<&'a RefCell<Vec<Load>>>,
}

/// An element with a file to load that came into the document.
pub(super) struct Load {
    pub node: usize,
    pub script: bool,
    /// Whether the element itself was inserted, rather than something around it.
    pub direct: bool,
}

/// Adds the links and scripts in `node`'s tree. What a template holds is not part of the page.
fn loading(node: &Node, direct: bool, out: &mut Vec<Load>) {
    if node.is_element("template") {
        return;
    }
    let script = node.is_element("script");
    if script || node.is_element("link") {
        out.push(Load { node: node.id(), script, direct });
    }
    node.children().iter().for_each(|child| loading(child, false, out));
}

/// Adds the elements with a custom element's name in `node`'s tree, in tree order.
pub(super) fn custom_named(node: &Node, out: &mut Vec<usize>) {
    if let NodeType::Element { tag_name, .. } = node.node_type() {
        if tag_name.contains('-') && tag_name != FRAGMENT {
            out.push(node.id());
        }
        node.children().iter().for_each(|child| custom_named(child, out));
    }
}

/// A node's place: the root of its tree and the child indices leading down to it.
struct Place {
    tree: usize,
    path: Vec<usize>,
}

/// Records where every node below `node` is.
fn note_children(node: &Node, hints: &mut Spots) {
    for (index, child) in node.children().iter().enumerate() {
        hints.insert(child.id(), node.id(), index);
        note_children(child, hints);
    }
}

impl Forest<'_> {
    fn note_customs(&self, node: &Node) {
        if let Some(customs) = self.customs {
            custom_named(node, &mut customs.borrow_mut());
        }
    }

    fn tree(&self, id: usize) -> Option<&Node> {
        if self.root.id() == id { Some(self.root) } else { self.detached.get(&id) }
    }

    /// The place of `id` from the hints: up to a tree's root, then down again checking each step.
    fn hinted(&self, id: usize) -> Option<(Place, &Node)> {
        let mut hints = self.hints.borrow_mut();
        let mut chain = Vec::with_capacity(32);
        let mut current = id;
        while let Some((parent, index)) = hints.get(current) {
            if chain.len() > hints.count {
                return None;
            }
            chain.push((current, index));
            current = parent;
        }
        let mut node = self.tree(current)?;
        let mut path = Vec::with_capacity(chain.len());
        for &(child, index) in chain.iter().rev() {
            let children = node.children();
            let at = if children.get(index).is_some_and(|c| c.id() == child) {
                index
            } else {
                let at = children.iter().position(|c| c.id() == child)?;
                hints.insert(child, node.id(), at);
                at
            };
            path.push(at);
            node = &children[at];
        }
        Some((Place { tree: current, path }, node))
    }

    fn find(&self, id: usize) -> Option<(Place, &Node)> {
        self.hinted(id).or_else(|| {
            {
                let mut hints = self.hints.borrow_mut();
                hints.clear();
                note_children(self.root, &mut hints);
                for tree in self.detached.values() {
                    note_children(tree, &mut hints);
                }
            }
            self.hinted(id)
        })
    }

    fn place(&self, id: usize) -> Option<Place> {
        self.find(id).map(|(place, _)| place)
    }

    pub fn get(&mut self, id: usize) -> Option<&mut Node> {
        self.mutated = true;
        let place = self.place(id)?;
        if place.tree == self.root.id() {
            self.layout_touched = true;
        }
        let mut node = if self.root.id() == place.tree { &mut *self.root } else { self.detached.get_mut(&place.tree)? };
        for index in place.path {
            node = node.children_mut().get_mut(index)?;
        }
        Some(node)
    }

    pub fn get_ref(&self, id: usize) -> Option<&Node> {
        self.find(id).map(|(_, node)| node)
    }

    /// `(parent, index)` of `id`; `None` for the document root and the
    /// roots of detached trees.
    pub fn parent_of(&self, id: usize) -> Option<(usize, usize)> {
        let index = *self.place(id)?.path.last()?;
        let (parent, _) = self.hints.borrow().get(id)?;
        Some((parent, index))
    }

    /// Whether `id` is `ancestor` or below it.
    pub fn contains(&self, ancestor: usize, id: usize) -> bool {
        ancestor == id && self.place(id).is_some() || self.ancestors(id).iter().any(|node| node.id() == ancestor)
    }

    /// The root of the tree `id` is in.
    pub fn root_of(&self, id: usize) -> Option<usize> {
        self.place(id).map(|place| place.tree)
    }

    /// Whether `id` is in the document.
    pub fn is_connected(&self, id: usize) -> bool {
        self.place(id).is_some_and(|place| place.tree == self.root.id())
    }

    /// Keeps `node` as a tree of its own.
    pub fn detach(&mut self, node: Node) {
        note_children(&node, &mut self.hints.borrow_mut());
        self.hints.borrow_mut().remove(node.id());
        self.detached.insert(node.id(), node);
    }

    /// Takes `id` out of wherever it is. The document root stays.
    pub fn take(&mut self, id: usize) -> Option<Node> {
        if self.root.id() == id {
            return None;
        }
        if let Some(node) = self.detached.remove(&id) {
            return Some(node);
        }
        let (parent, index) = self.parent_of(id)?;
        let parent = self.get(parent)?;
        Some(parent.children_mut().remove(index))
    }

    /// Moves `child` into `parent` before `before` (or at the end). A
    /// fragment moves its children instead. Errors leave the tree as it was.
    pub fn insert(&mut self, parent: usize, child: usize, before: Option<usize>) -> Result<(), &'static str> {
        if self.contains(child, parent) {
            return Err("HierarchyRequestError");
        }
        let parent_node = self.get_ref(parent).ok_or("NotFoundError")?;
        if !matches!(parent_node.node_type(), NodeType::Element { .. }) {
            return Err("HierarchyRequestError");
        }
        if let Some(before) = before
            && self.parent_of(before).is_none_or(|(of, _)| of != parent)
        {
            return Err("NotFoundError");
        }
        if child == self.root.id() {
            return Err("HierarchyRequestError");
        }
        let node = self.take(child).ok_or("NotFoundError")?;
        let moved: Vec<Node> = if is_fragment(&node) {
            let mut fragment = node;
            let children = std::mem::take(fragment.children_mut());
            // The emptied fragment stays usable.
            self.detach(fragment);
            children
        } else {
            vec![node]
        };
        let index = before.and_then(|before| self.parent_of(before)).map(|(_, index)| index);
        let customs = self.customs;
        if let Some(loads) = self.loads
            && self.is_connected(parent)
        {
            moved.iter().for_each(|node| loading(node, true, &mut loads.borrow_mut()));
        }
        let Some(target) = self.get(parent) else {
            for node in moved {
                self.detach(node);
            }
            return Err("NotFoundError");
        };
        let index = index.unwrap_or(target.children().len());
        let ids: Vec<usize> = moved.iter().map(Node::id).collect();
        if let Some(customs) = customs {
            moved.iter().for_each(|node| custom_named(node, &mut customs.borrow_mut()));
        }
        target.children_mut().splice(index..index, moved);
        let mut hints = self.hints.borrow_mut();
        for (offset, id) in ids.into_iter().enumerate() {
            hints.insert(id, parent, index + offset);
        }
        Ok(())
    }

    /// Replaces a node's children; the old ones stay as detached nodes,
    /// since scripts may still hold and re-insert them.
    pub fn replace_children(&mut self, id: usize, children: Vec<Node>) {
        let Some(node) = self.get(id) else { return };
        let mut old = std::mem::replace(node.children_mut(), children);
        if old.first().is_some_and(is_shadow) {
            node.children_mut().insert(0, old.remove(0));
        }
        old.iter().for_each(|child| self.note_customs(child));
        if let Some(node) = self.get_ref(id) {
            note_children(node, &mut self.hints.borrow_mut());
            node.children().iter().for_each(|child| self.note_customs(child));
            if let Some(loads) = self.loads
                && self.is_connected(id)
            {
                node.children().iter().for_each(|child| loading(child, false, &mut loads.borrow_mut()));
            }
        }
        for node in old {
            self.detach(node);
        }
    }

    /// Detaches `id` and keeps it for scripts that still hold it.
    pub fn remove(&mut self, id: usize) -> bool {
        match self.take(id) {
            Some(node) => {
                self.note_customs(&node);
                self.detach(node);
                true
            }
            None => false,
        }
    }

    /// Ancestors of `id` in the tree it is in, outermost first: up to its shadow root.
    pub fn tree_ancestors(&self, id: usize) -> Vec<&Node> {
        if self.get_ref(id).is_some_and(is_shadow) {
            return Vec::new();
        }
        let mut path = self.ancestors(id);
        let start = path.iter().rposition(|node| is_shadow(node)).unwrap_or(0);
        path.split_off(start)
    }

    /// Ancestors of `id`, outermost first.
    pub fn ancestors(&self, id: usize) -> Vec<&Node> {
        let Some(place) = self.place(id) else { return Vec::new() };
        let Some(mut node) = self.tree(place.tree) else { return Vec::new() };
        let mut path = Vec::with_capacity(place.path.len());
        for index in place.path {
            path.push(node);
            node = &node.children()[index];
        }
        path
    }
}

/// Whether `node` stands for a shadow root. It is its host's first child here, which pages are not
/// to see: they read `light`.
pub(super) fn is_shadow(node: &Node) -> bool {
    matches!(node.node_type(), NodeType::Element { tag_name, .. } if tag_name == crate::rendering::shadow::SHADOW_ROOT_TAG)
}

/// The children of `node` without its shadow root.
pub(super) fn light(node: &Node) -> &[Node] {
    match node.children() {
        [first, rest @ ..] if is_shadow(first) => rest,
        all => all,
    }
}

pub(super) fn is_fragment(node: &Node) -> bool {
    matches!(node.node_type(), NodeType::Element { tag_name, .. } if tag_name == FRAGMENT)
}

/// A copy with fresh IDs; children too when `deep`.
pub(super) fn clone_node(node: &Node, deep: bool) -> Node {
    let mut copy = Node::new(node.node_type().clone());
    if deep {
        for child in light(node) {
            copy.add_child(clone_node(child, true));
        }
    }
    copy
}

pub(super) fn text_content(node: &Node, out: &mut String) {
    match node.node_type() {
        NodeType::Text(text) => out.push_str(text),
        NodeType::Comment(_) => {}
        NodeType::Element { .. } => {
            for child in light(node) {
                text_content(child, out);
            }
        }
    }
}

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr",
];

fn escape(text: &str, attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' if !attribute => out.push_str("&lt;"),
            '>' if !attribute => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            _ => out.push(c),
        }
    }
}

/// Markup for `node`, as `outerHTML` gives it.
pub(crate) fn serialize(node: &Node, out: &mut String) {
    write_markup(node, false, out);
}

/// Markup for `node`, with the shadow roots in it.
pub(crate) fn serialize_all(node: &Node, out: &mut String) {
    write_markup(node, true, out);
}

fn write_markup(node: &Node, shadows: bool, out: &mut String) {
    let inside = |out: &mut String| {
        for child in if shadows { node.children() } else { light(node) } {
            write_markup(child, shadows, out);
        }
    };
    match node.node_type() {
        NodeType::Text(text) => escape(text, false, out),
        NodeType::Comment(text) => {
            out.push_str("<!--");
            out.push_str(text);
            out.push_str("-->");
        }
        NodeType::Element { tag_name, attributes, .. } => {
            if tag_name == FRAGMENT || tag_name == DOCUMENT {
                inside(out);
                return;
            }
            out.push('<');
            out.push_str(tag_name);
            for attribute in attributes {
                out.push(' ');
                out.push_str(&attribute.name);
                out.push_str("=\"");
                escape(&attribute.value, true, out);
                out.push('"');
            }
            out.push('>');
            if VOID.contains(&tag_name.as_str()) {
                return;
            }
            if matches!(tag_name.as_str(), "script" | "style") {
                let mut raw = String::new();
                text_content(node, &mut raw);
                out.push_str(&raw);
            } else {
                inside(out);
            }
            out.push_str("</");
            out.push_str(tag_name);
            out.push('>');
        }
    }
}

pub(super) fn serialize_children(node: &Node, out: &mut String) {
    for child in light(node) {
        serialize(child, out);
    }
}

/// Parses markup into nodes, as setting `innerHTML` does.
pub(crate) fn parse_fragment(html: &str) -> Vec<Node> {
    Parser::parse_fragment(html.to_string())
}

/// Parses markup set as the content of `context`, which decides what can stand in it.
pub(super) fn parse_inside(forest: &Forest, context: usize, html: &str) -> Vec<Node> {
    let Some(name) = forest.get_ref(context).and_then(Node::tag_name) else { return parse_fragment(html) };
    let name = match name {
        // Only a template's fragment has markup of its own.
        FRAGMENT => "template",
        crate::rendering::shadow::SHADOW_ROOT_TAG | DOCUMENT => "div",
        name => name,
    };
    // The innermost of the elements around it that says which language this is.
    let mut around = Some(context);
    let svg = loop {
        let Some(id) = around else { break false };
        match forest.get_ref(id).and_then(Node::tag_name) {
            Some("svg") => break true,
            Some("foreignObject" | "desc" | "body") => break id == context && name != "body",
            _ => around = forest.parent_of(id).map(|(parent, _)| parent),
        }
    };
    Parser::parse_fragment_in(html.to_string(), name, svg)
}

/// Parses a selector list such as `div.a > p, #b`. `None` when invalid.
pub(super) fn parse_selectors(text: &str) -> Option<Vec<Selector>> {
    if text.trim().is_empty() || text.contains(['{', '}']) || !crate::css::parser::valid_selectors(text) {
        return None;
    }
    let mut parser = crate::css::parser::CssParser::new(format!("{text} {{}}"));
    let sheet = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parser.parse())).ok()?;
    sheet.rules().iter().find_map(|rule| match rule {
        crate::css::Rule::StyleRule { selectors, .. } if !selectors.is_empty() => Some(selectors.clone()),
        _ => None,
    })
}

pub(super) fn matches_any(node: &Node, ancestors: &[&Node], selectors: &[Selector]) -> bool {
    selectors.iter().any(|selector| matches_selector(node, ancestors, selector))
}

/// Element descendants of `node` (not `node` itself) in document order
/// that `keep` accepts, up to `limit`; those in shadow trees too when `shadows`.
pub(super) fn descendants<'a>(
    node: &'a Node,
    ancestors: &mut Vec<&'a Node>,
    keep: &dyn Fn(&Node, &[&Node]) -> bool,
    limit: usize,
    shadows: bool,
    out: &mut Vec<usize>,
) {
    ancestors.push(node);
    for child in if shadows { node.children() } else { light(node) } {
        if out.len() >= limit {
            break;
        }
        if matches!(child.node_type(), NodeType::Element { .. }) {
            if !(shadows && is_shadow(child)) && keep(child, ancestors) {
                out.push(child.id());
            }
            descendants(child, ancestors, keep, limit, shadows, out);
        }
    }
    ancestors.pop();
}

/// `color: red; font-size: 2px` as ordered pairs.
pub(super) fn parse_inline_style(text: &str) -> Vec<(String, String)> {
    // A `;` in quotes or brackets (`url(data:image/png;base64,...)`) does not end a declaration.
    let (mut depth, mut quote) = (0u32, None);
    let ends = |c: char| {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            _ => {}
        }
        c == ';' && depth == 0 && quote.is_none()
    };
    text.split(ends)
        .filter_map(|declaration| {
            let (name, value) = declaration.split_once(':')?;
            let name = crate::css::style::property_name(name.trim());
            let value = value.trim();
            (!name.is_empty() && !value.is_empty()).then(|| (name, style_value(value)))
        })
        .collect()
}

/// A value as styles give it back: a number has its leading zero.
pub(super) fn style_value(value: &str) -> String {
    let bare = value.strip_prefix('.').is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
    if bare { format!("0{value}") } else { value.to_string() }
}

pub(super) fn serialize_inline_style(declarations: &[(String, String)]) -> String {
    declarations
        .iter()
        .map(|(name, value)| format!("{name}: {value};"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `backgroundColor` -> `background-color`; `cssFloat` -> `float`; `webkitTransform` -> `transform`.
pub(super) fn css_name(property: &str) -> String {
    /// The `-webkit-` properties that are no other name for a standard one.
    const OWN: [&str; 10] = ["BoxOrient", "FontSmoothing", "LineClamp", "OverflowScrolling", "TapHighlightColor", "TextFillColor", "TextSizeAdjust", "TextStroke", "UserDrag", "MaskComposite"];
    if let Some(rest) = property.strip_prefix("webkit") {
        let name = css_name(rest);
        return if OWN.contains(&rest) { format!("-webkit{name}") } else { name[1..].to_string() };
    }
    if property == "cssFloat" {
        return "float".into();
    }
    let mut out = String::with_capacity(property.len() + 4);
    for c in property.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(tag: &str) -> Node {
        Node::new(NodeType::Element { tag_name: tag.into(), attributes: Vec::new(), events: Vec::new() })
    }

    #[test]
    fn moving_nodes_between_trees_keeps_ids_and_refuses_cycles() {
        let mut root = element("html");
        let mut body = element("body");
        let body_id = body.id();
        let p = element("p");
        let p_id = p.id();
        body.add_child(p);
        root.add_child(body);
        let mut detached = super::Detached::default();
        let hints = super::Hints::default();
        let div = element("div");
        let div_id = div.id();
        detached.insert(div_id, div);
        let mut forest = Forest { root: &mut root, detached: &mut detached, hints: &hints, mutated: false, layout_touched: false, customs: None, loads: None };
        forest.insert(body_id, div_id, Some(p_id)).unwrap();
        assert_eq!(forest.parent_of(div_id), Some((body_id, 0)));
        assert_eq!(forest.insert(div_id, body_id, None), Err("HierarchyRequestError"));
        assert!(forest.remove(div_id));
        assert_eq!(forest.parent_of(div_id), None);
        assert!(forest.get_ref(div_id).is_some());
    }

    #[test]
    fn nodes_are_found_after_changes_made_behind_the_forest() {
        let mut root = element("html");
        let ids: Vec<usize> = (0..5).map(|_| { let li = element("li"); let id = li.id(); root.add_child(li); id }).collect();
        let mut detached = super::Detached::default();
        let hints = super::Hints::default();
        let find = |root: &mut crate::dom::Node, detached: &mut super::Detached, id| Forest { root, detached, hints: &hints, mutated: false, layout_touched: false, customs: None, loads: None }.parent_of(id).map(|(_, at)| at);
        assert_eq!(find(&mut root, &mut detached, ids[4]), Some(4));
        root.children_mut().remove(0);
        root.children_mut().swap(0, 3);
        assert_eq!(find(&mut root, &mut detached, ids[4]), Some(0));
        assert_eq!(find(&mut root, &mut detached, ids[1]), Some(3));
        assert_eq!(find(&mut root, &mut detached, ids[0]), None);
        let wrapper = element("ul");
        let old = std::mem::replace(&mut root, wrapper);
        root.add_child(old);
        assert!(Forest { root: &mut root, detached: &mut detached, hints: &hints, mutated: false, layout_touched: false, customs: None, loads: None }.is_connected(ids[2]));
    }

    #[test]
    fn attribute_names_are_lower_case_but_for_the_svg_ones() {
        let nodes = parse_fragment("<svg VIEWBOX='0 0 1 1' viewBox$x='2'></svg>");
        assert_eq!((nodes[0].get_attribute("viewBox"), nodes[0].get_attribute("viewbox$x")), (Some("0 0 1 1"), Some("2")));
        assert_eq!(parse_fragment("<p CLASS=a></p>")[0].get_attribute("class"), Some("a"));
    }

    #[test]
    fn markup_round_trips_and_escapes() {
        let nodes = parse_fragment("<b class=\"x\">a &amp; b</b><br>c");
        let mut holder = element("div");
        for node in nodes {
            holder.add_child(node);
        }
        let mut out = String::new();
        serialize_children(&holder, &mut out);
        assert_eq!(out, "<b class=\"x\">a &amp; b</b><br>c");
    }

    #[test]
    fn inline_styles_parse_and_names_convert() {
        assert_eq!(
            parse_inline_style("color: red; ;font-size:2px"),
            [("color".into(), "red".into()), ("font-size".into(), "2px".into())]
        );
        assert_eq!(css_name("backgroundColor"), "background-color");
        assert!(parse_selectors("div > p.a, #b").is_some());
    }
}
