use std::collections::HashMap;
use std::sync::Arc;

use super::selector::{Selector, SelectorComponent};
use super::{Declaration, Rule, StyleSheet};
use crate::dom::{Node, NodeType};

pub struct StyleEngine {
    stylesheet: StyleSheet,
}

/// What `@media` conditions are checked against, in CSS pixels.
#[derive(Clone, Copy, Debug)]
pub struct Media {
    pub width: f32,
    pub height: f32,
}

/// Each element's own winning declarations, keyed by node ID, in cascade
/// order: a later declaration of a property beats an earlier one.
pub type Cascade = HashMap<usize, Vec<Declaration>>;

/// One selector of one style rule, ready to match.
struct Candidate<'a> {
    selector: &'a Selector,
    declarations: &'a [Declaration],
    order: usize,
}

/// Selectors bucketed by what their rightmost compound needs, so an
/// element only tries rules that can match it.
#[derive(Default)]
struct RuleIndex<'a> {
    by_id: HashMap<String, Vec<Candidate<'a>>>,
    by_class: HashMap<String, Vec<Candidate<'a>>>,
    by_tag: HashMap<String, Vec<Candidate<'a>>>,
    other: Vec<Candidate<'a>>,
}

impl<'a> RuleIndex<'a> {
    fn add(&mut self, selector: &'a Selector, declarations: &'a [Declaration], order: usize) {
        let components = &selector.components;
        let start = components
            .iter()
            .rposition(|c| matches!(c, SelectorComponent::Descendant | SelectorComponent::Child | SelectorComponent::Adjacent))
            .map_or(0, |i| i + 1);
        let right = &components[start..];
        let candidate = Candidate { selector, declarations, order };
        if let Some(id) = right.iter().find_map(|c| match c { SelectorComponent::Id(id) => Some(id), _ => None }) {
            self.by_id.entry(id.clone()).or_default().push(candidate);
        } else if let Some(class) = right.iter().find_map(|c| match c { SelectorComponent::Class(c) => Some(c), _ => None }) {
            self.by_class.entry(class.clone()).or_default().push(candidate);
        } else if let Some(tag) = right.iter().find_map(|c| match c { SelectorComponent::Type(t) => Some(t), _ => None }) {
            self.by_tag.entry(tag.to_ascii_lowercase()).or_default().push(candidate);
        } else {
            self.other.push(candidate);
        }
    }

    fn candidates(&self, node: &Node, tag: &str) -> Vec<&Candidate<'a>> {
        let mut out: Vec<&Candidate<'a>> = self.other.iter().collect();
        if let Some(list) = self.by_tag.get(tag) {
            out.extend(list);
        }
        if let Some(id) = node.get_attribute("id")
            && let Some(list) = self.by_id.get(id)
        {
            out.extend(list);
        }
        if let Some(classes) = node.get_attribute("class") {
            let mut seen: Vec<&str> = Vec::new();
            for class in classes.split_whitespace() {
                if seen.contains(&class) {
                    continue;
                }
                seen.push(class);
                if let Some(list) = self.by_class.get(class) {
                    out.extend(list);
                }
            }
        }
        out
    }
}

/// Whether a media query list such as `screen and (min-width: 600px), print`
/// holds. Unknown features never hold.
pub fn media_matches(condition: &str, media: &Media) -> bool {
    let condition = condition.trim();
    if condition.is_empty() {
        return true;
    }
    condition.split(',').any(|query| {
        let query = query.trim().to_ascii_lowercase();
        let (negated, query) = match query.strip_prefix("not ") {
            Some(rest) => (true, rest.trim().to_string()),
            None => (false, query.strip_prefix("only ").unwrap_or(&query).trim().to_string()),
        };
        let holds = query.split(" and ").all(|part| {
            let part = part.trim();
            if let Some(feature) = part.strip_prefix('(').and_then(|p| p.strip_suffix(')')) {
                media_feature(feature.trim(), media)
            } else {
                matches!(part, "all" | "screen" | "")
            }
        });
        holds != negated
    })
}

fn media_feature(feature: &str, media: &Media) -> bool {
    let px = |value: &str| -> Option<f32> {
        let value = value.trim();
        if let Some(n) = value.strip_suffix("px") {
            n.trim().parse().ok()
        } else if let Some(n) = value.strip_suffix("em") {
            n.trim().parse::<f32>().ok().map(|n| n * 16.0)
        } else {
            value.parse().ok()
        }
    };
    let Some((name, value)) = feature.split_once(':') else {
        return matches!(feature, "color" | "hover" | "pointer" | "any-hover");
    };
    let value = value.trim();
    match name.trim() {
        "min-width" => px(value).is_some_and(|v| media.width >= v),
        "max-width" => px(value).is_some_and(|v| media.width <= v),
        "min-height" => px(value).is_some_and(|v| media.height >= v),
        "max-height" => px(value).is_some_and(|v| media.height <= v),
        "orientation" => (value == "landscape") == (media.width >= media.height),
        "prefers-color-scheme" => value == "light",
        "prefers-reduced-motion" | "prefers-contrast" | "forced-colors" | "inverted-colors" => {
            value == "no-preference" || value == "none"
        }
        "hover" | "any-hover" => value == "hover",
        "pointer" | "any-pointer" => value == "fine",
        _ => false,
    }
}

fn walk_rules<'a>(rules: &mut dyn Iterator<Item = &'a Rule>, media: &Media, index: &mut RuleIndex<'a>, order: &mut usize) {
    for rule in rules {
        match rule {
            Rule::StyleRule { selectors, declarations } => {
                for selector in selectors {
                    index.add(selector, declarations, *order);
                }
                *order += declarations.len().max(1);
            }
            Rule::AtRule(super::AtRule::Media { condition, rules }) if media_matches(condition, media) => {
                walk_rules(&mut rules.iter().map(|r| r.as_ref()), media, index, order);
            }
            _ => {}
        }
    }
}

impl StyleEngine {
    pub fn new(stylesheet: StyleSheet) -> Self {
        Self { stylesheet }
    }

    /// Each element's own winning declarations (inheritance is the layout's
    /// job), with `@media` rules applied for `media`.
    pub fn cascade(&self, root: &Node, media: &Media) -> Cascade {
        let mut index = RuleIndex::default();
        let mut order = 0;
        walk_rules(&mut self.stylesheet.rules().iter(), media, &mut index, &mut order);
        let mut out = HashMap::new();
        let mut ancestors = Vec::new();
        cascade_node(root, &mut ancestors, &index, &mut out);
        out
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

type Rank = (bool, (u32, u32, u32), usize);

fn keep(declaration: &Declaration, rank: Rank, winners: &mut HashMap<String, (Rank, Declaration)>) {
    let property = declaration.property.to_ascii_lowercase();
    if winners.get(&property).is_none_or(|(previous, _)| rank >= *previous) {
        winners.insert(property, (rank, declaration.clone()));
    }
}

fn cascade_node<'a>(node: &'a Node, ancestors: &mut Vec<&'a Node>, index: &RuleIndex<'_>, out: &mut Cascade) {
    let NodeType::Element { tag_name, .. } = node.node_type() else {
        return;
    };
    let mut winners: HashMap<String, (Rank, Declaration)> = HashMap::new();
    for candidate in index.candidates(node, &tag_name.to_ascii_lowercase()) {
        if !matches_selector(node, ancestors, candidate.selector) {
            continue;
        }
        let s = &candidate.selector.specificity;
        for (offset, declaration) in candidate.declarations.iter().enumerate() {
            keep(declaration, (declaration.important, (s.0, s.1, s.2), candidate.order + offset), &mut winners);
        }
    }
    if let Some(inline) = node.get_attribute("style") {
        let parsed = super::parser::CssParser::new(format!("* {{{inline}}}")).parse();
        let mut order = usize::MAX / 2;
        for rule in parsed.style_rules() {
            if let Rule::StyleRule { declarations, .. } = rule {
                for declaration in declarations {
                    order += 1;
                    keep(declaration, (declaration.important, (u32::MAX, 0, 0), order), &mut winners);
                }
            }
        }
    }
    let mut own: Vec<(Rank, Declaration)> = winners.into_values().collect();
    own.sort_by_key(|(rank, _)| *rank);
    out.insert(node.id(), own.into_iter().map(|(_, d)| d).collect());
    ancestors.push(node);
    for child in node.children() {
        cascade_node(child, ancestors, index, out);
    }
    ancestors.pop();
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
    let simple = |c: &SelectorComponent| match c {
        SelectorComponent::PseudoClass(p) if p.eq_ignore_ascii_case("root") => {
            node.is_element("html") && ancestors.iter().all(|a| a.is_element("#document"))
        }
        _ => matches_simple(node, c),
    };
    if right.is_empty() || !right.iter().all(simple) {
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
        SelectorComponent::PseudoClass(p) if p.eq_ignore_ascii_case("link") || p.eq_ignore_ascii_case("any-link") => {
            tag_name.eq_ignore_ascii_case("a") && node.get_attribute("href").is_some()
        }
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
