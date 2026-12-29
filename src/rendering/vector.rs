//! The markup of an inline `<svg>` as the embedder paints it: what `<use>` names is written in
//! its place, and what is only a definition is left out.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::dom::{Node, NodeType};

/// How deep one `<use>` may lead to another.
const MAX_DEPTH: usize = 8;
/// Markup all `<use>` elements of a layout may add: nested ones grow exponentially.
const MAX_ADDED: usize = 16 * 1024 * 1024;
/// Parsed sprite files kept.
const MAX_FILES: usize = 4;

/// Never painted where they stand.
const UNPAINTED: &[&str] = &[
    "defs", "symbol", "clippath", "mask", "pattern", "marker", "lineargradient", "radialgradient", "filter", "style", "script", "title", "desc", "metadata",
    "foreignobject",
];

thread_local! {
    static FILES: RefCell<Vec<(Arc<[u8]>, Rc<Node>)>> = const { RefCell::new(Vec::new()) };
}

/// The file and the ID that a `<use>` names; the file is empty for the page itself.
pub(crate) fn target(node: &Node) -> Option<(&str, &str)> {
    let link = node.get_attribute("href").or_else(|| node.get_attribute("xlink:href"))?;
    link.trim().split_once('#').filter(|(_, id)| !id.is_empty())
}

/// What the `<use>` elements of one layout find.
pub(super) struct Sprites<'a> {
    root: &'a Node,
    ids: OnceCell<HashMap<&'a str, &'a Node>>,
    room: Cell<usize>,
}

/// The size of the viewport that lengths in percent refer to.
type Size = (f32, f32);

impl<'a> Sprites<'a> {
    pub(super) fn new(root: &'a Node) -> Self {
        Self { root, ids: OnceCell::new(), room: Cell::new(MAX_ADDED) }
    }

    /// `svg` drawn at `size`. `file` gives the bytes of a loaded sprite file.
    pub(super) fn markup(&self, svg: &Node, size: Size, file: &dyn Fn(&str) -> Option<Arc<[u8]>>) -> String {
        let view = view_box(svg).unwrap_or([0.0, 0.0, size.0, size.1]);
        let mut out = String::from("<svg");
        attributes(svg, &["viewbox", "viewBox", "width", "height", "x", "y"], &mut out);
        let [x, y, w, h] = view;
        out.push_str(&format!(" viewBox=\"{x} {y} {w} {h}\">"));
        self.children(svg, (w, h), 0, file, &mut out);
        out.push_str("</svg>");
        out
    }

    fn children(&self, node: &Node, size: Size, depth: usize, file: &dyn Fn(&str) -> Option<Arc<[u8]>>, out: &mut String) {
        for child in node.children() {
            self.element(child, size, depth, file, out);
        }
    }

    fn element(&self, node: &Node, size: Size, depth: usize, file: &dyn Fn(&str) -> Option<Arc<[u8]>>, out: &mut String) {
        let Some(name) = node.tag_name().map(str::to_ascii_lowercase) else { return };
        if UNPAINTED.contains(&name.as_str()) || hidden(node) || (depth > 0 && self.room.get() == 0) {
            return;
        }
        let before = out.len();
        match name.as_str() {
            "use" => {
                self.used(node, size, depth, file, out);
                return;
            }
            "svg" => self.viewport(node, node, size, depth, file, out),
            "g" | "a" | "switch" => {
                out.push_str("<g");
                attributes(node, &[], out);
                out.push('>');
                self.children(node, size, depth, file, out);
                out.push_str("</g>");
            }
            _ => {
                out.push('<');
                out.push_str(&name);
                attributes(node, &[], out);
                out.push_str("/>");
            }
        }
        // What is inside was counted by itself; counting it again only errs to the safe side.
        if depth > 0 {
            self.room.set(self.room.get().saturating_sub(out.len() - before));
        }
    }

    fn used(&self, node: &Node, size: Size, depth: usize, file: &dyn Fn(&str) -> Option<Arc<[u8]>>, out: &mut String) {
        let Some((source, id)) = target(node).filter(|_| depth < MAX_DEPTH) else { return };
        let parsed;
        let found = if source.is_empty() {
            self.ids.get_or_init(|| ids(self.root)).get(id).copied()
        } else {
            parsed = file(source).map(parse);
            parsed.as_deref().and_then(|file| find(file, id))
        };
        let Some(found) = found else { return };
        out.push_str("<g");
        attributes(node, &["href", "xlink:href", "x", "y", "width", "height", "transform"], out);
        let (x, y) = (length(node, "x", size.0).unwrap_or(0.0), length(node, "y", size.1).unwrap_or(0.0));
        out.push_str(&format!(" transform=\"{} translate({x} {y})\">", node.get_attribute("transform").map(escaped).unwrap_or_default()));
        if found.is_element("symbol") || found.is_element("svg") {
            self.viewport(found, node, size, depth + 1, file, out);
        } else {
            self.element(found, size, depth + 1, file, out);
        }
        out.push_str("</g>");
    }

    /// The contents of a `<symbol>` or inner `<svg>`, fitted into the size `placed` gives it.
    fn viewport(&self, node: &Node, placed: &Node, size: Size, depth: usize, file: &dyn Fn(&str) -> Option<Arc<[u8]>>, out: &mut String) {
        let side = |name: &str, full: f32| length(placed, name, full).or_else(|| length(node, name, full)).unwrap_or(full);
        let (w, h) = (side("width", size.0), side("height", size.1));
        let (x, y) = if std::ptr::eq(node, placed) { (length(node, "x", size.0).unwrap_or(0.0), length(node, "y", size.1).unwrap_or(0.0)) } else { (0.0, 0.0) };
        out.push_str("<g");
        attributes(node, &["viewbox", "viewBox", "width", "height", "x", "y", "transform"], out);
        let inner = match view_box(node) {
            Some([left, top, vw, vh]) => {
                let scale = (w / vw).min(h / vh);
                let (dx, dy) = (x + (w - vw * scale) / 2.0, y + (h - vh * scale) / 2.0);
                out.push_str(&format!(" transform=\"translate({dx} {dy}) scale({scale}) translate({} {})\">", -left, -top));
                (vw, vh)
            }
            None => {
                out.push_str(&format!(" transform=\"translate({x} {y})\">"));
                (w, h)
            }
        };
        self.children(node, inner, depth, file, out);
        out.push_str("</g>");
    }
}

fn hidden(node: &Node) -> bool {
    node.get_attribute("display").is_some_and(|value| value.trim() == "none")
        || node.get_attribute("style").is_some_and(|style| {
            style.split(';').filter_map(|one| one.split_once(':')).any(|(name, value)| name.trim().eq_ignore_ascii_case("display") && value.trim().eq_ignore_ascii_case("none"))
        })
}

fn view_box(node: &Node) -> Option<[f32; 4]> {
    let text = node.get_attribute("viewBox").or_else(|| node.get_attribute("viewbox"))?;
    let numbers: Vec<f32> = text.split([' ', ',', '\n', '\t']).filter(|part| !part.is_empty()).map(|part| part.parse().ok()).collect::<Option<_>>()?;
    <[f32; 4]>::try_from(numbers).ok().filter(|[_, _, w, h]| *w > 0.0 && *h > 0.0 && w.is_finite() && h.is_finite())
}

fn length(node: &Node, name: &str, full: f32) -> Option<f32> {
    let text = node.get_attribute(name)?.trim();
    let value = match text.strip_suffix('%') {
        Some(part) => part.parse::<f32>().ok()? * full / 100.0,
        None => text.trim_end_matches("px").parse().ok()?,
    };
    value.is_finite().then_some(value)
}

fn escaped(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

fn attributes(node: &Node, but: &[&str], out: &mut String) {
    let NodeType::Element { attributes, .. } = node.node_type() else { return };
    for attribute in attributes {
        let name = attribute.name.as_str();
        let painted = !matches!(name, "id" | "class" | "xmlns") && !name.starts_with("data-") && !name.starts_with("aria-") && !name.starts_with("on");
        if !painted || but.contains(&name) {
            continue;
        }
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        out.push_str(&escaped(&attribute.value));
        out.push('"');
    }
}

fn ids(root: &Node) -> HashMap<&str, &Node> {
    let mut found = HashMap::new();
    let mut open = vec![root];
    while let Some(node) = open.pop() {
        if let Some(id) = node.get_attribute("id") {
            found.entry(id).or_insert(node);
        }
        open.extend(node.children().iter().rev());
    }
    found
}

fn find<'n>(root: &'n Node, id: &str) -> Option<&'n Node> {
    let mut open = vec![root];
    while let Some(node) = open.pop() {
        if node.get_attribute("id") == Some(id) {
            return Some(node);
        }
        open.extend(node.children().iter().rev());
    }
    None
}

/// A sprite file as a tree, kept because every icon of a page asks for the same one.
fn parse(bytes: Arc<[u8]>) -> Rc<Node> {
    FILES.with(|files| {
        let mut files = files.borrow_mut();
        if let Some((_, tree)) = files.iter().find(|(known, _)| Arc::ptr_eq(known, &bytes)) {
            return Rc::clone(tree);
        }
        let mut holder = Node::new(NodeType::Element { tag_name: "div".into(), attributes: Vec::new(), events: Vec::new() });
        for node in crate::script::dom_tree::parse_fragment(&String::from_utf8_lossy(&bytes)) {
            holder.add_child(node);
        }
        let tree = Rc::new(holder);
        if files.len() == MAX_FILES {
            files.remove(0);
        }
        files.push((bytes, Rc::clone(&tree)));
        tree
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPRITE: &str = "<?xml version='1.0'?><svg xmlns='http://www.w3.org/2000/svg'><symbol id='a' viewBox='0 0 10 10' fill='none'><path d='M1 1'/><path d='M2 2'/></symbol><g id='b'><circle r='1'/></g></svg>";

    fn drawn(html: &str) -> String {
        let mut parser = crate::html::parser::Parser::new(html.into());
        let tree = parser.parse();
        let root = tree.root().unwrap();
        let svg = find(root, "s").unwrap();
        let bytes: Arc<[u8]> = SPRITE.as_bytes().into();
        Sprites::new(root).markup(svg, (20.0, 20.0), &|file| (file == "/i.svg").then(|| Arc::clone(&bytes)))
    }

    #[test]
    fn use_draws_what_it_names() {
        let local = drawn("<body><svg style='display:none'><symbol id='x' viewBox='0 0 40 40'><path d='M3 3'/></symbol></svg><svg id='s'><use xlink:href='#x'/></svg></body>");
        assert!(local.contains("viewBox=\"0 0 20 20\"") && local.contains("scale(0.5)") && local.contains("d=\"M3 3\""), "{local}");
        let file = drawn("<body><svg id='s' viewBox='0 0 20 20'><use href='/i.svg#a' x='4' width='10' height='10'></use><use href='/i.svg#b'/><use href='/no.svg#a'/></svg></body>");
        assert!(file.contains("translate(4 0)") && file.contains("scale(1)") && file.contains("fill=\"none\""), "{file}");
        assert!(file.contains("d=\"M1 1\"") && file.contains("d=\"M2 2\"") && file.contains("<circle"), "{file}");
    }

    #[test]
    fn definitions_are_not_drawn() {
        let out = drawn("<body><svg id='s' viewBox='0 0 9 9'><defs><clipPath id='c'><rect width='9' height='9'/></clipPath></defs><g clip-path='url(#c)'><path d='M4 4'/></g><path style='display: none' d='M5 5'/></svg></body>");
        assert!(!out.contains("rect") && !out.contains("M5") && out.contains("M4 4"), "{out}");
    }

    #[test]
    fn use_that_names_itself_or_grows_without_end_stops() {
        let mut html = String::from("<body><svg id='s'><g id='l0'><path d='M0 0'/></g><use href='#s'/>");
        for level in 1..30 {
            html.push_str(&format!("<g id='l{level}'>{}</g>", format!("<use href='#l{}'/>", level - 1).repeat(10)));
        }
        html.push_str("</svg></body>");
        assert!(drawn(&html).len() < 4 * MAX_ADDED);
    }
}
