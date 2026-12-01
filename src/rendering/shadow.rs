//! Shadow trees for styling and layout.
//!
//! A host element keeps its shadow root as a `celeris-shadow-root` child (the
//! page script creates it). Before the cascade, the tree is composed: each
//! host's light children are replaced by its shadow tree, and each `<slot>`
//! in that tree is replaced by the light children assigned to it. A slot
//! with nothing assigned keeps its own children as fallback content.

use std::borrow::Cow;

use crate::dom::{Node, NodeType};

/// The tag of the element that holds a shadow root's children.
pub const SHADOW_ROOT_TAG: &str = "celeris-shadow-root";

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

fn compose_node(node: &Node) -> Node {
    let mut out = node.without_children();
    match node.children().iter().find(|child| tag(child) == Some(SHADOW_ROOT_TAG)) {
        Some(shadow) => {
            let light: Vec<&Node> = node.children().iter().filter(|child| tag(child) != Some(SHADOW_ROOT_TAG)).collect();
            for child in shadow.children() {
                fill(child, &light, &mut out);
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

/// Adds a node of a shadow tree to `out`, with `light` the host's light
/// children. Slots at any depth of the shadow tree take their assigned light
/// children; a nested host composes its own shadow tree.
fn fill(node: &Node, light: &[&Node], out: &mut Node) {
    if tag(node).is_none() || node.children().iter().any(|child| tag(child) == Some(SHADOW_ROOT_TAG)) {
        out.add_child(compose_node(node));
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
                fill(child, light, out);
            }
        } else {
            for child in assigned {
                out.add_child(compose_node(child));
            }
        }
        return;
    }
    let mut element = node.without_children();
    for child in node.children() {
        fill(child, light, &mut element);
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
}
