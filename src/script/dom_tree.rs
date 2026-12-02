//! Tree work behind the DOM bindings: finding nodes by their numeric ID,
//! moving them between the document and detached trees, text, markup and
//! selectors. Nothing here touches the script engine.

use crate::css::selector::Selector;
use crate::css::style::matches_selector;
use crate::dom::{Node, NodeType};

/// Tag name of the element standing in for a `DocumentFragment`.
pub(super) const FRAGMENT: &str = "#document-fragment";

/// The document plus nodes scripts created or removed and still hold.
pub(super) struct Forest<'a> {
    pub root: &'a mut Node,
    pub detached: &'a mut Vec<Node>,
    /// Set once the forest hands out a node for mutation: the page may have changed.
    pub mutated: bool,
}

impl Forest<'_> {
    pub fn get(&mut self, id: usize) -> Option<&mut Node> {
        self.mutated = true;
        if let Some(node) = find(self.root, id) {
            return Some(node);
        }
        self.detached.iter_mut().find_map(|tree| find(tree, id))
    }

    pub fn get_ref(&self, id: usize) -> Option<&Node> {
        find_ref(self.root, id).or_else(|| self.detached.iter().find_map(|tree| find_ref(tree, id)))
    }

    /// `(parent, index)` of `id`; `None` for the document root and the
    /// roots of detached trees.
    pub fn parent_of(&self, id: usize) -> Option<(usize, usize)> {
        locate_parent(self.root, id).or_else(|| self.detached.iter().find_map(|tree| locate_parent(tree, id)))
    }

    /// Takes `id` out of wherever it is. The document root stays.
    pub fn take(&mut self, id: usize) -> Option<Node> {
        if self.root.id() == id {
            return None;
        }
        if let Some(index) = self.detached.iter().position(|tree| tree.id() == id) {
            return Some(self.detached.remove(index));
        }
        let (parent, index) = self.parent_of(id)?;
        let parent = self.get(parent)?;
        Some(parent.children_mut().remove(index))
    }

    /// Moves `child` into `parent` before `before` (or at the end). A
    /// fragment moves its children instead. Errors leave the tree as it was.
    pub fn insert(&mut self, parent: usize, child: usize, before: Option<usize>) -> Result<(), &'static str> {
        if parent == child || self.get_ref(child).is_some_and(|node| find_ref(node, parent).is_some()) {
            return Err("HierarchyRequestError");
        }
        let parent_node = self.get_ref(parent).ok_or("NotFoundError")?;
        if !matches!(parent_node.node_type(), NodeType::Element { .. }) {
            return Err("HierarchyRequestError");
        }
        if let Some(before) = before
            && !parent_node.children().iter().any(|c| c.id() == before)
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
            self.detached.push(fragment);
            children
        } else {
            vec![node]
        };
        let Some(target) = self.get(parent) else {
            self.detached.extend(moved);
            return Err("NotFoundError");
        };
        let index = before
            .and_then(|before| target.children().iter().position(|c| c.id() == before))
            .unwrap_or(target.children().len());
        for (offset, node) in moved.into_iter().enumerate() {
            target.children_mut().insert(index + offset, node);
        }
        Ok(())
    }

    /// Replaces a node's children; the old ones stay as detached nodes,
    /// since scripts may still hold and re-insert them.
    pub fn replace_children(&mut self, id: usize, children: Vec<Node>) {
        let Some(node) = self.get(id) else { return };
        let old = std::mem::take(node.children_mut());
        node.children_mut().extend(children);
        self.detached.extend(old);
    }

    /// Detaches `id` and keeps it for scripts that still hold it.
    pub fn remove(&mut self, id: usize) -> bool {
        match self.take(id) {
            Some(node) => {
                self.detached.push(node);
                true
            }
            None => false,
        }
    }

    /// Ancestors of `id`, outermost first.
    pub fn ancestors(&self, id: usize) -> Vec<&Node> {
        let mut path = Vec::new();
        if path_to(self.root, id, &mut path) {
            return path;
        }
        for tree in self.detached.iter() {
            path.clear();
            if path_to(tree, id, &mut path) {
                return path;
            }
        }
        Vec::new()
    }
}

pub(super) fn is_fragment(node: &Node) -> bool {
    matches!(node.node_type(), NodeType::Element { tag_name, .. } if tag_name == FRAGMENT)
}

pub(super) fn find(node: &mut Node, id: usize) -> Option<&mut Node> {
    if node.id() == id {
        return Some(node);
    }
    node.children_mut().iter_mut().find_map(|child| find(child, id))
}

pub(super) fn find_ref(node: &Node, id: usize) -> Option<&Node> {
    if node.id() == id {
        return Some(node);
    }
    node.children().iter().find_map(|child| find_ref(child, id))
}

fn locate_parent(node: &Node, id: usize) -> Option<(usize, usize)> {
    if let Some(index) = node.children().iter().position(|c| c.id() == id) {
        return Some((node.id(), index));
    }
    node.children().iter().find_map(|child| locate_parent(child, id))
}

fn path_to<'a>(node: &'a Node, id: usize, path: &mut Vec<&'a Node>) -> bool {
    if node.id() == id {
        return true;
    }
    path.push(node);
    for child in node.children() {
        if path_to(child, id, path) {
            return true;
        }
    }
    path.pop();
    false
}

/// A copy with fresh IDs; children too when `deep`.
pub(super) fn clone_node(node: &Node, deep: bool) -> Node {
    let mut copy = Node::new(node.node_type().clone());
    if deep {
        for child in node.children() {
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
            for child in node.children() {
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
    match node.node_type() {
        NodeType::Text(text) => escape(text, false, out),
        NodeType::Comment(text) => {
            out.push_str("<!--");
            out.push_str(text);
            out.push_str("-->");
        }
        NodeType::Element { tag_name, attributes, .. } => {
            if tag_name == FRAGMENT {
                serialize_children(node, out);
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
                serialize_children(node, out);
            }
            out.push_str("</");
            out.push_str(tag_name);
            out.push('>');
        }
    }
}

pub(super) fn serialize_children(node: &Node, out: &mut String) {
    for child in node.children() {
        serialize(child, out);
    }
}

/// Parses markup into nodes, as setting `innerHTML` does.
pub(super) fn parse_fragment(html: &str) -> Vec<Node> {
    let mut holder = Node::new(NodeType::Element {
        tag_name: "div".into(),
        attributes: Vec::new(),
        events: Vec::new(),
    });
    holder.set_inner_html(html);
    std::mem::take(holder.children_mut())
}

/// Parses a selector list such as `div.a > p, #b`. `None` when invalid.
pub(super) fn parse_selectors(text: &str) -> Option<Vec<Selector>> {
    if text.trim().is_empty() || text.contains(['{', '}']) {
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
/// that `keep` accepts, up to `limit`.
pub(super) fn descendants<'a>(
    node: &'a Node,
    ancestors: &mut Vec<&'a Node>,
    keep: &dyn Fn(&Node, &[&Node]) -> bool,
    limit: usize,
    out: &mut Vec<usize>,
) {
    ancestors.push(node);
    for child in node.children() {
        if out.len() >= limit {
            break;
        }
        if matches!(child.node_type(), NodeType::Element { .. }) {
            if keep(child, ancestors) {
                out.push(child.id());
            }
            descendants(child, ancestors, keep, limit, out);
        }
    }
    ancestors.pop();
}

/// `color: red; font-size: 2px` as ordered pairs.
pub(super) fn parse_inline_style(text: &str) -> Vec<(String, String)> {
    text.split(';')
        .filter_map(|declaration| {
            let (name, value) = declaration.split_once(':')?;
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            (!name.is_empty() && !value.is_empty()).then(|| (name, value.to_string()))
        })
        .collect()
}

pub(super) fn serialize_inline_style(declarations: &[(String, String)]) -> String {
    declarations
        .iter()
        .map(|(name, value)| format!("{name}: {value};"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `backgroundColor` -> `background-color`; `cssFloat` -> `float`.
pub(super) fn css_name(property: &str) -> String {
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
        let mut detached = Vec::new();
        let div = element("div");
        let div_id = div.id();
        detached.push(div);
        let mut forest = Forest { root: &mut root, detached: &mut detached, mutated: false };
        forest.insert(body_id, div_id, Some(p_id)).unwrap();
        assert_eq!(forest.parent_of(div_id), Some((body_id, 0)));
        assert_eq!(forest.insert(div_id, body_id, None), Err("HierarchyRequestError"));
        assert!(forest.remove(div_id));
        assert_eq!(forest.parent_of(div_id), None);
        assert!(forest.get_ref(div_id).is_some());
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
