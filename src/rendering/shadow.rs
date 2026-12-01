//! Shadow trees for styling and layout.
//!
//! A host element keeps its shadow root as a `celeris-shadow-root` child (the
//! page script creates it). Before the cascade, the tree is composed: each
//! host's light children are replaced by its shadow tree, and each `<slot>`
//! in that tree is replaced by the light children assigned to it. A slot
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

/// The tree to style and lay out: `root` itself when no element has a shadow
/// root, otherwise a copy with shadow trees composed in place of light children.
pub fn compose(root: &Node) -> Cow<'_, Node> {
    if has_shadow_root(root) { Cow::Owned(compose_node(root)) } else { Cow::Borrowed(root) }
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

fn compose_node(node: &Node) -> Node {
    let mut out = node.without_children();
    match node.children().iter().find(|child| tag(child) == Some(SHADOW_ROOT_TAG)) {
        Some(shadow) => {
            let scope = shadow.id();
            set(&mut out, HOST_ATTR, scope);
            let light: Vec<&Node> = node.children().iter().filter(|child| tag(child) != Some(SHADOW_ROOT_TAG)).collect();
            for child in shadow.children() {
                fill(child, &light, scope, &mut out);
            }
        }
        None => {
            for child in node.children() {
                out.add_child(compose_node(child));
            }
        }
    }
    out
}

/// Adds a node of shadow tree `scope` to `out`, with `light` the host's light
/// children. Slots at any depth of the shadow tree take their assigned light
/// children; a nested host composes its own shadow tree.
fn fill(node: &Node, light: &[&Node], scope: usize, out: &mut Node) {
    if tag(node).is_none() || node.children().iter().any(|child| tag(child) == Some(SHADOW_ROOT_TAG)) {
        let mut composed = compose_node(node);
        if tag(node).is_some() {
            set(&mut composed, SCOPE_ATTR, scope);
        }
        out.add_child(composed);
        return;
    }
    if tag(node) == Some("slot") {
        let name = node.get_attribute("name").unwrap_or("");
        let assigned: Vec<&Node> = light
            .iter()
            .copied()
            .filter(|child| child.get_attribute("slot").unwrap_or("") == name)
            .collect();
        if assigned.is_empty() {
            for child in node.children() {
                fill(child, light, scope, out);
            }
        } else {
            for child in assigned {
                let mut slotted = compose_node(child);
                if tag(child).is_some() {
                    set(&mut slotted, SLOTTED_ATTR, scope);
                }
                out.add_child(slotted);
            }
        }
        return;
    }
    let mut element = node.without_children();
    set(&mut element, SCOPE_ATTR, scope);
    for child in node.children() {
        fill(child, light, scope, &mut element);
    }
    out.add_child(element);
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
        let composed = compose(&page);
        let host = &composed.children()[0];
        assert_eq!(names(host), ["header", "i"]);
        assert_eq!(names(&host.children()[0]), ["b"]);
    }

    #[test]
    fn trees_without_shadow_roots_are_borrowed() {
        let page = element("div", &[], vec![element("p", &[], vec![])]);
        assert!(matches!(compose(&page), Cow::Borrowed(_)));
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
}
