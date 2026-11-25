use std::collections::HashMap;
use std::sync::Arc;

use super::selector::{Selector, SelectorComponent};
use super::{Declaration, Rule, StyleSheet};
use crate::dom::{Node, NodeType};

pub struct StyleEngine {
    stylesheet: StyleSheet,
}

impl StyleEngine {
    pub fn new(stylesheet: StyleSheet) -> Self {
        Self { stylesheet }
    }

    pub fn apply_styles(&self, node: &Node) -> StyledNode {
        let mut computed = HashMap::new();
        self.collect(node, &mut Vec::new(), &[], &mut computed);
        let styles = computed.get(&node.id()).cloned().unwrap_or_default();
        StyledNode {
            node: node.clone(),
            styles,
            computed: Arc::new(computed),
        }
    }

    fn collect<'a>(
        &self,
        node: &'a Node,
        ancestors: &mut Vec<&'a Node>,
        inherited: &[Declaration],
        computed: &mut HashMap<usize, Vec<Declaration>>,
    ) {
        type Rank = (bool, (u32, u32, u32), usize);
        let mut winners: HashMap<String, (Rank, Declaration)> = HashMap::new();
        let mut order = 0;
        for rule in self.stylesheet.rules() {
            let Rule::StyleRule {
                selectors,
                declarations,
            } = rule
            else {
                continue;
            };
            let specificity = selectors
                .iter()
                .filter(|s| matches_selector(node, ancestors, s))
                .map(|s| (s.specificity.0, s.specificity.1, s.specificity.2))
                .max();
            let Some(specificity) = specificity else {
                continue;
            };
            for declaration in declarations {
                order += 1;
                let rank = (declaration.important, specificity, order);
                let property = declaration.property.to_ascii_lowercase();
                if winners
                    .get(&property)
                    .is_none_or(|(previous, _)| rank >= *previous)
                {
                    winners.insert(property, (rank, declaration.clone()));
                }
            }
        }
        if let Some(inline) = node.get_attribute("style") {
            let parsed = super::parser::CssParser::new(format!("* {{{inline}}}")).parse();
            for rule in parsed.style_rules() {
                if let Rule::StyleRule { declarations, .. } = rule {
                    for declaration in declarations {
                        order += 1;
                        let rank = (declaration.important, (u32::MAX, 0, 0), order);
                        let property = declaration.property.to_ascii_lowercase();
                        if winners
                            .get(&property)
                            .is_none_or(|(previous, _)| rank >= *previous)
                        {
                            winners.insert(property, (rank, declaration.clone()));
                        }
                    }
                }
            }
        }
        let mut styles: Vec<Declaration> = inherited
            .iter()
            .filter(|d| {
                matches!(
                    d.property.as_str(),
                    "color"
                        | "font-family"
                        | "font-size"
                        | "font-weight"
                        | "line-height"
                        | "text-align"
                        | "white-space"
                        | "visibility"
                ) && !winners.contains_key(&d.property)
            })
            .cloned()
            .collect();
        // The UA default belongs to the pre element itself and overrides an
        // inherited value. Author declarations on pre still take precedence.
        if node.is_element("pre") && !winners.contains_key("white-space") {
            styles.retain(|d| d.property != "white-space");
            styles.push(Declaration {
                property: "white-space".into(), value: super::Value::Keyword("pre".into()), important: false,
            });
        }
        let mut matched: Vec<_> = winners.into_values().collect();
        matched.sort_by_key(|(rank, _)| rank.2);
        styles.extend(matched.into_iter().map(|(_, declaration)| declaration));
        computed.insert(node.id(), styles.clone());
        ancestors.push(node);
        for child in node.children() {
            self.collect(child, ancestors, &styles, computed);
        }
        ancestors.pop();
    }
}

pub(crate) fn matches_selector(node: &Node, ancestors: &[&Node], selector: &Selector) -> bool {
    matches_components(node, ancestors, &selector.components)
}

fn matches_components(node: &Node, ancestors: &[&Node], components: &[SelectorComponent]) -> bool {
    let split = components.iter().rposition(|c| {
        matches!(
            c,
            SelectorComponent::Descendant | SelectorComponent::Child | SelectorComponent::Adjacent
        )
    });
    let right = split.map_or(components, |i| &components[i + 1..]);
    if right.is_empty() || !right.iter().all(|c| matches_simple(node, c)) {
        return false;
    }
    let Some(split) = split else { return true };
    if split == 0 {
        return false;
    }
    match components[split] {
        SelectorComponent::Child => ancestors.last().is_some_and(|parent| {
            matches_components(
                parent,
                &ancestors[..ancestors.len() - 1],
                &components[..split],
            )
        }),
        SelectorComponent::Descendant => (0..ancestors.len())
            .rev()
            .any(|i| matches_components(ancestors[i], &ancestors[..i], &components[..split])),
        _ => false,
    }
}

fn matches_simple(node: &Node, component: &SelectorComponent) -> bool {
    let NodeType::Element { tag_name, .. } = node.node_type() else {
        return false;
    };
    match component {
        SelectorComponent::Type(name) => name.eq_ignore_ascii_case(tag_name),
        SelectorComponent::Id(id) => node.get_attribute("id") == Some(id.as_str()),
        SelectorComponent::Class(name) => node
            .get_attribute("class")
            .is_some_and(|value| value.split_whitespace().any(|class| class == name)),
        SelectorComponent::Universal => true,
        SelectorComponent::Attribute(name, None) => node.get_attribute(name).is_some(),
        SelectorComponent::Attribute(name, Some(value)) => {
            node.get_attribute(name).is_some_and(|actual| {
                if let Some(expected) = value.strip_prefix("~=") {
                    actual.split_whitespace().any(|word| word == expected)
                } else if let Some(expected) = value.strip_prefix("|=") {
                    actual == expected || actual.starts_with(&format!("{expected}-"))
                } else if let Some(expected) = value.strip_prefix("^=") {
                    !expected.is_empty() && actual.starts_with(expected)
                } else if let Some(expected) = value.strip_prefix("$=") {
                    !expected.is_empty() && actual.ends_with(expected)
                } else if let Some(expected) = value.strip_prefix("*=") {
                    !expected.is_empty() && actual.contains(expected)
                } else {
                    actual == value.strip_prefix('=').unwrap_or(value)
                }
            })
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::Value;

    #[test]
    fn child_styles_use_compounds_ancestors_and_cascade() {
        let dom = crate::html::parser::Parser::new("<div class='parent'><p id='chosen' class='item'>hello</p><span class='item'>world</span></div>".into()).parse();
        let sheet = crate::css::parser::CssParser::new("div { color: blue } p.item { color: red } span.item { color: black } .parent > p { color: green } #chosen { color: white } p { color: yellow !important } .missing.item { display: none }".into()).parse();
        let styled = StyleEngine::new(sheet).apply_styles(dom.root().expect("root"));
        let parent = styled.child(styled.node.children()[0].clone());
        let p = parent.child(parent.node.children()[0].clone());
        let span = parent.child(parent.node.children()[1].clone());
        assert_eq!(
            p.get_style("color").expect("color").value,
            Value::Keyword("yellow".into())
        );
        assert_eq!(
            span.get_style("color").expect("color").value,
            Value::Keyword("black".into())
        );
        assert!(p.get_style("display").is_none());
        let text = p.child(p.node.children()[0].clone());
        assert_eq!(text.get_style("color"), p.get_style("color"));
    }

    #[test]
    fn descendant_and_attribute_selectors_do_not_match_other_elements() {
        let dom = crate::html::parser::Parser::new("<section><div><a href='https://example.com'>link</a></div><a href='mailto:x'>mail</a></section>".into()).parse();
        let sheet = crate::css::parser::CssParser::new(
            "section a[href^='https:'] { color: red } section > a { color: blue }".into(),
        )
        .parse();
        let styled = StyleEngine::new(sheet).apply_styles(dom.root().expect("root"));
        let section = styled.child(styled.node.children()[0].clone());
        let div = section.child(section.node.children()[0].clone());
        let nested = div.child(div.node.children()[0].clone());
        let direct = section.child(section.node.children()[1].clone());
        assert_eq!(
            nested.get_style("color").expect("color").value,
            Value::Keyword("red".into())
        );
        assert_eq!(
            direct.get_style("color").expect("color").value,
            Value::Keyword("blue".into())
        );
    }
}

#[derive(Clone)]
pub struct StyledNode {
    pub node: Node,
    pub styles: Vec<Declaration>,
    computed: Arc<HashMap<usize, Vec<Declaration>>>,
}

impl StyledNode {
    pub fn new(node: Node) -> Self {
        Self {
            node,
            styles: Vec::new(),
            computed: Arc::new(HashMap::new()),
        }
    }
    pub fn child(&self, node: Node) -> Self {
        let styles = self.computed.get(&node.id()).cloned().unwrap_or_default();
        Self {
            node,
            styles,
            computed: Arc::clone(&self.computed),
        }
    }
    pub fn style_for(&self, node: &Node, property: &str) -> Option<&Declaration> {
        self.computed.get(&node.id())?.iter().rev().find(|d| d.property.eq_ignore_ascii_case(property))
    }
    pub fn add_declarations(&mut self, declarations: Vec<Declaration>) {
        self.styles.extend(declarations);
    }
    pub fn get_style(&self, property: &str) -> Option<&Declaration> {
        self.styles
            .iter()
            .rev()
            .find(|decl| decl.property.eq_ignore_ascii_case(property))
    }
}
