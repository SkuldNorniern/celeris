//! Matched rules kept from one cascade to the next.
//!
//! Which rules match an element depends on itself, its ancestors, the siblings before each of
//! them, and little else. A mark is a hash of all that: an element whose mark is the one it had
//! keeps its rules. Selectors that look anywhere else (`:has()`, the form states and such) are
//! told apart when the rules are sorted, and elements they are tried on are matched each time.

use std::hash::{DefaultHasher, Hash, Hasher};

use super::*;

/// What an element had in the last cascade.
pub(super) struct Known {
    mark: u64,
    own: Option<Arc<Vec<Declaration>>>,
    boxes: Option<Box<[Option<Arc<Vec<Declaration>>>; 3]>>,
}

pub(super) type KnownRules = HashMap<usize, Known>;

/// The mark of an element whose subtree is always matched anew.
const ANEW: u64 = 0;

const BOXES: [Pseudo; 3] = [Pseudo::Before, Pseudo::After, Pseudo::Marker];

/// The pseudo-classes that ask about more than an element, its ancestors and the siblings before them.
const ELSEWHERE: [&str; 15] = [
    "has(", "valid", "invalid", "indeterminate", "in-range", "out-of-range", "state(", "disabled", "enabled", "read-", "last-of-type", "only-of-type", "nth-last", "default",
    "placeholder-shown",
];

/// Whether one of them is in a selector, alone or in an argument.
pub(super) fn looks_elsewhere(components: &[SelectorComponent]) -> bool {
    components.iter().any(|component| {
        let SelectorComponent::PseudoClass(name) = component else { return false };
        let name = name.to_ascii_lowercase();
        ELSEWHERE.iter().any(|asks| name.starts_with(asks) || name.match_indices(asks).any(|(at, _)| name[..at].ends_with(':')))
    })
}

/// Whether a selector reads the `style` attribute.
pub(super) fn reads_style(components: &[SelectorComponent]) -> bool {
    components.iter().any(|component| match component {
        SelectorComponent::Attribute(name, _) => name.eq_ignore_ascii_case("style"),
        SelectorComponent::PseudoClass(name) => name.to_ascii_lowercase().contains("[style"),
        _ => false,
    })
}

pub(super) struct Marking<'a> {
    pub known: &'a KnownRules,
    pub actions: &'a [UserAction],
    pub interaction: &'a Interaction,
    /// Some rule reads the `style` attribute.
    pub style_read: bool,
    /// The marks of the elements in document order.
    pub marks: Vec<u64>,
    pub misses: usize,
}

impl Marking<'_> {
    /// What the rules can ask of the element alone, its `style` attribute aside.
    pub fn own(&self, node: &Node, last: bool) -> u64 {
        let mut hasher = DefaultHasher::new();
        if self.style_read { node.content_hash() } else { node.unstyled_hash() }.hash(&mut hasher);
        let empty = !node.children().iter().any(|child| match child.node_type() {
            NodeType::Text(text) => !text.is_empty(),
            NodeType::Comment(_) => false,
            NodeType::Element { .. } => !child.is_element(SHADOW_ROOT_TAG),
        });
        (last, empty).hash(&mut hasher);
        if !self.actions.is_empty() {
            let (id, state) = (node.id(), self.interaction);
            let (hover, active) = (state.hover.contains(&id), state.active.contains(&id));
            let focus = state.focus == Some(id) || state.focus_chain.contains(&id);
            let followed = |action: &UserAction| (action.hover && hover || action.active && active || action.focus && focus) && action.parts.iter().all(|part| matches_simple(node, part));
            if (hover || active || focus) && self.actions.iter().any(followed) {
                (hover, active, state.focus == Some(id), state.focus_visible).hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    /// Marks `node` and all below it. `above` stands for its ancestors and the siblings before it.
    pub fn mark(&mut self, node: &Node, above: u64, own: u64) {
        // What a slot took is matched where the page put it, beside others than here.
        if node.get_attribute(SLOTTED_ATTR).is_some() {
            self.marks.push(ANEW);
            self.misses += 1;
            return;
        }
        let mut hasher = DefaultHasher::new();
        (above, own).hash(&mut hasher);
        let chain = hasher.finish();
        node.content_hash().hash(&mut hasher);
        let mark = hasher.finish().max(1);
        self.misses += usize::from(self.known.get(&node.id()).is_none_or(|known| known.mark != mark));
        self.marks.push(mark);
        let is_element = |child: &&Node| matches!(child.node_type(), NodeType::Element { .. });
        let last = node.children().iter().rfind(|child| is_element(child) && !child.is_element(SHADOW_ROOT_TAG)).map(Node::id);
        let mut before = chain;
        for child in node.children().iter().filter(is_element) {
            let own = self.own(child, last == Some(child.id()));
            crate::stack::grow(|| self.mark(child, before, own));
            if !child.is_element(SHADOW_ROOT_TAG) {
                let mut hasher = DefaultHasher::new();
                (before, own).hash(&mut hasher);
                before = hasher.finish();
            }
        }
    }
}

impl Known {
    fn of(id: usize, mark: u64, out: &Cascade) -> Self {
        let boxes = BOXES.map(|pseudo| out.get(&pseudo_key(id, pseudo)).cloned());
        Self { mark, own: out.get(&id).cloned(), boxes: boxes.iter().any(Option::is_some).then(|| Box::new(boxes)) }
    }

    fn give(&self, id: usize, out: &mut Cascade) {
        if let Some(own) = &self.own {
            out.insert(id, Arc::clone(own));
        }
        for (pseudo, list) in BOXES.into_iter().zip(self.boxes.iter().flat_map(|boxes| boxes.iter())) {
            if let Some(list) = list {
                out.insert(pseudo_key(id, pseudo), Arc::clone(list));
            }
        }
    }
}

/// The cascade of `node` and all below it, matching only the elements whose mark is another.
pub(super) fn cascade_again<'a>(node: &'a Node, ancestors: &mut Vec<&'a Node>, marks: &mut std::slice::Iter<'_, u64>, known: &mut KnownRules, matching: &Matching<'_>, made: &mut Made, out: &mut Cascade) {
    let mark = marks.next().copied().unwrap_or(ANEW);
    if mark == ANEW {
        cascade_node(node, ancestors, &Names::of(ancestors), matching, made, out);
        return;
    }
    let id = node.id();
    match known.get(&id) {
        Some(known) if known.mark == mark => known.give(id, out),
        _ => {
            let loose = made.loose.len();
            cascade_element(node, ancestors, ancestors, &Names::of(ancestors), matching, made, out);
            if made.loose.len() == loose {
                known.insert(id, Known::of(id, mark, out));
            } else {
                known.remove(&id);
            }
        }
    }
    ancestors.push(node);
    for child in node.children().iter().filter(|child| matches!(child.node_type(), NodeType::Element { .. })) {
        crate::stack::grow(|| cascade_again(child, ancestors, marks, known, matching, made, out));
    }
    ancestors.pop();
}

/// Keeps what a whole cascade found.
pub(super) fn keep_all(node: &Node, marks: &mut std::slice::Iter<'_, u64>, loose: &std::collections::HashSet<usize>, known: &mut KnownRules, out: &Cascade) {
    let mark = marks.next().copied().unwrap_or(ANEW);
    if mark == ANEW {
        return;
    }
    if !loose.contains(&node.id()) {
        known.insert(node.id(), Known::of(node.id(), mark, out));
    }
    for child in node.children().iter().filter(|child| matches!(child.node_type(), NodeType::Element { .. })) {
        crate::stack::grow(|| keep_all(child, marks, loose, known, out));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_kept_follow_every_change_that_matters() {
        let html = "<html><body><ul id=l><li class=a>1</li><li>2</li><li id=n>3<b></b></li></ul><form><input required><button>x</button></form><p id=p>t</p><i></i></body></html>";
        let css = ".a ~ li b { color: red } li:last-child { top: 1px } li:first-child + li { left: 1px } #p:has(+ i:empty) { color: red } :empty { right: 1px } \
                   form:invalid button { color: red } #l:hover li { color: blue } [style*=red] i { top: 2px } li:nth-child(2)::before { content: 'x' } i:only-child { top: 3px }";
        let engine = StyleEngine::new(crate::css::parser::CssParser::new(css.into()).parse());
        let media = Media { width: 800.0, height: 600.0, dark: false };
        let dom = crate::html::parser::Parser::new(html.into()).parse();
        let mut root = dom.root().expect("root").clone();
        // Each cascade is compared with one made anew, as all are in tests.
        engine.cascade(&root, &media);
        let count = |engine: &StyleEngine| engine.known.borrow().len();
        assert!(count(&engine) > 6);
        fn list(root: &mut Node) -> &mut Node {
            &mut root.children_mut()[0].children_mut()[1].children_mut()[0]
        }
        let set = |node: &mut Node, name: &str, value: &str| {
            if let NodeType::Element { attributes, .. } = node.node_type_mut() {
                attributes.retain(|a| a.name != name);
                attributes.push(crate::dom::Attribute { name: name.into(), value: value.into() });
            }
        };
        let steps: [&dyn Fn(&mut Node); 7] = [
            &|root| set(&mut list(root).children_mut()[0], "class", "b"),
            &|root| list(root).children_mut().swap(0, 2),
            &|root| drop(list(root).children_mut().pop()),
            &|root| set(&mut list(root).children_mut()[0], "style", "color: red"),
            &|root| set(&mut root.children_mut()[0].children_mut()[1].children_mut()[1].children_mut()[0], "value", "typed"),
            &|root| drop(root.children_mut()[0].children_mut()[1].children_mut().pop()),
            &|root| drop(root.children_mut()[0].children_mut()[1].children_mut().remove(1)),
        ];
        for step in steps {
            step(&mut root);
            engine.cascade(&root, &media);
        }
        let id = list(&mut root).id();
        set_interaction(Interaction { hover: vec![id], ..Default::default() });
        let cascade = engine.cascade(&root, &media);
        set_interaction(Interaction::default());
        let li = list(&mut root).children()[1].id();
        assert!(cascade[&li].iter().any(|d| d.property == "color" && d.value.css_text() == "blue"));
        assert_ne!(engine.cascade(&root, &media).get(&li), cascade.get(&li));
        assert!(count(&engine) <= element_count(&root, 100), "gone elements are let go");
    }
}
