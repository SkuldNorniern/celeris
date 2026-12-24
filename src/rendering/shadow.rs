//! Shadow trees for styling and layout.
//!
//! A host element keeps its shadow root as a `celeris-shadow-root` child (the
//! page script creates it). Before the cascade, the tree is composed: each
//! host's light children are replaced by its shadow tree, and each `<slot>`
//! in that tree holds the light children assigned to it. A slot
//! with nothing assigned keeps its own children as fallback content.

use std::borrow::Cow;

use crate::css::rules::{AtRule, Rule};
use crate::css::selector::{Selector, SelectorComponent};
use crate::dom::{Node, NodeType};

/// The tag of the element that holds a shadow root's children.
pub const SHADOW_ROOT_TAG: &str = "celeris-shadow-root";
/// On each element of a shadow tree: the id of its shadow root.
pub const SCOPE_ATTR: &str = "data-celeris-scope";
/// On a host: the id of its shadow root (for `:host`).
pub const HOST_ATTR: &str = "data-celeris-host";
/// On a light child assigned to a slot: the id of that slot's shadow root (for `::slotted`).
pub const SLOTTED_ATTR: &str = "data-celeris-slotted";

/// The rules of a shadow tree's `<style>` or `<link>`, limited to that tree:
/// each selector only matches elements of the shadow root `scope`, `:host`
/// matches the host, `:host(sel)` a host matching `sel`, and `::slotted(sel)`
/// the light children assigned to the tree's slots. `None` leaves them as they are.
pub fn scope_rules(rules: &[Rule], scope: Option<usize>) -> Vec<Rule> {
    match scope {
        None => rules.to_vec(),
        Some(id) => rules.iter().map(|rule| scope_rule(rule, id)).collect(),
    }
}

/// The rules a stylesheet source contributes. Shadow-scoped rules are scoped
/// to their tree; when the page has shadow roots, page rules skip the elements
/// inside them (inherited properties still reach them through the tree).
pub fn stylesheet_rules(rules: &[Rule], scope: Option<usize>, page_has_shadow: bool) -> Vec<Rule> {
    match scope {
        Some(id) => rules.iter().map(|rule| scope_rule(rule, id)).collect(),
        None if page_has_shadow => rules.iter().map(isolate_rule).collect(),
        None => rules.to_vec(),
    }
}

/// Whether any element of  has a shadow root.
pub fn has_shadow_root_in(root: &Node) -> bool {
    has_shadow_root(root)
}

fn isolate_rule(rule: &Rule) -> Rule {
    match rule {
        Rule::StyleRule { selectors, declarations } => Rule::StyleRule {
            selectors: selectors.iter().map(isolate_selector).collect(),
            declarations: declarations.clone(),
        },
        Rule::AtRule(at) => Rule::AtRule(match at {
            AtRule::Media { condition, rules } => AtRule::Media { condition: condition.clone(), rules: rules.iter().map(|r| Box::new(isolate_rule(r))).collect() },
            AtRule::Supports { condition, rules } => AtRule::Supports { condition: condition.clone(), rules: rules.iter().map(|r| Box::new(isolate_rule(r))).collect() },
            AtRule::Layer { name, rules } => AtRule::Layer { name: name.clone(), rules: rules.iter().map(|r| Box::new(isolate_rule(r))).collect() },
            other => other.clone(),
        }),
    }
}

/// The selector with `:not([data-celeris-scope])` on its rightmost compound.
fn isolate_selector(selector: &Selector) -> Selector {
    let start = selector
        .components
        .iter()
        .rposition(|c| matches!(c, SelectorComponent::Descendant | SelectorComponent::Child | SelectorComponent::Adjacent | SelectorComponent::Sibling))
        .map_or(0, |i| i + 1);
    let mut components = selector.components.clone();
    components.insert(start, SelectorComponent::PseudoClass(format!("not([{SCOPE_ATTR}])")));
    Selector::new(components)
}

fn scope_rule(rule: &Rule, scope: usize) -> Rule {
    match rule {
        Rule::StyleRule { selectors, declarations } => Rule::StyleRule {
            selectors: selectors.iter().flat_map(|selector| scope_selector(selector, scope)).collect(),
            declarations: declarations.clone(),
        },
        Rule::AtRule(at) => Rule::AtRule(match at {
            AtRule::Media { condition, rules } => AtRule::Media { condition: condition.clone(), rules: scope_boxed(rules, scope) },
            AtRule::Supports { condition, rules } => AtRule::Supports { condition: condition.clone(), rules: scope_boxed(rules, scope) },
            AtRule::Layer { name, rules } => AtRule::Layer { name: name.clone(), rules: scope_boxed(rules, scope) },
            other => other.clone(),
        }),
    }
}

fn scope_boxed(rules: &[Box<Rule>], scope: usize) -> Vec<Box<Rule>> {
    rules.iter().map(|rule| Box::new(scope_rule(rule, scope))).collect()
}

/// The selectors a shadow-scoped selector stands for; a `:host(...)` or
/// `::slotted(...)` argument that does not parse drops the selector.
fn scope_selector(selector: &Selector, scope: usize) -> Vec<Selector> {
    let scoped = |prefix: SelectorComponent, rest: &[SelectorComponent]| -> Selector {
        let mut components = vec![prefix];
        components.extend(rest.iter().cloned());
        Selector::new(components)
    };
    let id = scope.to_string();
    // `slot.a::slotted(b)`: what is assigned to the slot is right inside it.
    if let Some(at) = selector.components.iter().rposition(|c| matches!(c, SelectorComponent::PseudoElement(name) if name.starts_with("slotted("))).filter(|at| *at > 0) {
        let mut before = selector.components[..at].to_vec();
        if matches!(before.last(), Some(SelectorComponent::Descendant | SelectorComponent::Child | SelectorComponent::Adjacent | SelectorComponent::Sibling)) {
            before.push(SelectorComponent::Universal);
        }
        let slots = scope_selector(&Selector::new(before), scope);
        let taken = scope_selector(&Selector::new(selector.components[at..].to_vec()), scope);
        return slots
            .iter()
            .flat_map(|slot| {
                taken.iter().map(|taken| {
                    let mut components = slot.components.clone();
                    components.push(SelectorComponent::Child);
                    components.extend(taken.components.iter().cloned());
                    Selector::new(components)
                })
            })
            .collect();
    }
    match selector.components.split_first() {
        Some((SelectorComponent::PseudoClass(name), rest)) if name == "host" => {
            vec![scoped(SelectorComponent::Attribute(HOST_ATTR.into(), Some(id)), rest)]
        }
        Some((SelectorComponent::PseudoClass(name), rest)) if name.starts_with("host(") => {
            parse_argument(name, "host(")
                .into_iter()
                .map(|inner| {
                    let mut components = vec![SelectorComponent::Attribute(HOST_ATTR.into(), Some(id.clone()))];
                    components.extend(inner.components);
                    components.extend(rest.iter().cloned());
                    Selector::new(components)
                })
                .collect()
        }
        Some((SelectorComponent::PseudoElement(name), rest)) if name.starts_with("slotted(") => {
            parse_argument(name, "slotted(")
                .into_iter()
                .map(|inner| {
                    let mut components = vec![SelectorComponent::Attribute(SLOTTED_ATTR.into(), Some(id.clone()))];
                    components.extend(inner.components);
                    components.extend(rest.iter().cloned());
                    Selector::new(components)
                })
                .collect()
        }
        _ => vec![scoped(SelectorComponent::Attribute(SCOPE_ATTR.into(), Some(id)), &selector.components)],
    }
}

/// The selectors inside `name` (`host(.a)` with prefix `host(`).
fn parse_argument(name: &str, prefix: &str) -> Vec<Selector> {
    let inner = name[prefix.len()..].trim_end_matches(')');
    let sheet = crate::css::parser::CssParser::new(format!("{inner} {{}}")).parse();
    match sheet.rules().first() {
        Some(Rule::StyleRule { selectors, .. }) => selectors.clone(),
        _ => Vec::new(),
    }
}

/// The scope each shadow root goes by: roots with the same styles share one.
pub type Names = std::collections::HashMap<usize, usize>;

/// The tree to style and lay out: `root` itself when no element has a shadow
/// root, otherwise a copy with shadow trees composed in place of light children.
pub fn compose<'a>(root: &'a Node, names: &Names) -> Cow<'a, Node> {
    if has_shadow_root(root) { Cow::Owned(compose_node(root, names)) } else { Cow::Borrowed(root) }
}

fn tag(node: &Node) -> Option<&str> {
    match node.node_type() {
        NodeType::Element { tag_name, .. } => Some(tag_name.as_str()),
        _ => None,
    }
}

fn has_shadow_root(node: &Node) -> bool {
    node.children().iter().any(|child| tag(child) == Some(SHADOW_ROOT_TAG) || has_shadow_root(child))
}

fn set(node: &mut Node, attribute: &str, value: usize) {
    node.set_attribute(attribute, &value.to_string());
}

/// The shadow tree a node is in: its root's id, and the host's light children, which are
/// themselves in the tree `outer`.
struct Tree<'n, 'o> {
    scope: usize,
    light: Vec<&'n Node>,
    outer: Option<&'o Tree<'n, 'o>>,
}

fn compose_node(node: &Node, names: &Names) -> Node {
    let mut out = node.without_children();
    emit_children(node, None, names, &mut out);
    out
}

/// Adds what is shown in `node` to `out`: its shadow tree when it has one.
fn emit_children<'n, 'o>(node: &'n Node, tree: Option<&'o Tree<'n, 'o>>, names: &'o Names, out: &mut Node) {
    match node.children().iter().find(|child| tag(child) == Some(SHADOW_ROOT_TAG)) {
        Some(shadow) => {
            let scope = names.get(&shadow.id()).copied().unwrap_or(shadow.id());
            set(out, HOST_ATTR, scope);
            let light = node.children().iter().filter(|child| tag(child) != Some(SHADOW_ROOT_TAG)).collect();
            let inner = Tree { scope, light, outer: tree };
            for child in shadow.children() {
                emit(child, Some(&inner), None, names, out);
            }
        }
        None => {
            for child in node.children() {
                emit(child, tree, None, names, out);
            }
        }
    }
}

/// Adds `node` of `tree` to `out`; a slot holds what is assigned to it. `slotted` is the tree
/// whose slot took the node.
fn emit<'n, 'o>(node: &'n Node, tree: Option<&'o Tree<'n, 'o>>, slotted: Option<usize>, names: &'o Names, out: &mut Node) {
    crate::stack::grow(|| {
        if let (Some(within), Some("slot")) = (tree, tag(node)) {
            let name = node.get_attribute("name").unwrap_or("");
            let mut assigned = within.light.iter().filter(|child| match child.node_type() {
                NodeType::Element { .. } => child.get_attribute("slot").unwrap_or("") == name,
                NodeType::Text(_) => name.is_empty(),
                _ => false,
            }).peekable();
            let mut slot = node.without_children();
            set(&mut slot, SCOPE_ATTR, within.scope);
            if let Some(slotted) = slotted {
                set(&mut slot, SLOTTED_ATTR, slotted);
            }
            if assigned.peek().is_none() {
                for child in node.children() {
                    emit(child, tree, None, names, &mut slot);
                }
            }
            for child in assigned {
                emit(child, within.outer, Some(within.scope), names, &mut slot);
            }
            out.add_child(slot);
            return;
        }
        let mut shown = node.without_children();
        if tag(node).is_some() {
            if let Some(tree) = tree {
                set(&mut shown, SCOPE_ATTR, tree.scope);
            }
            if let Some(slotted) = slotted {
                set(&mut shown, SLOTTED_ATTR, slotted);
            }
        }
        emit_children(node, tree, names, &mut shown);
        out.add_child(shown);
    });
}

/// Makes the shadow roots the markup declares with `<template shadowrootmode>`.
pub fn declare_roots(node: &mut Node) {
    let mut has_root = false;
    for child in node.children_mut() {
        let mode = child.get_attribute("shadowrootmode").filter(|_| child.is_element("template")).map(str::to_ascii_lowercase);
        if let Some(mode) = mode.filter(|mode| !has_root && matches!(mode.as_str(), "open" | "closed")) {
            has_root = true;
            let mut root = Node::new(NodeType::Element { tag_name: SHADOW_ROOT_TAG.into(), attributes: Vec::new(), events: Vec::new() });
            root.set_attribute("data-mode", &mode);
            root.set_attribute("data-declared", "");
            if child.get_attribute("shadowrootdelegatesfocus").is_some() {
                root.set_attribute("data-delegates", "");
            }
            for inner in std::mem::take(child.children_mut()) {
                root.add_child(inner);
            }
            *child = root;
        }
        crate::stack::grow(|| declare_roots(child));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(tag: &str, attributes: &[(&str, &str)], children: Vec<Node>) -> Node {
        let mut node = Node::new(NodeType::Element {
            tag_name: tag.to_string(),
            attributes: attributes.iter().map(|(n, v)| crate::dom::Attribute { name: n.to_string(), value: v.to_string() }).collect(),
            events: Vec::new(),
        });
        for child in children {
            node.add_child(child);
        }
        node
    }

    fn names(node: &Node) -> Vec<String> {
        node.children().iter().filter_map(|c| tag(c).map(str::to_string)).collect()
    }

    #[test]
    fn shadow_tree_replaces_light_children_and_slots_take_assigned_ones() {
        let light = vec![
            element("b", &[("slot", "title")], vec![]),
            element("i", &[], vec![]),
        ];
        let shadow = element(SHADOW_ROOT_TAG, &[], vec![
            element("header", &[], vec![element("slot", &[("name", "title")], vec![])]),
            element("slot", &[], vec![]),
        ]);
        let mut host = element("x-host", &[], light);
        host.add_child(shadow);
        let page = element("div", &[], vec![host]);
        let composed = compose(&page, &Names::new());
        let host = &composed.children()[0];
        assert_eq!(names(host), ["header", "slot"]);
        assert_eq!(names(&host.children()[1]), ["i"]);
        assert_eq!(names(&host.children()[0].children()[0]), ["b"]);
    }

    #[test]
    fn trees_without_shadow_roots_are_borrowed() {
        let page = element("div", &[], vec![element("p", &[], vec![])]);
        assert!(matches!(compose(&page, &Names::new()), Cow::Borrowed(_)));
    }

    #[tokio::test]
    async fn shadow_contents_render_and_unslotted_light_children_do_not() {
        let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let html = "<html><body style='margin:0'><div id='h'>light</div><script>
            var host = document.getElementById('h');
            var root = host.attachShadow({ mode: 'open' });
            root.innerHTML = '<p>shadow</p><slot></slot>';
            var hidden = document.createElement('div');
            hidden.textContent = 'hidden';
            var dropped = document.createElement('div');
            dropped.textContent = 'dropped';
            hidden.attachShadow({ mode: 'open' }).innerHTML = '<span>inside</span>';
            hidden.appendChild(dropped);
            document.body.appendChild(hidden);
        </script></body></html>";
        let (list, _) = browser.load_html(html, "https://example.test/page").await.unwrap();
        let texts: Vec<String> = list
            .items()
            .iter()
            .filter_map(|item| match item {
                crate::rendering::DisplayItem::Text { content, .. } => Some(content.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"shadow".to_string()) && texts.contains(&"light".to_string()), "{texts:?}");
        assert!(texts.contains(&"inside".to_string()), "{texts:?}");
        assert!(!texts.contains(&"dropped".to_string()) && !texts.contains(&"hidden".to_string()), "{texts:?}");
    }

    #[tokio::test]
    async fn shadow_styles_stay_inside_their_tree_and_reach_host_and_slots() {
        let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let html = "<html><body style='margin:0'><div id='h'><span>light</span></div><p>outside</p><script>
            var host = document.getElementById('h');
            var root = host.attachShadow({ mode: 'open' });
            root.innerHTML = '<style>p { color: rgb(255, 0, 0) } :host { background: rgb(0, 128, 0) } ::slotted(span) { color: rgb(0, 0, 255) }</style><p>inside</p><slot></slot>';
        </script></body></html>";
        let (list, _) = browser.load_html(html, "https://example.test/page").await.unwrap();
        let color_of = |word: &str| {
            list.items().iter().find_map(|item| match item {
                crate::rendering::DisplayItem::Text { content, color, .. } if content == word => Some((color.r, color.g, color.b)),
                _ => None,
            })
        };
        assert_eq!(color_of("inside"), Some((255, 0, 0)));
        assert_eq!(color_of("light"), Some((0, 0, 255)));
        assert_ne!(color_of("outside"), Some((255, 0, 0)));
        let host_green = list.items().iter().any(|item| matches!(item,
            crate::rendering::DisplayItem::Rectangle { color, .. } if (color.r, color.g, color.b) == (0, 128, 0)));
        assert!(host_green);
    }
    #[tokio::test]
    async fn page_rules_do_not_reach_inside_shadow_trees() {
        let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let html = "<html><head><style>em { color: rgb(0, 255, 0) } div { color: rgb(0, 0, 255) }</style></head><body style='margin:0'><em>outer</em><div id='h'></div><script>
            var root = document.getElementById('h').attachShadow({ mode: 'open' });
            root.innerHTML = '<em>inner</em>';
        </script></body></html>";
        let (list, _) = browser.load_html(html, "https://example.test/page").await.unwrap();
        let color_of = |word: &str| {
            list.items().iter().find_map(|item| match item {
                crate::rendering::DisplayItem::Text { content, color, .. } if content == word => Some((color.r, color.g, color.b)),
                _ => None,
            })
        };
        assert_eq!(color_of("outer"), Some((0, 255, 0)));
        assert_ne!(color_of("inner"), Some((0, 255, 0)));
    }

    #[test]
    fn slots_pass_what_they_get_on_to_nested_hosts() {
        let slot = |attributes: &[(&str, &str)]| element("slot", attributes, vec![]);
        let inner_root = element(SHADOW_ROOT_TAG, &[], vec![element("main", &[], vec![slot(&[("name", "x")])])]);
        let inner = element("x-inner", &[], vec![inner_root, element("div", &[("slot", "x")], vec![slot(&[])]), slot(&[("name", "t"), ("slot", "x")])]);
        let outer_root = element(SHADOW_ROOT_TAG, &[], vec![inner]);
        let host = element("x-outer", &[], vec![outer_root, element("i", &[], vec![]), element("b", &[("slot", "t")], vec![])]);
        let page = element("div", &[], vec![host]);
        let composed = compose(&page, &Names::new());
        let main = &composed.children()[0].children()[0].children()[0];
        let slot = &main.children()[0];
        assert_eq!(names(slot), ["div", "slot"]);
        assert_eq!(names(&slot.children()[0].children()[0]), ["i"]);
        assert_eq!(names(&slot.children()[1]), ["b"]);
        assert!(slot.children()[0].get_attribute(SCOPE_ATTR).is_some(), "light children keep the scope of their own tree");
    }

    #[tokio::test]
    async fn shadow_trees_are_apart_from_the_page_and_events_are_retargeted() {
        let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><body><div id=h><i id=l>light</i></div><script>
            var h = document.getElementById('h'), root = h.attachShadow({ mode: 'open' });
            root.innerHTML = '<!--c--><p id=p><button id=b>x</button></p><slot id=s></slot>';
            var b = root.getElementById('b'), l = document.getElementById('l');
            console.log(h.firstChild === l, h.childNodes.length, h.children.length, h.childElementCount, h.lastChild === l, l.previousSibling, h.textContent, h.innerHTML);
            console.log(document.getElementById('b'), document.querySelector('p'), document.querySelectorAll('*').length, h.contains(b), root.contains(b), b.isConnected, b.closest('div'), l.matches(':first-child'));
            console.log(root.parentNode, root.host === h, root.firstChild.parentElement, b.getRootNode() === root, root.nodeName, root instanceof ShadowRoot, root.nodeType);
            var w = document.createTreeWalker(document.body, NodeFilter.SHOW_COMMENT); console.log(w.nextNode());
            console.log(h.cloneNode(true).outerHTML);
            var seen = [], note = function (name) { return function (e) { seen.push(name + ':' + e.target.id + ':' + e.eventPhase); }; };
            [[b, 'b'], [root, 'root'], [h, 'h'], [document, 'doc']].forEach(function (at) { at[0].addEventListener('e', note(at[1])); });
            b.dispatchEvent(new Event('e', { bubbles: true, composed: true })); console.log(seen.join(' ')); seen = [];
            b.dispatchEvent(new Event('e', { bubbles: true })); console.log(seen.join(' ')); seen = [];
            b.dispatchEvent(new Event('e', { composed: true })); console.log(seen.join(' ')); seen = [];
            root.getElementById('s').addEventListener('e', note('slot'));
            l.dispatchEvent(new Event('e', { bubbles: true })); console.log(seen.join(' '));
            h.addEventListener('q', function (e) { console.log(e.composedPath().map(function (n) { return n.id || n.nodeName || 'window'; }).join(' ')); });
            b.dispatchEvent(new Event('q', { bubbles: true, composed: true }));
            b.focus(); console.log(document.activeElement.id, root.activeElement.id);
            h.innerHTML = '<u>new</u>'; h.prepend(document.createElement('s')); console.log(h.shadowRoot === root, h.innerHTML, root.firstChild.nodeType);
        </script></body></html>";
        browser.load_html(html, "https://example.test/page").await.unwrap();
        for _ in 0..3 {
            browser.pump();
        }
        let said: Vec<String> = rx.try_iter().map(|line| line.1).collect();
        let wanted = [
            "true 1 1 1 true null light <i id=\"l\">light</i>",
            "null null 6 false true true null true",
            "null true null true #document-fragment true 11",
            "null",
            "<div id=\"h\"><i id=\"l\">light</i></div>",
            "b:b:2 root:b:3 h:h:2 doc:h:3",
            "b:b:2 root:b:3",
            "b:b:2 h:h:2",
            "slot:l:3 root:l:3 h:l:3 doc:l:3",
            "b p #document-fragment h BODY HTML #document window",
            "h b",
            "true <s></s><u>new</u> 8",
        ];
        assert_eq!(said, wanted);
    }

    #[tokio::test]
    async fn class_lists_are_whole_token_lists() {
        let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><body><p id=p class='a b  a'>x</p><script>
            var p = document.getElementById('p'), l = p.classList;
            console.log([...l].join('|'), l.length, l[1], l[5], l.item(0), l.item(9), l.value, String(l), l instanceof DOMTokenList);
            l.add('a', 'c'); console.log(p.className, l.replace('b', 'd'), p.className, l.toggle('a'), p.className);
            var out = []; l.forEach(function (n, i) { out.push(i + n); }); console.log(out.join(), Array.from(l.entries()).join(';'), Array.from(l).length);
            p.classList = 'q r'; p.style = 'color: red'; console.log(p.className, p.style.color);
        </script></body></html>";
        browser.load_html(html, "https://example.test/page").await.unwrap();
        let said: Vec<String> = rx.try_iter().map(|line| line.1).collect();
        assert_eq!(said, ["a|b 2 b undefined a null a b  a a b  a true", "a b c true a d c false d c", "0d,1c 0,d;1,c 2", "q r red"]);
    }

    #[tokio::test]
    async fn a_blank_frame_has_a_document_of_its_own() {
        let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><body><script>
            var f = document.createElement('iframe'); console.log(f.contentWindow, f.contentDocument);
            document.body.appendChild(f); var d = f.contentDocument, w = f.contentWindow;
            d.body.innerHTML = '<b id=in>x</b>';
            console.log(d === w.document, d !== document, d.defaultView === w, d.getElementById('in').textContent, document.getElementById('in'), w.frameElement === f, w.Array === Array);
            f.src = 'https://other.test/'; console.log(f.contentDocument);
        </script></body></html>";
        browser.load_html(html, "https://example.test/page").await.unwrap();
        let said: Vec<String> = rx.try_iter().map(|line| line.1).collect();
        assert_eq!(said, ["null null", "true true true x null true true", "null"]);
    }

    #[tokio::test]
    async fn slots_hide_style_and_place_what_they_hold() {
        let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let html = "<html><head><style>x-a > b { color: rgb(1,0,0) } x-a > :nth-child(2) { color: rgb(2,0,0) } nav b { color: rgb(9,9,9) }</style></head><body style='margin:0'><x-a><template shadowrootmode=open><style>
            nav { display: flex; color: rgb(3,0,0) } slot[name=w]::slotted(u) { color: rgb(4,0,0) } .q ::slotted(s) { color: rgb(5,0,0) } slot.off { display: none }
            </style><nav><slot></slot><slot name=h hidden></slot><slot name=o class=off></slot></nav><p class=q><slot name=w></slot><slot name=n>fallback</slot></p></template><b>one</b><i>two</i><em>three</em><b slot=h>hid</b><b slot=o>off</b><u slot=w>under</u><s slot=w>struck</s></x-a></body></html>";
        let (list, _) = browser.load_html(html, "https://example.test/page").await.unwrap();
        let texts: Vec<(String, u8, f32, f32)> = list
            .items()
            .iter()
            .filter_map(|item| match item {
                crate::rendering::DisplayItem::Text { content, color, x, y, .. } => Some((content.trim().to_string(), color.r, *x, *y)),
                _ => None,
            })
            .collect();
        let of = |word: &str| texts.iter().find(|t| t.0 == word).cloned().unwrap_or_else(|| panic!("{word} in {texts:?}"));
        assert_eq!([of("one").1, of("two").1, of("three").1, of("under").1, of("struck").1], [1, 2, 3, 4, 5]);
        assert!(texts.iter().all(|t| t.0 != "hid" && t.0 != "off"), "{texts:?}");
        assert!(of("one").3 == of("two").3 && of("two").2 > of("one").2, "the slotted ones are items of the flex box: {texts:?}");
        of("fallback");
    }

    #[tokio::test]
    async fn declared_roots_component_templates_and_slots_work() {
        let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><body style='margin:0'><template><style>p{color:rgb(255,0,0)}</style></template><p>page</p><x-a id=h><template shadowrootmode=open><style>em{color:rgb(0,0,255)}</style><em>shadow</em><slot name=s></slot><slot></slot></template><b slot=s>one</b><i>two</i></x-a><script>
            var h = document.getElementById('h'), root = h.shadowRoot;
            console.log(root instanceof ShadowRoot, root.mode, root.host === h, root.nodeType, root.nodeName, h.querySelector('template'));
            var named = root.querySelector('slot[name=s]');
            console.log(named.assignedElements()[0].textContent, named.assignedNodes().length, root.querySelectorAll('slot')[1].assignedElements()[0].tagName, h.querySelector('b').assignedSlot === named);
            console.log(root.querySelector('em').getRootNode() === root, root.querySelector('em').getRootNode({ composed: true }) === document);
            named.addEventListener('slotchange', function (e) { console.log('changed ' + named.assignedElements().length); });
            setTimeout(function () { var u = document.createElement('u'); u.slot = 's'; h.appendChild(u); }, 0);
            var t = document.createElement('template'); t.innerHTML = '<ul><?lit$1$></ul><a b=1></a>';
            console.log(t.content.firstChild.firstChild.nodeType, t.content.firstChild.firstChild.data, t.content.childNodes.length);
            console.log(h.attachShadow({ mode: 'open' }) === root ? 'same' : 'other', root.childNodes.length);
            try { h.attachShadow({ mode: 'open' }); } catch (e) { console.log(e.name); }
            root.innerHTML = '<em>shadow</em><slot name=s></slot>';
        </script></body></html>";
        let (list, _) = browser.load_html(html, "https://example.test/page").await.unwrap();
        for _ in 0..5 {
            browser.pump();
        }
        let color_of = |word: &str| {
            list.items().iter().find_map(|item| match item {
                crate::rendering::DisplayItem::Text { content, color, .. } if content == word => Some((color.r, color.g, color.b)),
                _ => None,
            })
        };
        assert_eq!(color_of("page"), Some((0, 0, 0)), "a template's styles are not the page's");
        let logs: Vec<String> = rx.try_iter().map(|(_, text)| text).collect();
        for wanted in ["true open true 11 #document-fragment null", "one 1 I true", "true true", "8 ?lit$1$ 2", "same 0", "NotSupportedError"] {
            assert!(logs.iter().any(|log| log.contains(wanted)), "{wanted}: {logs:?}");
        }
    }

    #[tokio::test]
    async fn styles_added_by_scripts_keep_to_their_tree() {
        let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><body><p id=p>page</p><x-a id=a></x-a><x-a id=b></x-a><x-a id=c></x-a><script>
            var color = function (e) { return getComputedStyle(e).color; }, p = document.getElementById('p');
            var hosts = ['a', 'b', 'c'].map(function (id) {
                var host = document.getElementById(id);
                host.attachShadow({ mode: 'open' }).innerHTML = '<style>p{color:rgb(1,0,0)} :host{color:rgb(2,0,0)}</style><p>in</p><i>i</i>';
                return host.shadowRoot;
            });
            console.log('one ' + [color(p), color(hosts[0].querySelector('p')), color(hosts[2].querySelector('p')), color(hosts[1].querySelector('i'))].join(' '));
            var sheet = new CSSStyleSheet(); sheet.replaceSync('p{color:rgb(3,0,0)}');
            hosts[1].adoptedStyleSheets = [sheet];
            console.log('two ' + [color(p), color(hosts[0].querySelector('p')), color(hosts[1].querySelector('p')), hosts[1].adoptedStyleSheets.length].join(' '));
            sheet.replaceSync('p{color:rgb(4,0,0)}');
            hosts[0].adoptedStyleSheets.push(sheet);
            console.log('three ' + [color(p), color(hosts[0].querySelector('p')), color(hosts[1].querySelector('p')), color(hosts[2].querySelector('p'))].join(' '));
            document.adoptedStyleSheets.push(sheet);
            console.log('four ' + [color(p), color(hosts[2].querySelector('p'))].join(' '));
        </script></body></html>";
        browser.load_html(html, "https://example.test/page").await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, text)| text).collect();
        assert_eq!(logs, [
            "one rgb(0, 0, 0) rgb(1, 0, 0) rgb(1, 0, 0) rgb(2, 0, 0)",
            "two rgb(0, 0, 0) rgb(1, 0, 0) rgb(3, 0, 0) 1",
            "three rgb(0, 0, 0) rgb(4, 0, 0) rgb(4, 0, 0) rgb(1, 0, 0)",
            "four rgb(4, 0, 0) rgb(1, 0, 0)",
        ]);
    }
}
