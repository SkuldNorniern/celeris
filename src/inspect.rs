//! What developer tools read from a page, and change in it.

use std::collections::{HashMap, HashSet};

use crate::Browser;
use crate::css::rules::{AtRule, Rule};
use crate::dom::{Node, NodeType};
use crate::rendering::shadow::{HOST_ATTR, SCOPE_ATTR, SHADOW_ROOT_TAG, SLOTTED_ATTR};

pub use crate::networking::log::RequestEntry;

/// Rows of the element tree given at once.
const MAX_ROWS: usize = 5000;
/// The longest text of a row.
const MAX_ROW_TEXT: usize = 300;

/// A row of the element tree.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeRow {
    pub id: usize,
    pub depth: usize,
    pub kind: RowKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowKind {
    Element {
        tag: String,
        attributes: Vec<(String, String)>,
        /// It holds more than `text` shows.
        parts: bool,
        open: bool,
        /// All it holds, when that is one short text.
        text: Option<String>,
    },
    /// The end tag of an open element.
    End(String),
    Text(String),
    Comment(String),
    Shadow { open: bool },
}

/// A rule that matches an element.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchedRule {
    pub selector: String,
    /// The file or `<style>` it comes from.
    pub source: String,
    /// The ancestor the rule matches, when it only reaches the element by inheritance.
    pub from: Option<String>,
    pub declarations: Vec<DeclaredValue>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeclaredValue {
    pub property: String,
    pub value: String,
    pub important: bool,
    /// Another declaration wins over it.
    pub lost: bool,
}

/// An element's styles and geometry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeFacts {
    pub id: usize,
    /// The element and what is around it, outermost first: node and label.
    pub path: Vec<(usize, String)>,
    /// The `style` attribute.
    pub inline: Vec<DeclaredValue>,
    /// Strongest first.
    pub rules: Vec<MatchedRule>,
    pub computed: Vec<(String, String)>,
    /// The border box in the window, when it has one.
    pub area: Option<[f32; 4]>,
    /// Top, right, bottom, left.
    pub margin: [f32; 4],
    pub border: [f32; 4],
    pub padding: [f32; 4],
}

/// A change to an element made by hand.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeEdit {
    /// `None` takes the attribute away.
    Attribute(String, Option<String>),
    /// A property of the `style` attribute; an empty value takes it away.
    Style(String, String),
    Remove,
}

/// A cookie as the jar holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct CookieFacts {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
}

/// What a page keeps on this computer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StorageFacts {
    pub origin: String,
    pub local: Vec<(String, String)>,
    pub session: Vec<(String, String)>,
    pub cookies: Vec<CookieFacts>,
}

/// How the page's load went and what it takes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpeedFacts {
    /// Name and milliseconds from the start of the load.
    pub marks: Vec<(String, f64)>,
    /// What scripts hold, in bytes.
    pub script_bytes: u64,
    pub elements: usize,
    pub layouts: u64,
    pub requests: usize,
    pub received: usize,
}

fn is_hidden(name: &str) -> bool {
    name == SCOPE_ATTR || name == HOST_ATTR || name == SLOTTED_ATTR
}

fn shortened(text: &str) -> String {
    let mut out: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((at, _)) = out.char_indices().nth(MAX_ROW_TEXT) {
        out.truncate(at);
        out.push('…');
    }
    out
}

fn shows(node: &Node) -> bool {
    !matches!(node.node_type(), NodeType::Text(text) if text.trim().is_empty())
}

/// The rows of `node`, in document order. Goes as deep as `open` says, on its own stack of nodes.
fn rows(root: &Node, open: &HashSet<usize>) -> Vec<NodeRow> {
    enum Step<'a> {
        Node(&'a Node, usize),
        End(usize, String, usize),
    }
    let mut out = Vec::new();
    let mut left = vec![Step::Node(root, 0)];
    while let Some(step) = left.pop() {
        if out.len() >= MAX_ROWS {
            break;
        }
        let (node, depth) = match step {
            Step::Node(node, depth) => (node, depth),
            Step::End(id, tag, depth) => {
                out.push(NodeRow { id, depth, kind: RowKind::End(tag) });
                continue;
            }
        };
        let id = node.id();
        match node.node_type() {
            NodeType::Text(text) => out.push(NodeRow { id, depth, kind: RowKind::Text(shortened(text)) }),
            NodeType::Comment(text) => out.push(NodeRow { id, depth, kind: RowKind::Comment(shortened(text)) }),
            NodeType::Element { tag_name, attributes, .. } => {
                let held: Vec<&Node> = node.children().iter().filter(|child| shows(child)).collect();
                let opened = open.contains(&id);
                let shadow = tag_name == SHADOW_ROOT_TAG;
                let text = match held[..] {
                    [only] if !shadow => match only.node_type() {
                        NodeType::Text(text) if text.len() <= 80 => Some(shortened(text)),
                        _ => None,
                    },
                    _ => None,
                };
                let parts = !held.is_empty() && text.is_none();
                let kind = if shadow {
                    RowKind::Shadow { open: opened }
                } else {
                    let attributes = attributes.iter().filter(|a| !is_hidden(&a.name)).map(|a| (a.name.clone(), shortened(&a.value))).collect();
                    RowKind::Element { tag: tag_name.clone(), attributes, parts, open: opened && parts, text }
                };
                out.push(NodeRow { id, depth, kind });
                if opened && (parts || shadow) {
                    if !shadow {
                        left.push(Step::End(id, tag_name.clone(), depth));
                    }
                    left.extend(held.into_iter().rev().map(|child| Step::Node(child, depth + 1)));
                }
            }
        }
    }
    out
}

/// `node` and what is around it, outermost first.
fn path_to(root: &Node, id: usize) -> Option<Vec<&Node>> {
    // Parents by the order of the walk, so a deep page needs no deep recursion.
    let mut seen: Vec<(&Node, usize)> = vec![(root, usize::MAX)];
    let mut left = vec![0usize];
    while let Some(at) = left.pop() {
        let node = seen[at].0;
        if node.id() == id {
            let (mut path, mut next) = (Vec::new(), at);
            while next != usize::MAX {
                path.push(seen[next].0);
                next = seen[next].1;
            }
            path.reverse();
            return Some(path);
        }
        for child in node.children() {
            left.push(seen.len());
            seen.push((child, at));
        }
    }
    None
}

fn label(node: &Node) -> String {
    let NodeType::Element { tag_name, .. } = node.node_type() else {
        return match node.node_type() {
            NodeType::Comment(_) => "#comment".into(),
            _ => "#text".into(),
        };
    };
    if tag_name == SHADOW_ROOT_TAG {
        return "#shadow-root".into();
    }
    let mut out = tag_name.clone();
    if let Some(id) = node.get_attribute("id").filter(|id| !id.is_empty()) {
        out.push('#');
        out.push_str(id);
    } else if let Some(class) = node.get_attribute("class").and_then(|class| class.split_whitespace().next()) {
        out.push('.');
        out.push_str(class);
    }
    out
}

/// A sheet's rules and where they come from.
pub(crate) struct RuleSource {
    pub owner: Option<usize>,
    pub rules: Vec<Rule>,
}

/// How strong a rule is: outside any layer, its specificity, its place.
type Strength = (bool, (u32, u32, u32), usize);

struct Matcher<'a> {
    media: crate::css::style::Media,
    node: &'a Node,
    around: &'a [&'a Node],
    order: usize,
    found: Vec<(Strength, String, usize, Vec<DeclaredValue>)>,
}

impl Matcher<'_> {
    fn walk(&mut self, rules: &mut dyn Iterator<Item = &Rule>, source: usize, layered: bool) {
        for rule in rules {
            match rule {
                Rule::StyleRule { selectors, declarations } => {
                    self.order += 1;
                    let matched = selectors.iter().filter(|s| crate::css::style::matches_selector(self.node, self.around, s)).max_by_key(|s| (s.specificity.0, s.specificity.1, s.specificity.2));
                    if let Some(selector) = matched {
                        let s = &selector.specificity;
                        self.found.push(((!layered, (s.0, s.1, s.2), self.order), selector.text(), source, declared(declarations)));
                    }
                }
                Rule::AtRule(AtRule::Media { condition, rules }) if crate::css::style::media_matches(condition, &self.media) => self.walk(&mut rules.iter().map(|r| &**r), source, layered),
                Rule::AtRule(AtRule::Supports { condition, rules }) if crate::css::style::supports_matches(condition) => self.walk(&mut rules.iter().map(|r| &**r), source, layered),
                Rule::AtRule(AtRule::Container { rules, .. }) => self.walk(&mut rules.iter().map(|r| &**r), source, layered),
                Rule::AtRule(AtRule::Layer { rules, .. }) => self.walk(&mut rules.iter().map(|r| &**r), source, true),
                _ => {}
            }
        }
    }
}

fn declared(declarations: &[crate::css::rules::Declaration]) -> Vec<DeclaredValue> {
    declarations.iter().map(|d| DeclaredValue { property: d.property.clone(), value: d.value.css_text(), important: d.important, lost: false }).collect()
}

/// Marks what a stronger declaration of the same property beats. `lists` go from the strongest on.
fn mark_lost(lists: &mut [&mut Vec<DeclaredValue>]) {
    let mut winner: HashMap<String, (usize, usize, bool)> = HashMap::new();
    for (i, list) in lists.iter().enumerate() {
        for (j, value) in list.iter().enumerate() {
            // Within one rule the later wins, between rules the earlier in the list.
            let wins = winner.get(&value.property).is_none_or(|&(at, _, important)| if value.important == important { at == i } else { value.important });
            if wins {
                winner.insert(value.property.clone(), (i, j, value.important));
            }
        }
    }
    for (i, list) in lists.iter_mut().enumerate() {
        for (j, value) in list.iter_mut().enumerate() {
            value.lost = winner.get(&value.property).is_some_and(|&(a, b, _)| (a, b) != (i, j));
        }
    }
}

const INHERITED: &[&str] = &["color", "cursor", "direction", "font", "font-family", "font-size", "font-style", "font-variant", "font-weight", "letter-spacing", "line-height", "list-style", "list-style-type", "text-align", "text-indent", "text-transform", "visibility", "white-space", "word-break", "word-spacing", "overflow-wrap"];

fn inherits(property: &str) -> bool {
    property.starts_with("--") || INHERITED.contains(&property)
}

impl Browser {
    /// Developer tools are open on the page: its requests keep their headers and replies.
    pub fn set_inspected(&mut self, on: bool) {
        self.networking.manager.log().set_detailed(on);
    }

    /// The page's element tree, the nodes in `open` unfolded.
    pub fn inspect_tree(&self, open: &HashSet<usize>) -> Vec<NodeRow> {
        self.page.as_ref().map(|page| rows(&page.root.borrow(), open)).unwrap_or_default()
    }

    /// The nodes whose markup or text has `text`, or that `text` as a selector matches.
    pub fn inspect_find(&self, text: &str) -> Vec<usize> {
        const MAX_FOUND: usize = 500;
        let Some(page) = self.page.as_ref() else { return Vec::new() };
        let wanted = text.trim().to_lowercase();
        if wanted.is_empty() {
            return Vec::new();
        }
        let selectors: Vec<_> = crate::css::parser::CssParser::new(format!("{text} {{ top: 0 }}")).parse().rules().iter().filter_map(|rule| match rule {
            Rule::StyleRule { selectors, .. } => Some(selectors.clone()),
            Rule::AtRule(_) => None,
        }).flatten().collect();
        fn walk<'a>(node: &'a Node, around: &mut Vec<&'a Node>, wanted: &str, selectors: &[crate::css::selector::Selector], out: &mut Vec<usize>) {
            if out.len() >= MAX_FOUND {
                return;
            }
            let found = match node.node_type() {
                NodeType::Element { tag_name, attributes, .. } => {
                    tag_name.contains(wanted)
                        || attributes.iter().any(|a| !is_hidden(&a.name) && (a.name.contains(wanted) || a.value.to_lowercase().contains(wanted)))
                        || selectors.iter().any(|s| crate::css::style::matches_selector(node, around, s))
                }
                NodeType::Text(text) | NodeType::Comment(text) => text.to_lowercase().contains(wanted),
            };
            if found {
                out.push(node.id());
            }
            around.push(node);
            for child in node.children() {
                crate::stack::grow(|| walk(child, around, wanted, selectors, out));
            }
            around.pop();
        }
        let mut out = Vec::new();
        walk(&page.root.borrow(), &mut Vec::new(), &wanted, &selectors, &mut out);
        out
    }

    /// The styles and geometry of `node`; for a text, of the element around it.
    pub fn inspect_node(&mut self, id: usize) -> Option<NodeFacts> {
        let page = self.page.as_ref()?;
        page.layout.ensure_layout();
        let root = page.root.borrow();
        let path = path_to(&root, id)?;
        let labels = path.iter().map(|node| (node.id(), label(node))).collect();
        let element = path.iter().rev().find(|node| node.tag_name().is_some_and(|tag| tag != SHADOW_ROOT_TAG))?.id();
        let mut facts = NodeFacts { id: element, path: labels, ..Default::default() };

        let sources = page.layout.rule_sources();
        let names: Vec<String> = sources.iter().map(|source| match source.owner {
            Some(owner) => path_to(&root, owner).and_then(|path| path.last().and_then(|node| node.get_attribute("href")).map(file_name)).unwrap_or_else(|| "<style>".into()),
            None => "adopted".into(),
        }).collect();
        let composed = page.layout.composed(&root);
        let shown = path_to(&composed, element)?;
        let media = page.layout.media();
        let rules_of = |at: usize| {
            let mut matcher = Matcher { media, node: shown[at], around: &shown[..at], order: 0, found: Vec::new() };
            for (i, source) in sources.iter().enumerate() {
                matcher.walk(&mut source.rules.iter(), i, false);
            }
            let mut found = matcher.found;
            found.sort_by_key(|(strength, ..)| std::cmp::Reverse(*strength));
            found
        };
        let last = shown.len() - 1;
        if let Some(style) = shown[last].get_attribute("style") {
            let parsed = crate::css::parser::CssParser::new(format!("* {{{style}}}")).parse();
            for rule in parsed.rules() {
                if let Rule::StyleRule { declarations, .. } = rule {
                    facts.inline.extend(declared(declarations));
                }
            }
        }
        facts.rules = rules_of(last).into_iter().map(|(_, selector, source, declarations)| MatchedRule { selector, source: names[source].clone(), from: None, declarations }).collect();
        for at in (0..last).rev() {
            for (_, selector, source, mut declarations) in rules_of(at) {
                declarations.retain(|d| inherits(&d.property));
                if !declarations.is_empty() && facts.rules.len() < 200 {
                    facts.rules.push(MatchedRule { selector, source: names[source].clone(), from: Some(label(shown[at])), declarations });
                }
            }
        }
        let mut lists: Vec<&mut Vec<DeclaredValue>> = vec![&mut facts.inline];
        lists.extend(facts.rules.iter_mut().map(|rule| &mut rule.declarations));
        mark_lost(&mut lists);

        let zoom = page.layout.zoom();
        let scroll = page.layout.scroll();
        facts.area = page.layout.node_box(shown[last]).map(|[x, y, w, h]| [x - scroll.0, y - scroll.1, w, h]);
        let edges = page.layout.edges(element);
        facts.border.copy_from_slice(&edges[..4]);
        facts.padding.copy_from_slice(&edges[4..]);
        drop(composed);
        drop(root);
        self.script.run_host_call(&format!(
            "__celeris_inspect_text = (function () {{ var node = document.__celeris_wrap({element}), style = getComputedStyle(node), out = []; for (var i = 0; i < style.length; i++) out.push(style[i] + '\\t' + style.getPropertyValue(style[i])); return out.join('\\n'); }})();"
        ));
        let text = self.script.host_text("__celeris_inspect_text");
        self.script.run_host_call("__celeris_inspect_text = '';");
        facts.computed = text.lines().filter_map(|line| line.split_once('\t')).map(|(name, value)| (name.to_string(), value.to_string())).collect();
        facts.computed.sort();
        for (side, name) in ["margin-top", "margin-right", "margin-bottom", "margin-left"].into_iter().enumerate() {
            let value = facts.computed.iter().find(|(known, _)| known == name).and_then(|(_, value)| value.strip_suffix("px")?.parse::<f32>().ok());
            facts.margin[side] = value.unwrap_or(0.0) * zoom;
        }
        Some(facts)
    }

    /// Changes an element as a script would, so the page notices.
    pub fn inspect_edit(&mut self, id: usize, edit: &NodeEdit) {
        let text = crate::indexed_db::json_string;
        let change = match edit {
            NodeEdit::Attribute(name, Some(value)) => format!("node.setAttribute({}, {});", text(name), text(value)),
            NodeEdit::Attribute(name, None) => format!("node.removeAttribute({});", text(name)),
            NodeEdit::Style(name, value) => {
                let (value, important) = value.trim().strip_suffix("!important").map_or((value.trim(), ""), |value| (value.trim(), "important"));
                format!("node.style.setProperty({}, {}, {});", text(name), text(value), text(important))
            }
            NodeEdit::Remove => "node.remove();".to_string(),
        };
        self.script.run_host_call(&format!("(function (node) {{ if (node) {{ {change} }} }})(document.__celeris_wrap({id}));"));
    }

    /// Runs what the user typed at the console's prompt; its answer comes as a `result` message.
    /// `node` is the element they have selected.
    pub fn run_in_console(&mut self, source: &str, node: Option<usize>) {
        if self.page.is_none() || !self.config.enable_javascript {
            return;
        }
        let call = format!("__celeris_inspect_run({}, {});", crate::indexed_db::json_string(source), node.unwrap_or(0));
        self.script.run_host_call(&call);
        self.script.microtask_checkpoint();
    }

    /// Changes with each layout of the page, and so with each change to its elements.
    pub fn page_revision(&self) -> Option<u64> {
        self.page.as_ref()?.layout.layout_number()
    }

    /// Rises whenever the page's requests change.
    pub fn requests_revision(&self) -> u64 {
        self.networking.manager.log().revision()
    }

    /// What the page asked the network for.
    pub fn requests(&self) -> Vec<RequestEntry> {
        self.networking.manager.log().entries()
    }

    /// The text a request got back, when it was kept.
    pub fn request_reply(&self, id: u64) -> Option<String> {
        self.networking.manager.log().reply(id)
    }

    pub fn clear_requests(&self) {
        self.networking.manager.log().clear();
    }

    /// What the page's site keeps here.
    pub fn inspect_storage(&self) -> StorageFacts {
        let Some(page) = self.page.as_ref() else { return StorageFacts::default() };
        let Ok(url) = crate::url::Url::parse(&page.url) else { return StorageFacts::default() };
        let origin = url.origin();
        StorageFacts {
            local: self.networking.local_storage.items(&origin),
            session: self.script.session_items(&origin),
            cookies: self.networking.manager.cookie_facts(&page.url),
            origin,
        }
    }

    /// Takes a cookie of the page's site away.
    pub fn remove_cookie(&mut self, cookie: &CookieFacts) {
        self.networking.manager.remove_cookie(&cookie.name, &cookie.domain, &cookie.path);
    }

    /// How the page's load went.
    pub fn inspect_speed(&mut self) -> SpeedFacts {
        self.script.run_host_call(
            "__celeris_inspect_text = (function () { var at = performance.getEntriesByType('navigation')[0] || {}, out = [];\
             ['responseStart', 'responseEnd', 'domInteractive', 'domContentLoadedEventEnd', 'domComplete', 'loadEventEnd'].forEach(function (name) { if (at[name]) out.push(name + '\\t' + at[name]); });\
             performance.getEntriesByType('paint').forEach(function (entry) { out.push(entry.name + '\\t' + entry.startTime); }); return out.join('\\n'); })();",
        );
        let text = self.script.host_text("__celeris_inspect_text");
        let mut marks: Vec<(String, f64)> = text.lines().filter_map(|line| line.split_once('\t')).filter_map(|(name, at)| Some((name.to_string(), at.parse().ok()?))).collect();
        marks.sort_by(|a, b| a.1.total_cmp(&b.1));
        let requests = self.requests();
        let mut elements = 0;
        if let Some(page) = self.page.as_ref() {
            let root = page.root.borrow();
            let mut left = vec![&*root];
            while let Some(node) = left.pop() {
                elements += usize::from(node.tag_name().is_some());
                left.extend(node.children());
            }
        }
        SpeedFacts {
            marks,
            script_bytes: self.script.held_bytes(),
            elements,
            layouts: self.page.as_ref().and_then(|page| page.layout.layout_number()).unwrap_or(0),
            requests: requests.len(),
            received: requests.iter().map(|entry| entry.size).sum(),
        }
    }
}

fn file_name(address: &str) -> String {
    let path = address.split(['?', '#']).next().unwrap_or(address);
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string()
}

#[cfg(test)]
mod tests;
