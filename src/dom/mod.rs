use log::{debug, info, warn};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

static NODE_ID_COUNTER: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// Shared by the copies layout makes of the tree.
    body: Arc<Body>,
    children: Vec<Node>,
    id: usize, // Unique ID for each node
}

/// What a node is, with its hashes once they were asked for (0 before that).
struct Body {
    kind: NodeType,
    hash: AtomicU64,
    unstyled: AtomicU64,
}

impl Body {
    fn new(kind: NodeType) -> Arc<Self> {
        Arc::new(Self { kind, hash: AtomicU64::new(0), unstyled: AtomicU64::new(0) })
    }
}

impl Clone for Body {
    /// Copied to be changed, so without the hashes.
    fn clone(&self) -> Self {
        Self { kind: self.kind.clone(), hash: AtomicU64::new(0), unstyled: AtomicU64::new(0) }
    }
}

impl std::fmt::Debug for Body {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.kind.fmt(f)
    }
}

impl PartialEq for Body {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum NodeType {
    Element {
        tag_name: String,
        attributes: Vec<Attribute>,
        events: Vec<EventHandler>,
    },
    Text(String),
    Comment(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attribute {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EventHandler {
    pub event_type: String,
    pub handler: String,
}

pub struct DomTree {
    root: Option<Node>,
}

impl Node {
    pub fn new(node_type: NodeType) -> Self {
        let id = NODE_ID_COUNTER.fetch_add(1, Ordering::SeqCst);
        log::trace!(target: "dom", "Creating new node (id: {}): {:?}", id, node_type);
        Self {
            body: Body::new(node_type),
            children: Vec::new(),
            id,
        }
    }

    /// A node a layout makes, under an id of its own choosing.
    pub(crate) fn with_id(node_type: NodeType, id: usize) -> Self {
        Self { body: Body::new(node_type), children: Vec::new(), id }
    }

    pub fn add_child(&mut self, child: Node) {
        match &self.body.kind {
            NodeType::Element { tag_name, .. } => {
                log::trace!(target: "dom", "Adding child to <{}>: {:?}", tag_name, child.body.kind);
                log::trace!(target: "dom", "Current children count: {}", self.children.len());
            }
            NodeType::Text(text) => {
                let preview = &text[..text.len().min(20)];
                log::trace!(target: "dom", "Adding child to text node '{}': {:?}", preview, child.body.kind);
            }
            NodeType::Comment(comment) => {
                let preview = &comment[..comment.len().min(20)];
                log::trace!(target: "dom", "Adding child to comment '{}': {:?}", preview, child.body.kind);
            }
        }
        self.children.push(child);
        log::trace!(target: "dom", "New children count: {}", self.children.len());
    }

    pub fn node_type(&self) -> &NodeType {
        &self.body.kind
    }

    pub(crate) fn node_type_mut(&mut self) -> &mut NodeType {
        let body = Arc::make_mut(&mut self.body);
        *body.hash.get_mut() = 0;
        *body.unstyled.get_mut() = 0;
        &mut body.kind
    }

    /// A hash of the tag and attributes, or of the text.
    pub(crate) fn content_hash(&self) -> u64 {
        self.remembered(&self.body.hash, true)
    }

    /// [`Node::content_hash`] without the `style` attribute.
    pub(crate) fn unstyled_hash(&self) -> u64 {
        self.remembered(&self.body.unstyled, false)
    }

    fn remembered(&self, place: &AtomicU64, styled: bool) -> u64 {
        use std::hash::{Hash, Hasher};
        let known = place.load(Ordering::Relaxed);
        if known != 0 {
            return known;
        }
        let mut hasher = std::hash::DefaultHasher::new();
        std::mem::discriminant(&self.body.kind).hash(&mut hasher);
        match &self.body.kind {
            NodeType::Element { tag_name, attributes, .. } => {
                tag_name.hash(&mut hasher);
                for attribute in attributes.iter().filter(|a| styled || a.name != "style") {
                    (&attribute.name, &attribute.value).hash(&mut hasher);
                }
            }
            NodeType::Text(text) | NodeType::Comment(text) => text.hash(&mut hasher),
        }
        let hash = hasher.finish().max(1);
        place.store(hash, Ordering::Relaxed);
        hash
    }

    /// Appends the text of this node and its descendants.
    pub fn collect_text(&self, out: &mut String) {
        match &self.body.kind {
            NodeType::Text(text) => out.push_str(text),
            NodeType::Element { .. } => {
                for child in &self.children {
                    child.collect_text(out);
                }
            }
            NodeType::Comment(_) => {}
        }
    }

    pub fn children(&self) -> &[Node] {
        &self.children
    }

    pub fn id(&self) -> usize {
        self.id
    }
    
    /// This node, same id, without its children.
    pub fn without_children(&self) -> Self {
        Self { body: Arc::clone(&self.body), children: Vec::new(), id: self.id }
    }

    pub fn children_mut(&mut self) -> &mut Vec<Node> {
        &mut self.children
    }
    
    pub fn clear_children(&mut self) {
        self.children.clear();
    }
    
    pub fn set_text_content(&mut self, text: &str) {
        // Clear children and add a single text node
        self.children.clear();
        self.children.push(Node::new(NodeType::Text(text.to_string())));
    }
    
    pub fn set_inner_html(&mut self, html: &str) {
        self.children = crate::html::parser::Parser::parse_fragment_in(html.to_string(), self.tag_name().unwrap_or("div"), false);
    }
    
    // Find and modify a child element by ID
    // Returns true if the element was found and modified
    pub fn find_and_modify_child_by_id(&mut self, id: &str) -> Option<&mut Node> {
        // Check if this node has the ID
        if let Some(node_id) = self.get_attribute("id") {
            if node_id == id {
                return Some(self);
            }
        }
        
        // Search children
        for child in &mut self.children {
            if let Some(found) = child.find_and_modify_child_by_id(id) {
                return Some(found);
            }
        }
        
        None
    }

    pub fn get_attribute(&self, name: &str) -> Option<&str> {
        match &self.body.kind {
            NodeType::Element { attributes, .. } => {
                let attr = attributes
                    .iter()
                    .find(|attr| attr.name == name)
                    .map(|attr| attr.value.as_str());
                log::trace!(target: "dom", "Getting attribute '{}': {:?}", name, attr);
                attr
            }
            _ => None,
        }
    }

    /// The element's tag name, as parsed.
    pub fn tag_name(&self) -> Option<&str> {
        match &self.body.kind {
            NodeType::Element { tag_name, .. } => Some(tag_name),
            _ => None,
        }
    }

    /// Sets an element's attribute, adding it when missing.
    pub fn set_attribute(&mut self, name: &str, value: &str) {
        if let NodeType::Element { attributes, .. } = self.node_type_mut() {
            match attributes.iter_mut().find(|attr| attr.name == name) {
                Some(attr) => attr.value = value.to_string(),
                None => attributes.push(Attribute { name: name.to_string(), value: value.to_string() }),
            }
        }
    }

    pub fn remove_attribute(&mut self, name: &str) {
        if let NodeType::Element { attributes, .. } = self.node_type_mut() {
            attributes.retain(|attr| attr.name != name);
        }
    }

    pub fn is_element(&self, tag_name: &str) -> bool {
        match &self.body.kind {
            NodeType::Element { tag_name: t, .. } => {
                let is_match = t == tag_name;
                log::trace!(target: "dom", "Checking if node is <{}>: {}", tag_name, is_match);
                is_match
            }
            _ => false,
        }
    }


    pub fn debug_print(&self, depth: usize) {
        let indent = "  ".repeat(depth);
        match &self.body.kind {
            NodeType::Element {
                tag_name,
                attributes,
                ..
            } => {
                let attrs: Vec<String> = attributes
                    .iter()
                    .map(|attr| format!("{}=\"{}\"", attr.name, attr.value))
                    .collect();
                let attrs_str = if attrs.is_empty() {
                    String::new()
                } else {
                    format!(" {}", attrs.join(" "))
                };
                log::trace!(target: "dom", "{}Element: <{}{}>", indent, tag_name, attrs_str);
                log::trace!(target: "dom", "{}Children count: {}", indent, self.children.len());
            }
            NodeType::Text(text) => {
                if !text.trim().is_empty() {
                    log::trace!(target: "dom", "{}Text: {}", indent, text.trim());
                }
            }
            NodeType::Comment(comment) => {
                log::trace!(target: "dom", "{}Comment: {}", indent, comment);
            }
        }

        for child in &self.children {
            child.debug_print(depth + 1);
        }

        if let NodeType::Element { tag_name, .. } = &self.body.kind {
            log::trace!(target: "dom", "{}</{}> (end)", indent, tag_name);
        }
    }

    pub fn add_event_listener(&mut self, event_type: &str, handler: &str) {
        if let NodeType::Element { events, .. } = self.node_type_mut() {
            events.push(EventHandler {
                event_type: event_type.to_string(),
                handler: handler.to_string(),
            });
            log::trace!(target: "dom", "Added event listener for {}", event_type);
        }
    }

    pub fn trigger_event(&self, event_type: &str) -> Option<&str> {
        if let NodeType::Element { events, .. } = &self.body.kind {
            events
                .iter()
                .find(|e| e.event_type == event_type)
                .map(|e| e.handler.as_str())
        } else {
            None
        }
    }
}

impl DomTree {
    pub fn new() -> Self {
        info!(target: "dom", "Creating new DOM tree");
        Self { root: None }
    }

    pub fn set_root(&mut self, node: Node) {
        info!(target: "dom", "Setting root node: {:?}", node.body.kind);
        log::trace!(target: "dom", "Root node children count: {}", node.children.len());
        self.root = Some(node);
    }

    pub fn root(&self) -> Option<&Node> {
        if self.root.is_none() {
            warn!(target: "dom", "Attempted to access root node, but it's None");
        }
        self.root.as_ref()
    }

    pub fn root_mut(&mut self) -> Option<&mut Node> {
        if self.root.is_none() {
            warn!(target: "dom", "Attempted to access mutable root node, but it's None");
        }
        self.root.as_mut()
    }

    pub fn debug_print(&self) {
        info!(target: "dom", "=== DOM Tree Structure ===");
        if let Some(root) = &self.root {
            root.debug_print(0);
        } else {
            warn!(target: "dom", "Empty tree (no root node)");
        }
        info!(target: "dom", "=== End DOM Tree ===");
    }
}

/// The attributes SVG writes with capitals.
const CASED_ATTRIBUTES: &[&str] = &[
    "attributeName", "attributeType", "baseFrequency", "baseProfile", "calcMode", "clipPathUnits", "diffuseConstant",
    "edgeMode", "filterUnits", "glyphRef", "gradientTransform", "gradientUnits", "kernelMatrix", "kernelUnitLength",
    "keyPoints", "keySplines", "keyTimes", "lengthAdjust", "limitingConeAngle", "markerHeight", "markerUnits",
    "markerWidth", "maskContentUnits", "maskUnits", "numOctaves", "pathLength", "patternContentUnits", "patternTransform",
    "patternUnits", "pointsAtX", "pointsAtY", "pointsAtZ", "preserveAlpha", "preserveAspectRatio", "primitiveUnits",
    "refX", "refY", "repeatCount", "repeatDur", "requiredExtensions", "requiredFeatures", "specularConstant",
    "specularExponent", "spreadMethod", "startOffset", "stdDeviation", "stitchTiles", "surfaceScale", "systemLanguage",
    "tableValues", "targetX", "targetY", "textLength", "viewBox", "viewTarget", "xChannelSelector", "yChannelSelector",
    "zoomAndPan",
];

/// An attribute's name as elements keep it: in lower case, but for the SVG ones with capitals.
pub fn attribute_name(name: &str) -> std::borrow::Cow<'_, str> {
    if let Some(cased) = CASED_ATTRIBUTES.iter().find(|cased| cased.eq_ignore_ascii_case(name)) {
        return (*cased).into();
    }
    if name.bytes().any(|b| b.is_ascii_uppercase()) { name.to_ascii_lowercase().into() } else { name.into() }
}
