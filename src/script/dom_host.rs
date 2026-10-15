//! Initial live document methods. Wrappers point at IDs in the retained tree;
//! the tree is never copied into JS objects. Navigation drops the whole registry.

use crate::dom::{Attribute, Node, NodeType};
use liora::{
    realm::Realm,
    runtime::{Heap, Value},
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

const GET_BY_ID: u32 = 0;
const GET_ATTRIBUTE: u32 = 1;
const HAS_ATTRIBUTE: u32 = 2;
const SET_ATTRIBUTE: u32 = 3;
const REMOVE_ATTRIBUTE: u32 = 4;
const INSERT_TEXT: u32 = 5;

pub(super) struct DocumentHost {
    root: Rc<RefCell<Node>>,
    document: usize,
    wrappers: RefCell<HashMap<usize, usize>>,
    nodes: RefCell<HashMap<usize, usize>>,
    methods: Vec<(&'static str, Value)>,
}

impl DocumentHost {
    pub(super) fn install(realm: &mut Realm, root: Rc<RefCell<Node>>) -> Self {
        let heap = realm.heap_mut();
        let document = heap.alloc_object();
        let lookup = heap.alloc_host_function(GET_BY_ID, "getElementById", 1);
        heap.set_prop(document, "getElementById", lookup);
        let methods = [
            (GET_ATTRIBUTE, "getAttribute", 1),
            (HAS_ATTRIBUTE, "hasAttribute", 1),
            (SET_ATTRIBUTE, "setAttribute", 2),
            (REMOVE_ATTRIBUTE, "removeAttribute", 1),
            (INSERT_TEXT, "insertAdjacentText", 2),
        ]
        .into_iter()
        .map(|(binding, name, length)| (name, heap.alloc_host_function(binding, name, length)))
        .collect();
        realm.set_global("document", Value::Object(document));
        Self {
            root,
            document,
            methods,
            wrappers: RefCell::new(HashMap::new()),
            nodes: RefCell::new(HashMap::new()),
        }
    }

    fn wrapper(&self, id: usize, heap: &mut Heap) -> Value {
        if let Some(object) = self.wrappers.borrow().get(&id) {
            return Value::Object(*object);
        }
        let object = heap.alloc_object();
        for (name, method) in &self.methods {
            heap.set_prop(object, name, method.clone());
        }
        self.wrappers.borrow_mut().insert(id, object);
        self.nodes.borrow_mut().insert(object, id);
        Value::Object(object)
    }

    pub(super) fn call(
        &self,
        binding: u32,
        this: &Value,
        args: &[Value],
        heap: &mut Heap,
    ) -> Result<Value, Value> {
        let Value::Object(object) = this else {
            return Err(type_error("Illegal invocation"));
        };
        if binding == GET_BY_ID {
            if *object != self.document {
                return Err(type_error("Illegal invocation"));
            }
            let id = string_argument(args, 0)?;
            // An empty id attribute does not give an element an ID.
            let node = if id.is_empty() {
                None
            } else {
                find_id(&self.root.borrow(), &id).map(Node::id)
            };
            return Ok(node.map(|id| self.wrapper(id, heap)).unwrap_or(Value::Null));
        }
        let id = self
            .nodes
            .borrow()
            .get(object)
            .copied()
            .ok_or_else(|| type_error("Illegal invocation"))?;
        let name = string_argument(args, 0)?;
        if binding == INSERT_TEXT {
            let text = string_argument(args, 1)?;
            let position = name.to_ascii_lowercase();
            if !matches!(
                position.as_str(),
                "beforebegin" | "afterbegin" | "beforeend" | "afterend"
            ) {
                return Err(dom_exception(
                    heap,
                    "SyntaxError",
                    "Invalid insertion position",
                    12,
                ));
            }
            if self.root.borrow().id() == id
                && matches!(position.as_str(), "beforebegin" | "afterend")
            {
                return Err(dom_exception(
                    heap,
                    "HierarchyRequestError",
                    "A document cannot contain text children",
                    3,
                ));
            }
            insert_text(&mut self.root.borrow_mut(), id, &position, &text);
            return Ok(Value::Undefined);
        }
        let name = name.to_ascii_lowercase();
        let mut root = self.root.borrow_mut();
        let node = find_node(&mut root, id)
            .ok_or_else(|| type_error("Element no longer belongs to this document"))?;
        let NodeType::Element { attributes, .. } = node.node_type_mut() else {
            return Err(type_error("Illegal invocation"));
        };
        match binding {
            GET_ATTRIBUTE => Ok(attributes
                .iter()
                .find(|a| a.name == name)
                .map(|a| Value::String(a.value.clone()))
                .unwrap_or(Value::Null)),
            HAS_ATTRIBUTE => Ok(Value::Bool(attributes.iter().any(|a| a.name == name))),
            SET_ATTRIBUTE => {
                let value = string_argument(args, 1)?;
                if name.is_empty()
                    || name.chars().any(|c| {
                        matches!(
                            c,
                            '\t' | '\n' | '\x0c' | '\r' | ' ' | '\0' | '/' | '=' | '>'
                        )
                    })
                {
                    return Err(dom_exception(
                        heap,
                        "InvalidCharacterError",
                        "Invalid attribute name",
                        5,
                    ));
                }
                if let Some(attribute) = attributes.iter_mut().find(|a| a.name == name) {
                    attribute.value = value;
                } else {
                    attributes.push(Attribute { name, value });
                }
                Ok(Value::Undefined)
            }
            REMOVE_ATTRIBUTE => {
                attributes.retain(|a| a.name != name);
                Ok(Value::Undefined)
            }
            _ => Err(type_error("Unknown document binding")),
        }
    }
}

fn type_error(message: &str) -> Value {
    Value::String(format!("TypeError: {message}"))
}

fn dom_exception(heap: &mut Heap, name: &str, message: &str, code: i32) -> Value {
    // DOMException's constructor/prototype is not implemented yet.
    let object = heap.alloc_object();
    heap.set_prop(object, "name", Value::String(name.into()));
    heap.set_prop(object, "message", Value::String(message.into()));
    heap.set_prop(object, "code", Value::Int(code));
    Value::Object(object)
}

fn string_argument(args: &[Value], index: usize) -> Result<String, Value> {
    let value = args
        .get(index)
        .ok_or_else(|| type_error("Missing required argument"))?;
    match value {
        Value::Undefined
        | Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Number(_)
        | Value::BigInt(_)
        | Value::String(_) => Ok(value.to_string()),
        // Full ToPrimitive must invoke JS and is intentionally still unsupported.
        _ => Err(type_error(
            "DOM string conversion requires a primitive value",
        )),
    }
}

fn find_id<'a>(node: &'a Node, id: &str) -> Option<&'a Node> {
    if node.get_attribute("id") == Some(id) {
        return Some(node);
    }
    node.children().iter().find_map(|child| find_id(child, id))
}

fn find_node(node: &mut Node, id: usize) -> Option<&mut Node> {
    if node.id() == id {
        return Some(node);
    }
    node.children_mut()
        .iter_mut()
        .find_map(|child| find_node(child, id))
}

fn insert_text(node: &mut Node, id: usize, position: &str, text: &str) -> bool {
    if node.id() == id {
        match position {
            "afterbegin" => node
                .children_mut()
                .insert(0, Node::new(NodeType::Text(text.to_string()))),
            "beforeend" => node.add_child(Node::new(NodeType::Text(text.to_string()))),
            _ => (), // No parent: inserting alongside the tree root has no effect.
        }
        return true;
    }
    if matches!(position, "beforebegin" | "afterend") {
        if let Some(index) = node.children().iter().position(|child| child.id() == id) {
            let offset = usize::from(position == "afterend");
            node.children_mut()
                .insert(index + offset, Node::new(NodeType::Text(text.to_string())));
            return true;
        }
    }
    for child in node.children_mut() {
        if insert_text(child, id, position, text) {
            return true;
        }
    }
    false
}
