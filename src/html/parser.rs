use super::tokenizer::{Token, Tokenizer};
use crate::dom::{DomTree, Node, NodeType};
use log::{debug, info};

pub struct Parser {
    tokenizer: Tokenizer,
}

impl Parser {
    pub fn new(html: String) -> Self {
        debug!(target: "html", "Creating new HTML parser");
        Self {
            tokenizer: Tokenizer::new(html),
        }
    }

    /// Whether the document will run scripts (the default): it decides
    /// how `<noscript>` parses.
    pub fn set_scripting(&mut self, scripting: bool) {
        self.tokenizer.set_scripting(scripting);
    }

    pub fn parse(&mut self) -> DomTree {
        info!(target: "html", "Starting HTML parsing");
        let mut dom = DomTree::new();
        // Build a simple DOM tree with a stack of open elements.
        //
        // We keep a document root to avoid duplicating <html> when the input contains
        // an explicit <html> element (most pages do).
        let mut stack: Vec<Node> = Vec::new();
        stack.push(Node::new(NodeType::Element {
            tag_name: String::from("#document"),
            attributes: Vec::new(),
            events: Vec::new(),
        }));

        while let Some(token) = self.tokenizer.next_token() {
            log::trace!(target: "html", "Processing token: {:?}", token);
            match token {
                Token::StartTag { name, attributes, self_closing, namespace } => {
                    log::trace!(target: "html", "Found start tag: <{}> (namespace: {:?}, self_closing: {})",
                           name, namespace, self_closing);
                    let new_node = Node::new(NodeType::Element {
                        tag_name: name.clone(),
                        attributes,
                        events: Vec::new(),
                    });

                    let is_void = is_void_element(&name) || self_closing;
                    if !is_void {
                        stack.push(new_node);
                    } else {
                        if let Some(parent) = stack.last_mut() {
                            parent.add_child(new_node);
                        }
                    }
                }
                Token::EndTag { name, namespace } => {
                    log::trace!(
                        target: "html",
                        "Found end tag: </{}> (namespace: {:?}, open elements: {})",
                        name, namespace, stack.len()
                    );

                    if is_void_element(&name) {
                        continue;
                    }
                    // `</body>` and `</html>` only end the document's
                    // content model: anything after them (often scripts)
                    // still goes into the body, which closes at the end.
                    if name.eq_ignore_ascii_case("body") || name.eq_ignore_ascii_case("html") {
                        continue;
                    }

                    // Pop and attach nodes until we close a matching start tag, or we hit the
                    // document root (basic error recovery for mismatched tags).
                    while stack.len() > 1 {
                        let Some(node) = stack.pop() else {
                            break;
                        };
                        let is_match = node_is_element_named(&node, &name);
                        if let Some(parent) = stack.last_mut() {
                            parent.add_child(node);
                        }
                        if is_match {
                            break;
                        }
                    }
                }
                Token::Text(content) => {
                    // Whitespace between inline content is a space on the
                    // page; directly under the document, html or head it
                    // means nothing.
                    let structural = stack.last().is_none_or(|parent| {
                        ["#document", "html", "head"]
                            .iter()
                            .any(|name| node_is_element_named(parent, name))
                    });
                    if !content.trim().is_empty() || !structural {
                        log::trace!(target: "html", "Found text node: {}", 
                            content.chars().take(30).collect::<String>());
                        let text_node = Node::new(NodeType::Text(content));
                        if let Some(parent) = stack.last_mut() {
                            parent.add_child(text_node);
                        }
                    }
                }
                Token::Comment(content) => {
                    log::trace!(target: "html", "Found comment: {}", 
                        content.chars().take(30).collect::<String>());
                    let comment_node = Node::new(NodeType::Comment(content));
                    if let Some(parent) = stack.last_mut() {
                        parent.add_child(comment_node);
                    }
                }
                Token::Doctype { name, public_id, system_id, force_quirks } => {
                    log::trace!(target: "html", "Found doctype: {:?} (public: {:?}, system: {:?}, quirks: {})",
                           name, public_id, system_id, force_quirks);
                    // Store doctype information - could be used for rendering mode detection
                }
                Token::CData(content) => {
                    log::trace!(target: "html", "Found CDATA section with {} characters", content.len());
                    let cdata_node = Node::new(NodeType::Text(content));
                    if let Some(parent) = stack.last_mut() {
                        parent.add_child(cdata_node);
                    }
                }
                Token::ProcessingInstruction { target, data } => {
                    log::trace!(target: "html", "Found processing instruction: <?{} {}>", target, data);
                    // Processing instructions are typically ignored in HTML rendering
                }
                Token::CharacterReference(ref_value) => {
                    log::trace!(target: "html", "Found character reference: &#{};", ref_value);
                    let text_node = Node::new(NodeType::Text(ref_value.clone()));
                    if let Some(parent) = stack.last_mut() {
                        parent.add_child(text_node);
                    }
                }
                Token::EntityReference(entity) => {
                    log::trace!(target: "html", "Found entity reference: &{};", entity);
                    // Entity references should be resolved to their character equivalents
                    let resolved = super::entities::decode_html_entities(&format!("&{entity}"));
                    let text_node = Node::new(NodeType::Text(resolved));
                    if let Some(parent) = stack.last_mut() {
                        parent.add_child(text_node);
                    }
                }
            }
        }

        // Close any still-open elements.
        while stack.len() > 1 {
            let Some(node) = stack.pop() else {
                break;
            };
            if let Some(parent) = stack.last_mut() {
                parent.add_child(node);
            }
        }

        if let Some(root) = stack.pop() {
            dom.set_root(root);
        }
        info!(target: "html", "HTML parsing complete");
        dom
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
    fn content_after_body_and_html_goes_into_the_body() {
        let dom = Parser::new("<html><head></head><body><p>a</p></body></html> <script>x()</script><div>late</div>".into()).parse();
        let root = dom.root().expect("root");
        let html = root.children().iter().find(|c| node_is_element_named(c, "html")).expect("html");
        let body = html.children().iter().find(|c| node_is_element_named(c, "body")).expect("body");
        let mut found = Vec::new();
        tags(body, &mut found);
        assert_eq!(found, ["body", "p", "script", "div"]);
    }
}
