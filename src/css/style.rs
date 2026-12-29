mod known;

use std::collections::HashMap;
use std::sync::Arc;

use super::selector::{Selector, SelectorComponent};
use super::container::{ContainerBox, ContainerCondition, holds as container_query_holds};
use super::{Declaration, Rule, StyleSheet};
use crate::rendering::animation::Keyframes;
use crate::dom::{Node, NodeType};
use crate::rendering::shadow::{HOST_ATTR, SHADOW_ROOT_TAG, SLOTTED_ATTR};

pub struct StyleEngine {
    stylesheet: StyleSheet,
    /// The compounds that follow the pointer, a press or focus, found on first use.
    user_action: std::cell::OnceCell<Vec<UserAction>>,
    /// The rules by what they can match, for the media last styled for.
    index: std::cell::RefCell<Option<(Media, std::rc::Rc<RuleIndex>)>>,
    /// The style lists made with that index, so an element whose rules stay the same keeps its list.
    lists: std::cell::RefCell<Shared>,
    /// What each element matched last, by that index.
    known: std::cell::RefCell<known::KnownRules>,
}

/// What `@media` conditions are checked against, in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Media {
    pub width: f32,
    pub height: f32,
    /// The colour scheme the page prefers is dark.
    pub dark: bool,
}

/// Each element's own winning declarations, keyed by node ID, in cascade
/// order: a later declaration of a property beats an earlier one.
pub type Cascade = HashMap<usize, Arc<Vec<Declaration>>>;

/// Which generated box a cascade entry styles.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pseudo {
    Before,
    After,
    /// The bullet or number of a list item.
    Marker,
}

const PSEUDO_FLAG: usize = 1 << (usize::BITS - 1);
const AFTER_FLAG: usize = 1 << (usize::BITS - 2);
const MARKER_FLAG: usize = 1 << (usize::BITS - 3);

/// The cascade key of an element's `::before`, `::after` or `::marker` declarations.
pub fn pseudo_key(id: usize, pseudo: Pseudo) -> usize {
    id | match pseudo {
        Pseudo::Before => PSEUDO_FLAG,
        Pseudo::After => PSEUDO_FLAG | AFTER_FLAG,
        Pseudo::Marker => MARKER_FLAG,
    }
}

const TEXT_FLAG: usize = 1 << (usize::BITS - 4);

/// The id of the text in the generated box with the cascade key `key`.
pub fn generated_text_id(key: usize) -> usize {
    key | TEXT_FLAG
}

/// The element a generated box belongs to; any other id is its own.
pub fn host_of(id: usize) -> usize {
    id & !(PSEUDO_FLAG | AFTER_FLAG | MARKER_FLAG | TEXT_FLAG)
}

/// Whether a cascade key belongs to a generated box.
pub fn is_pseudo_key(key: usize) -> bool {
    key & PSEUDO_FLAG != 0
}

/// The generated box a selector styles, if its last compound names
/// `::before`/`::after` (or the legacy `:before`/`:after`), and the selector
/// without that part, which must match the element.
fn pseudo_target(selector: &Selector) -> Option<(Pseudo, Vec<SelectorComponent>)> {
    let components = &selector.components;
    let start = components
        .iter()
        .rposition(|c| matches!(c, SelectorComponent::Descendant | SelectorComponent::Child | SelectorComponent::Adjacent | SelectorComponent::Sibling))
        .map_or(0, |i| i + 1);
    let position = components[start..].iter().position(|c| match c {
        SelectorComponent::PseudoElement(name) | SelectorComponent::PseudoClass(name) => {
            ["before", "after", "marker"].iter().any(|known| name.eq_ignore_ascii_case(known))
        }
        _ => false,
    })? + start;
    let pseudo = match &components[position] {
        SelectorComponent::PseudoElement(name) | SelectorComponent::PseudoClass(name) if name.eq_ignore_ascii_case("after") => Pseudo::After,
        SelectorComponent::PseudoElement(name) | SelectorComponent::PseudoClass(name) if name.eq_ignore_ascii_case("marker") => Pseudo::Marker,
        _ => Pseudo::Before,
    };
    let mut rest = components.clone();
    rest.remove(position);
    Some((pseudo, rest))
}

/// One selector of one style rule, ready to match. The rule itself is named by its place in the
/// sheet, so the index can be kept from one layout to the next.
struct Candidate {
    /// The style rule, counted over the whole sheet, or a registered property (see `EXTRA`).
    rule: u32,
    /// Which of the rule's selectors.
    selector: u32,
    order: usize,
    /// The cascade layer, by position in layer order; `None` is unlayered.
    layer: Option<u32>,
    /// For a `::before` or `::after` rule: the pseudo and the compound it applies to. Worked out
    /// once here, not for every element the rule is tried on.
    pseudo: Option<(Pseudo, Vec<SelectorComponent>)>,
    /// The `@container` conditions the rule sits under, outermost first; `None` outside any.
    containers: Option<Arc<Vec<ContainerCondition>>>,
    /// The bits of the names its ancestors must carry (see `Names`).
    needs: Vec<u16>,
    /// Whether it asks about more than the element, its ancestors and the siblings before them.
    elsewhere: bool,
}

/// Which ids, classes and tags an element's ancestors carry, as a bit for each name's hash: a rule
/// that needs a name with no bit set cannot match. Two names can share a bit, so a set bit says
/// nothing.
#[derive(Clone, Copy)]
struct Names([u64; 32]);

impl Names {
    fn bit(kind: u8, name: &str) -> u16 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64 ^ u64::from(kind);
        for byte in name.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
        ((hash >> 32) ^ hash) as u16 & 2047
    }

    fn of(ancestors: &[&Node]) -> Self {
        ancestors.iter().fold(Self([0; 32]), |names, node| names.and(node))
    }

    /// These names and those of `node`.
    fn and(&self, node: &Node) -> Self {
        let mut names = *self;
        let mut set = |bit: u16| names.0[usize::from(bit) / 64] |= 1 << (bit % 64);
        if let NodeType::Element { tag_name, .. } = node.node_type() {
            set(Self::bit(0, &tag_name.to_ascii_lowercase()));
        }
        if let Some(id) = node.get_attribute("id") {
            set(Self::bit(1, id));
        }
        for class in node.get_attribute("class").unwrap_or("").split_whitespace() {
            set(Self::bit(2, class));
        }
        names
    }

    fn have(&self, needs: &[u16]) -> bool {
        needs.iter().all(|bit| self.0[usize::from(*bit) / 64] & (1 << (bit % 64)) != 0)
    }

    /// The names a selector asks of the ancestors of the element it matches: those of each
    /// compound with a descendant or child combinator after it.
    fn needed(components: &[SelectorComponent]) -> Vec<u16> {
        let mut needs = Vec::new();
        let mut above = false;
        for component in components.iter().rev() {
            match component {
                SelectorComponent::Descendant | SelectorComponent::Child => above = true,
                SelectorComponent::Adjacent | SelectorComponent::Sibling => above = false,
                SelectorComponent::Type(name) if above => needs.push(Self::bit(0, &name.to_ascii_lowercase())),
                SelectorComponent::Id(name) if above => needs.push(Self::bit(1, name)),
                SelectorComponent::Class(name) if above => needs.push(Self::bit(2, name)),
                _ => {}
            }
        }
        needs
    }
}

/// Rule numbers from here on are registered properties' initial values, in `RuleIndex::extra`.
const EXTRA: u32 = 1 << 31;

/// Where a declaration's layer puts it in the cascade: unlayered beats every
/// layer and later layers beat earlier ones, reversed for `!important`.
fn layer_rank(layer: Option<u32>, important: bool) -> u32 {
    match (layer, important) {
        (None, false) => u32::MAX,
        (None, true) => 0,
        (Some(i), false) => i,
        (Some(i), true) => u32::MAX - 1 - i,
    }
}

/// Selectors bucketed by what their rightmost compound needs, so an
/// element only tries rules that can match it.
#[derive(Default)]
struct RuleIndex {
    by_id: HashMap<String, Vec<Candidate>>,
    by_class: HashMap<String, Vec<Candidate>>,
    by_tag: HashMap<String, Vec<Candidate>>,
    by_attribute: HashMap<String, Vec<Candidate>>,
    other: Vec<Candidate>,
    /// The `@container` conditions new rules are added under.
    containers: Option<Arc<Vec<ContainerCondition>>>,
    /// Registered properties' initial values, each as a rule.
    extra: Vec<(Selector, Declaration)>,
    /// Each `@media` condition met, once, and whether it held.
    media: Vec<(String, bool)>,
    keyframes: Arc<HashMap<String, Keyframes>>,
    font_faces: Arc<Vec<crate::fonts::FontFaceRule>>,
    /// Some selector reads the `style` attribute.
    style_read: bool,
}

/// What an element is matched against: the index, the sheet's style rules by number, and the
/// laid-out size of each query container, by element.
struct Matching<'a> {
    index: &'a RuleIndex,
    rules: &'a [(&'a [Selector], &'a [Declaration])],
    sizes: &'a HashMap<usize, ContainerBox>,
    /// The lists of earlier cascades.
    lists: &'a Shared,
}

impl<'a> Matching<'a> {
    fn rule(&self, candidate: &Candidate) -> (&'a Selector, &'a [Declaration]) {
        if candidate.rule >= EXTRA {
            let (selector, declaration) = &self.index.extra[(candidate.rule - EXTRA) as usize];
            return (selector, std::slice::from_ref(declaration));
        }
        let (selectors, declarations) = self.rules[candidate.rule as usize];
        (&selectors[candidate.selector as usize], declarations)
    }
}

/// Every style rule of a sheet, those inside at-rules included, in order.
fn style_rules<'a>(rules: &mut dyn Iterator<Item = &'a Rule>, out: &mut Vec<(&'a [Selector], &'a [Declaration])>) {
    for rule in rules {
        match rule {
            Rule::StyleRule { selectors, declarations } => out.push((selectors, declarations)),
            Rule::AtRule(
                super::AtRule::Media { rules, .. }
                | super::AtRule::Supports { rules, .. }
                | super::AtRule::Layer { rules, .. }
                | super::AtRule::Container { rules, .. },
            ) => style_rules(&mut rules.iter().map(|rule| rule.as_ref()), out),
            _ => {}
        }
    }
}

impl RuleIndex {
    fn add(&mut self, selector: &Selector, place: (u32, u32), order: usize, layer: Option<u32>) {
        let components = &selector.components;
        // A pseudo-element other than ::before, ::after and ::marker matches no element here, so such a
        // rule is never tried.
        let unmatchable = components.iter().any(|c| {
            matches!(c, SelectorComponent::PseudoElement(name) if !["before", "after", "marker"].iter().any(|known| name.eq_ignore_ascii_case(known)))
        });
        if unmatchable {
            return;
        }
        let start = components
            .iter()
            .rposition(|c| matches!(c, SelectorComponent::Descendant | SelectorComponent::Child | SelectorComponent::Adjacent | SelectorComponent::Sibling))
            .map_or(0, |i| i + 1);
        let right = &components[start..];
        let candidate = Candidate { rule: place.0, selector: place.1, order, layer, pseudo: pseudo_target(selector), containers: self.containers.clone(), needs: Names::needed(components), elsewhere: self.containers.is_some() || known::looks_elsewhere(components) };
        self.style_read |= known::reads_style(components);
        if let Some(id) = right.iter().find_map(|c| match c { SelectorComponent::Id(id) => Some(id), _ => None }) {
            self.by_id.entry(id.clone()).or_default().push(candidate);
        } else if let Some(class) = right.iter().find_map(|c| match c { SelectorComponent::Class(c) => Some(c), _ => None }) {
            self.by_class.entry(class.clone()).or_default().push(candidate);
        } else if let Some(tag) = right.iter().find_map(|c| match c { SelectorComponent::Type(t) => Some(t), _ => None }) {
            self.by_tag.entry(tag.to_ascii_lowercase()).or_default().push(candidate);
        } else if let Some(name) = right.iter().find_map(|c| match c { SelectorComponent::Attribute(name, _) => Some(name), _ => None }) {
            self.by_attribute.entry(name.clone()).or_default().push(candidate);
        } else {
            self.other.push(candidate);
        }
    }

    fn candidates(&self, node: &Node, tag: &str) -> Vec<&Candidate> {
        let mut out: Vec<&Candidate> = self.other.iter().collect();
        if let Some(list) = self.by_tag.get(tag) {
            out.extend(list);
        }
        if let NodeType::Element { attributes, .. } = node.node_type() {
            for attribute in attributes {
                if let Some(list) = self.by_attribute.get(&attribute.name) {
                    out.extend(list);
                }
            }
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
        } else if let Some(n) = value.strip_suffix("rem") {
            n.trim().parse::<f32>().ok().map(|n| n * 16.0)
        } else if let Some(n) = value.strip_suffix("em") {
            n.trim().parse::<f32>().ok().map(|n| n * 16.0)
        } else {
            value.parse().ok()
        }
    };
    // Range syntax: `width >= 48rem`, `400px < width <= 800px`.
    if !feature.contains(':') && feature.contains(['<', '>', '=']) {
        let mut tokens: Vec<(String, String)> = Vec::new(); // (operator before, operand)
        let mut rest = feature;
        let mut operator = String::new();
        while !rest.is_empty() {
            let end = rest.find(['<', '>', '=']).unwrap_or(rest.len());
            let operand = rest[..end].trim().to_string();
            if !operand.is_empty() {
                tokens.push((std::mem::take(&mut operator), operand));
            }
            let ops_end = rest[end..].find(|c: char| !matches!(c, '<' | '>' | '=')).map_or(rest.len(), |i| end + i);
            operator = rest[end..ops_end].to_string();
            rest = &rest[ops_end..];
        }
        let size = |name: &str| match name {
            "width" => Some(media.width),
            "height" => Some(media.height),
            _ => None,
        };
        let compare = |a: f32, op: &str, b: f32| match op {
            "<" => a < b,
            "<=" => a <= b,
            ">" => a > b,
            ">=" => a >= b,
            "=" => (a - b).abs() < 0.01,
            _ => false,
        };
        return tokens.windows(2).all(|pair| {
            let (left, right, op) = (&pair[0].1, &pair[1].1, pair[1].0.as_str());
            match (size(left), size(right)) {
                (Some(v), None) => px(right).is_some_and(|b| compare(v, op, b)),
                (None, Some(v)) => px(left).is_some_and(|a| compare(a, op, v)),
                _ => false,
            }
        }) && tokens.len() >= 2;
    }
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
        "prefers-color-scheme" => value == if media.dark { "dark" } else { "light" },
        "prefers-reduced-motion" | "prefers-contrast" | "forced-colors" | "inverted-colors" => {
            value == "no-preference" || value == "none"
        }
        "hover" | "any-hover" => value == "hover",
        "pointer" | "any-pointer" => value == "fine",
        _ => false,
    }
}

/// Cascade layers in the order they were first named. Index 0 holds the
/// initial values of registered custom properties, below every layer.
#[derive(Default)]
struct Layers {
    names: Vec<String>,
    anonymous: usize,
}

impl Layers {
    fn position(&mut self, name: &str) -> u32 {
        if self.names.is_empty() {
            self.names.push(String::new());
        }
        match self.names.iter().position(|n| n == name) {
            Some(i) => i as u32,
            None => {
                self.names.push(name.to_string());
                (self.names.len() - 1) as u32
            }
        }
    }

    /// A layer named inside `parent` (`a.b`), or an anonymous one.
    fn nested(&mut self, parent: Option<&str>, name: &str) -> String {
        let name = if name.is_empty() {
            self.anonymous += 1;
            format!("\u{0}anonymous{}", self.anonymous)
        } else {
            name.to_string()
        };
        match parent {
            Some(parent) => format!("{parent}.{name}"),
            None => name,
        }
    }
}

thread_local! {
    /// `* { --x: initial }` and `:root { --x: initial }`, the selectors that
    /// carry registered custom properties' initial values.
    static PROPERTY_SELECTORS: (Selector, Selector) = {
        let sheet = super::parser::CssParser::new("* {} :root {}".to_string()).parse();
        let mut selectors = sheet.style_rules().into_iter().filter_map(|rule| match rule {
            Rule::StyleRule { selectors, .. } => selectors.first().cloned(),
            _ => None,
        });
        (selectors.next().expect("universal selector"), selectors.next().expect("root selector"))
    };
}

struct Walk<'m> {
    media: &'m Media,
    index: RuleIndex,
    /// The number of the next style rule.
    rule: u32,
    order: usize,
    layers: Layers,
    conditions: Vec<ContainerCondition>,
}

/// The conditions of a sheet's `@media` groups.
fn media_conditions<'a>(rules: &mut dyn Iterator<Item = &'a Rule>, out: &mut std::collections::BTreeSet<&'a str>) {
    for rule in rules {
        if let Rule::AtRule(super::AtRule::Media { condition, .. }) = rule {
            out.insert(condition);
        }
        if let Rule::AtRule(
            super::AtRule::Media { rules, .. }
            | super::AtRule::Supports { rules, .. }
            | super::AtRule::Layer { rules, .. }
            | super::AtRule::Container { rules, .. },
        ) = rule
        {
            media_conditions(&mut rules.iter().map(|rule| rule.as_ref()), out);
        }
    }
}

/// Skips the numbers of the style rules in a group that does not apply.
fn skip_rules(rules: &[Box<Rule>], walk: &mut Walk<'_>) {
    let mut skipped = Vec::new();
    style_rules(&mut rules.iter().map(|r| r.as_ref()), &mut skipped);
    walk.rule += skipped.len() as u32;
}

fn walk_rules(rules: &mut dyn Iterator<Item = &Rule>, walk: &mut Walk<'_>, layer: Option<&str>) {
    for rule in rules {
        match rule {
            Rule::StyleRule { selectors, declarations } => {
                let position = layer.map(|name| walk.layers.position(name));
                walk.index.containers = (!walk.conditions.is_empty()).then(|| Arc::new(walk.conditions.clone()));
                for (i, selector) in selectors.iter().enumerate() {
                    walk.index.add(selector, (walk.rule, i as u32), walk.order, position);
                }
                walk.rule += 1;
                walk.order += declarations.len().max(1);
            }
            Rule::AtRule(super::AtRule::Media { condition, rules }) if media_matches(condition, walk.media) => {
                walk_rules(&mut rules.iter().map(|r| r.as_ref()), walk, layer);
            }
            Rule::AtRule(super::AtRule::Supports { condition, rules }) if supports_matches(condition) => {
                walk_rules(&mut rules.iter().map(|r| r.as_ref()), walk, layer);
            }
            Rule::AtRule(super::AtRule::Media { rules, .. } | super::AtRule::Supports { rules, .. }) => skip_rules(rules, walk),
            Rule::AtRule(super::AtRule::Container { name, condition, rules }) => {
                walk.conditions.push(ContainerCondition { name: name.clone(), condition: condition.clone() });
                walk_rules(&mut rules.iter().map(|r| r.as_ref()), walk, layer);
                walk.conditions.pop();
            }
            Rule::AtRule(super::AtRule::Layer { name, rules }) => {
                let full = walk.layers.nested(layer, name.trim());
                walk.layers.position(&full);
                walk_rules(&mut rules.iter().map(|r| r.as_ref()), walk, Some(&full));
            }
            Rule::AtRule(super::AtRule::LayerOrder { names }) => {
                for name in names {
                    let full = walk.layers.nested(layer, name);
                    walk.layers.position(&full);
                }
            }
            Rule::AtRule(super::AtRule::Keyframes { name, keyframes }) => {
                if let Some(all) = Arc::get_mut(&mut walk.index.keyframes) {
                    all.insert(name.clone(), crate::rendering::animation::keyframes(keyframes));
                }
            }
            Rule::AtRule(super::AtRule::FontFace(Some(face))) => {
                if let Some(all) = Arc::get_mut(&mut walk.index.font_faces) {
                    all.push(face.clone());
                }
            }
            _ => {}
        }
    }
}

/// Registered custom properties' initial values: (inherits, declaration).
fn collect_properties(rules: &mut dyn Iterator<Item = &Rule>, media: &Media, out: &mut Vec<(bool, Declaration)>) {
    for rule in rules {
        match rule {
            Rule::AtRule(super::AtRule::Media { condition, rules }) if media_matches(condition, media) => {
                collect_properties(&mut rules.iter().map(|r| r.as_ref()), media, out);
            }
            Rule::AtRule(super::AtRule::Supports { condition, rules }) if supports_matches(condition) => {
                collect_properties(&mut rules.iter().map(|r| r.as_ref()), media, out);
            }
            Rule::AtRule(super::AtRule::Layer { rules, .. }) => {
                collect_properties(&mut rules.iter().map(|r| r.as_ref()), media, out);
            }
            Rule::AtRule(super::AtRule::Property { name, declarations }) => {
                let value = |key: &str| declarations.iter().find(|d| d.property.eq_ignore_ascii_case(key)).map(|d| &d.value);
                if let Some(initial) = value("initial-value") {
                    let inherits = value("inherits")
                        .is_some_and(|v| matches!(v, super::Value::Keyword(k) if k.eq_ignore_ascii_case("true")));
                    out.push((inherits, Declaration::new(name.trim().to_string(), initial.clone())));
                }
            }
            _ => {}
        }
    }
}

/// Whether an `@supports` condition holds: `not`, `and`, `or`, parenthesized
/// declarations and `selector()`. Vendor-prefixed properties and features
/// this engine does not render are unsupported.
pub fn supports_matches(condition: &str) -> bool {
    let condition = condition.trim();
    if let Some(rest) = strip_keyword(condition, "not") {
        return !supports_matches(rest);
    }
    let parts = split_top_level(condition);
    if parts.len() > 1 {
        let mut result = supports_term(parts[0]);
        let mut i = 1;
        while i + 1 < parts.len() {
            let term = supports_term(parts[i + 1]);
            result = if parts[i].eq_ignore_ascii_case("or") { result || term } else { result && term };
            i += 2;
        }
        return result;
    }
    supports_term(condition)
}

fn strip_keyword<'s>(text: &'s str, keyword: &str) -> Option<&'s str> {
    let lower = text.get(..keyword.len())?;
    let rest = &text[keyword.len()..];
    (lower.eq_ignore_ascii_case(keyword) && rest.starts_with(|c: char| c.is_whitespace() || c == '(')).then(|| rest.trim())
}

/// Splits `(a) and (b) or (c)` into terms and the words between them.
fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        match c {
            '(' => {
                if depth == 0 && start < i && !text[start..i].trim().is_empty() {
                    let word = text[start..i].trim();
                    if !word.ends_with(|c: char| c.is_alphanumeric() || c == '-') || word.eq_ignore_ascii_case("and") || word.eq_ignore_ascii_case("or") {
                        parts.push(word);
                        start = i;
                    }
                }
                if depth == 0 && text[start..i].trim().is_empty() {
                    start = i;
                }
                depth += 1;
            }
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    parts.push(text[start..=i].trim());
                    start = i + 1;
                }
            }
            _ => {}
        }
    }
    if start < text.len() && !text[start..].trim().is_empty() {
        parts.push(text[start..].trim());
    }
    parts
}

fn supports_term(term: &str) -> bool {
    let term = term.trim();
    if let Some(inner) = term.strip_prefix("selector(").and_then(|t| t.strip_suffix(')')) {
        return !inner_selectors(inner).is_empty();
    }
    let Some(inner) = term.strip_prefix('(').and_then(|t| t.strip_suffix(')')) else {
        return false;
    };
    let inner = inner.trim();
    if inner.starts_with('(') || strip_keyword(inner, "not").is_some() {
        return supports_matches(inner);
    }
    let Some((property, value)) = inner.split_once(':') else {
        return false;
    };
    let property = property.trim().to_ascii_lowercase();
    let value = value.trim().to_ascii_lowercase();
    if property.starts_with('-') && !property.starts_with("--") {
        return false;
    }
    const UNSUPPORTED: [&str; 6] = ["margin-trim", "anchor-name", "position-anchor", "field-sizing", "interpolate-size", "view-transition-name"];
    if UNSUPPORTED.contains(&property.as_str()) {
        return false;
    }
    if let Some(allowed) = keywords_of(&property)
        && !value.starts_with("var(")
        && !matches!(value.as_str(), "inherit" | "initial" | "unset" | "revert" | "revert-layer")
        && !value.split_whitespace().all(|word| allowed.contains(&word))
    {
        return false;
    }
    // Relative colors and other syntax the value parser does not know.
    !(value.contains(" from ") || value.contains("(from ") || value.contains("anchor(") || value.contains("light-dark("))
}

/// The keywords a keyword-only property accepts.
fn keywords_of(property: &str) -> Option<&'static [&'static str]> {
    Some(match property {
        "display" => &[
            "block", "inline", "inline-block", "flex", "inline-flex", "grid", "inline-grid", "none", "contents",
            "list-item", "table", "table-row", "table-cell", "table-row-group", "table-header-group",
            "table-footer-group", "table-column", "table-column-group", "table-caption", "inline-table",
            "flow", "flow-root", "run-in", "-webkit-box", "-webkit-inline-box", "-webkit-flex", "-webkit-inline-flex",
        ],
        "position" => &["static", "relative", "absolute", "fixed", "sticky", "-webkit-sticky"],
        "visibility" => &["visible", "hidden", "collapse"],
        "float" => &["left", "right", "none", "inline-start", "inline-end"],
        "box-sizing" => &["content-box", "border-box"],
        "flex-direction" => &["row", "row-reverse", "column", "column-reverse"],
        "flex-wrap" => &["nowrap", "wrap", "wrap-reverse"],
        "overflow" | "overflow-x" | "overflow-y" => &["visible", "hidden", "clip", "scroll", "auto"],
        "white-space" => &["normal", "nowrap", "pre", "pre-wrap", "pre-line", "break-spaces"],
        "text-align" => &["left", "right", "center", "justify", "start", "end", "match-parent"],
        _ => return None,
    })
}

impl StyleEngine {
    pub fn new(stylesheet: StyleSheet) -> Self {
        Self { stylesheet, user_action: std::cell::OnceCell::new(), index: Default::default(), lists: Default::default(), known: Default::default() }
    }

    /// Each element's own winning declarations (inheritance is the layout's
    /// job), with `@media` rules applied for `media`.
    pub fn cascade(&self, root: &Node, media: &Media) -> Cascade {
        self.cascade_sized(root, media, &HashMap::new())
    }

    /// [`StyleEngine::cascade`] with the laid-out size of each query container (by element), so
    /// `@container` rules apply where their container matches.
    pub fn cascade_sized(&self, root: &Node, media: &Media, sizes: &HashMap<usize, ContainerBox>) -> Cascade {
        let parallel = crate::parallel::threads() > 1
            && element_count(root, PARALLEL_MIN_ELEMENTS) >= PARALLEL_MIN_ELEMENTS;
        self.cascade_with(root, media, parallel, sizes)
    }

    /// Whether the stylesheets have any `@container` rule (a layout that changes a container's
    /// size may then change the cascade).
    pub fn has_container_rules(&self) -> bool {
        fn queries(rule: &Rule) -> bool {
            match rule {
                Rule::AtRule(super::AtRule::Container { .. }) => true,
                Rule::AtRule(super::AtRule::Media { rules, .. } | super::AtRule::Supports { rules, .. } | super::AtRule::Layer { rules, .. }) => {
                    rules.iter().any(|rule| queries(rule))
                }
                _ => false,
            }
        }
        self.stylesheet.rules().iter().any(queries)
    }

    /// The rules that apply for `media`, by what they can match. Kept until the media change.
    fn index(&self, media: &Media) -> std::rc::Rc<RuleIndex> {
        if let Some((known, index)) = self.index.borrow().as_ref()
            && (known == media || index.media.iter().all(|(condition, held)| media_matches(condition, media) == *held))
        {
            return std::rc::Rc::clone(index);
        }
        let mut properties = Vec::new();
        collect_properties(&mut self.stylesheet.rules().iter(), media, &mut properties);
        let (universal, root_selector) = PROPERTY_SELECTORS.with(|selectors| selectors.clone());
        let mut walk = Walk { media, index: RuleIndex::default(), rule: 0, order: 0, layers: Layers::default(), conditions: Vec::new() };
        // Registered properties' initial values sit below every layer.
        for (i, (inherits, declaration)) in properties.into_iter().enumerate() {
            let selector = if inherits { &root_selector } else { &universal };
            walk.index.add(selector, (EXTRA + i as u32, 0), 0, Some(0));
            walk.index.extra.push((selector.clone(), declaration));
        }
        walk_rules(&mut self.stylesheet.rules().iter(), &mut walk, None);
        let mut index = walk.index;
        let mut conditions = std::collections::BTreeSet::new();
        media_conditions(&mut self.stylesheet.rules().iter(), &mut conditions);
        index.media = conditions.into_iter().map(|condition| (condition.to_string(), media_matches(condition, media))).collect();
        index.containers = None;
        if super::super::script::profile::enabled() {
            let classes: usize = index.by_class.values().map(Vec::len).sum();
            let tags: usize = index.by_tag.values().map(Vec::len).sum();
            let ids: usize = index.by_id.values().map(Vec::len).sum();
            log::info!(target: "profile", "cascade index: id={} class={} tag={} attribute={} other={}", ids, classes, tags, index.by_attribute.values().map(Vec::len).sum::<usize>(), index.other.len());
        }
        let index = std::rc::Rc::new(index);
        self.lists.borrow_mut().clear();
        self.known.borrow_mut().clear();
        *self.index.borrow_mut() = Some((*media, std::rc::Rc::clone(&index)));
        index
    }

    /// The `@keyframes` rules that apply for `media`, by name.
    pub(crate) fn keyframes(&self, media: &Media) -> Arc<HashMap<String, Keyframes>> {
        Arc::clone(&self.index(media).keyframes)
    }

    pub(crate) fn font_faces(&self, media: &Media) -> Arc<Vec<crate::fonts::FontFaceRule>> {
        Arc::clone(&self.index(media).font_faces)
    }

    fn cascade_with(&self, root: &Node, media: &Media, parallel: bool, sizes: &HashMap<usize, ContainerBox>) -> Cascade {
        let index = crate::script::profile::part(crate::script::profile::INDEX, || self.index(media));
        let mut rules = Vec::new();
        style_rules(&mut self.stylesheet.rules().iter(), &mut rules);
        let mut lists = self.lists.borrow_mut();
        // Inline styles that keep changing (an animation by script) leave lists behind.
        if lists.len() > MAX_KEPT_LISTS {
            lists.clear();
        }
        let mut made = Made::default();
        let mut out = HashMap::new();
        let matching = Matching { index: &index, rules: &rules, sizes, lists: &lists };
        let mut known = self.known.borrow_mut();
        let interaction = INTERACTION.with(|state| state.borrow().clone());
        let mut marking = known::Marking { known: &known, actions: self.user_actions(), interaction: &interaction, style_read: index.style_read, marks: Vec::with_capacity(known.len()), misses: 0 };
        let own = marking.own(root, true);
        marking.mark(root, 0, own);
        let (marks, misses) = (marking.marks, marking.misses);
        if misses * 2 < marks.len() && misses < PARALLEL_MIN_ELEMENTS {
            known::cascade_again(root, &mut Vec::new(), &mut marks.iter(), &mut known, &matching, &mut made, &mut out);
            // Those of elements that are gone.
            if known.len() > marks.len() {
                known.retain(|id, _| out.contains_key(id));
            }
            if crate::script::profile::checked() {
                let mut anew = HashMap::new();
                cascade_node(root, &mut Vec::new(), &Names::of(&[]), &matching, &mut Made::default(), &mut anew);
                assert!(out == anew, "the rules kept are not the ones that match");
            }
        } else {
            if parallel {
                cascade_parallel(root, &matching, &mut made, &mut out);
            } else {
                cascade_node(root, &mut Vec::new(), &Names::of(&[]), &matching, &mut made, &mut out);
            }
            known.clear();
            known::keep_all(root, &mut marks.iter(), &made.loose.iter().copied().collect(), &mut known, &out);
        }
        lists.extend(made.lists);
        out
    }

    /// The compounds that follow the user.
    fn user_actions(&self) -> &[UserAction] {
        self.user_action.get_or_init(|| {
            let mut out = Vec::new();
            user_actions(&mut self.stylesheet.rules().iter(), &mut Default::default(), &mut out);
            out
        })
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
                let property = property_name(&declaration.property);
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
                        let property = property_name(&declaration.property);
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
            styles.push(Declaration::new("white-space".into(), super::Value::Keyword("pre".into())));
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

type Rank = (bool, u32, (u32, u32, u32), usize);

/// The winning declaration of each property, by its lowercase name.
type Winners<'a> = HashMap<std::borrow::Cow<'a, str>, (Rank, &'a Declaration)>;

/// The name a property goes by: custom ones keep their case.
pub(crate) fn property_name(name: &str) -> String {
    if name.starts_with("--") { name.to_string() } else { name.to_ascii_lowercase() }
}

fn keep<'a>(declaration: &'a Declaration, rank: Rank, winners: &mut Winners<'a>) {
    // Most property names are already lowercase: look them up without allocating a copy.
    let property: std::borrow::Cow<'a, str> = if declaration.property.bytes().any(|b| b.is_ascii_uppercase()) {
        property_name(&declaration.property).into()
    } else {
        declaration.property.as_str().into()
    };
    match winners.entry(property) {
        std::collections::hash_map::Entry::Occupied(mut won) => {
            if rank >= won.get().0 {
                won.insert((rank, declaration));
            }
        }
        std::collections::hash_map::Entry::Vacant(free) => {
            free.insert((rank, declaration));
        }
    }
}

/// The winners in cascade order.
fn in_order(winners: Winners<'_>) -> Arc<Vec<Declaration>> {
    let mut own: Vec<(Rank, &Declaration)> = winners.into_values().collect();
    own.sort_by_key(|(rank, _)| *rank);
    // By reference: collecting what is taken out of `own` would keep its much larger buffer.
    Arc::new(own.iter().map(|(_, d)| (*d).clone()).collect())
}

/// The lists kept between cascades at most.
const MAX_KEPT_LISTS: usize = 20_000;

/// The styles worked out so far, by the rules matched and the `style` attribute: elements that
/// match the same rules share one list.
type Shared = HashMap<(Vec<usize>, Option<String>), Arc<Vec<Declaration>>>;

/// What a cascade makes besides the lists it finds.
#[derive(Default)]
struct Made {
    lists: Shared,
    /// The elements a rule was tried on that asks about more than their mark tells.
    loose: Vec<usize>,
}

/// Documents smaller than this are styled on the calling thread; spawning
/// workers costs more than it saves.
const PARALLEL_MIN_ELEMENTS: usize = 2000;

/// Elements under `node`, counting no further than `limit`.
fn element_count(node: &Node, limit: usize) -> usize {
    let mut count = 0;
    let mut stack = vec![node];
    while let Some(next) = stack.pop() {
        if matches!(next.node_type(), NodeType::Element { .. }) {
            count += 1;
            if count >= limit {
                break;
            }
            stack.extend(next.children());
        }
    }
    count
}

/// Each element's style depends only on the element, its ancestors and its
/// siblings, never on another element's result, so subtrees are styled in
/// parallel. The largest subtree is split (its root styled here, its children
/// queued) until every unit is a small share of the document; workers then
/// take whole units.
fn cascade_parallel(root: &Node, index: &Matching<'_>, shared: &mut Made, out: &mut Cascade) {
    let mut sizes = HashMap::new();
    let total = subtree_sizes(root, &mut sizes);
    let target = (total / (crate::parallel::threads() * 8)).max(64);
    let size = |node: &Node| sizes.get(&node.id()).copied().unwrap_or(0);
    let mut units: Vec<(&Node, Vec<&Node>)> = vec![(root, Vec::new())];
    while let Some(largest) = (0..units.len()).max_by_key(|&i| size(units[i].0)) {
        if size(units[largest].0) <= target {
            break;
        }
        let (node, ancestors) = units.swap_remove(largest);
        let names = Names::of(&ancestors);
        let mut path = match slotted_from(node, &ancestors) {
            Some(host) => {
                let light = ancestors[..=host].to_vec();
                cascade_element(node, &light, &ancestors, &names, index, shared, out);
                light
            }
            None => {
                cascade_element(node, &ancestors, &ancestors, &names, index, shared, out);
                ancestors
            }
        };
        path.push(node);
        units.extend(
            node.children()
                .iter()
                .filter(|child| matches!(child.node_type(), NodeType::Element { .. }))
                .map(|child| (child, path.clone())),
        );
    }
    let interaction = INTERACTION.with(|state| state.borrow().clone());
    let styled = crate::parallel::map(&units, |(node, ancestors)| {
        set_interaction(interaction.clone());
        let (mut part, mut made) = (HashMap::new(), Made::default());
        cascade_node(node, &mut ancestors.clone(), &Names::of(ancestors), index, &mut made, &mut part);
        (part, made)
    });
    for (part, made) in styled {
        out.extend(part);
        shared.lists.extend(made.lists);
        shared.loose.extend(made.loose);
    }
}

/// Elements in each element's subtree, itself included, keyed by node id.
fn subtree_sizes(node: &Node, sizes: &mut HashMap<usize, usize>) -> usize {
    if !matches!(node.node_type(), NodeType::Element { .. }) {
        return 0;
    }
    let size = 1 + node.children().iter().map(|child| subtree_sizes(child, sizes)).sum::<usize>();
    sizes.insert(node.id(), size);
    size
}

fn cascade_node<'a>(node: &'a Node, ancestors: &mut Vec<&'a Node>, names: &Names, index: &Matching<'_>, shared: &mut Made, out: &mut Cascade) {
    if !matches!(node.node_type(), NodeType::Element { .. }) {
        return;
    }
    crate::stack::grow(|| {
        if let Some(host) = slotted_from(node, ancestors) {
            // It is styled where the page put it: inside the host, not inside the slot.
            let mut light = ancestors[..=host].to_vec();
            cascade_element(node, &light, ancestors, names, index, shared, out);
            light.push(node);
            let names = Names::of(&light);
            for child in node.children() {
                cascade_node(child, &mut light, &names, index, shared, out);
            }
            return;
        }
        cascade_element(node, ancestors, ancestors, names, index, shared, out);
        ancestors.push(node);
        let names = names.and(node);
        for child in node.children() {
            cascade_node(child, ancestors, &names, index, shared, out);
        }
        ancestors.pop();
    });
}

/// Where in `ancestors` the host is whose slot holds `node`, for a node a slot took.
fn slotted_from(node: &Node, ancestors: &[&Node]) -> Option<usize> {
    let scope = node.get_attribute(SLOTTED_ATTR)?;
    ancestors.iter().rposition(|a| a.get_attribute(HOST_ATTR) == Some(scope))
}

/// The elements beside `node` and itself, in order: for a node a slot took, the host's own children.
fn siblings<'a>(node: &Node, parent: &'a Node) -> Vec<&'a Node> {
    if let Some(scope) = node.get_attribute(SLOTTED_ATTR)
        && parent.get_attribute(HOST_ATTR) == Some(scope)
    {
        fn collect<'a>(node: &'a Node, scope: &str, out: &mut Vec<&'a Node>) {
            for child in node.children() {
                if child.get_attribute(SLOTTED_ATTR) == Some(scope) {
                    out.push(child);
                } else {
                    collect(child, scope, out);
                }
            }
        }
        let mut out = Vec::new();
        collect(parent, scope, &mut out);
        out.sort_by_key(|node| node.id());
        return out;
    }
    parent.children().iter().filter(|c| matches!(c.node_type(), NodeType::Element { .. }) && !c.is_element(SHADOW_ROOT_TAG)).collect()
}

/// One element's winning declarations, and its `::before`/`::after` ones. `shown_in` is what holds
/// the element where it is shown, which differs from its ancestors when a slot took it.
fn cascade_element(node: &Node, ancestors: &[&Node], shown_in: &[&Node], names: &Names, matching: &Matching<'_>, shared: &mut Made, out: &mut Cascade) {
    let NodeType::Element { tag_name, .. } = node.node_type() else {
        return;
    };
    let apart = ancestors.len() != shown_in.len();
    // The rules that match, for the element itself and for its generated boxes.
    let mut own: Vec<&Candidate> = Vec::new();
    let mut boxes: [Vec<&Candidate>; 3] = Default::default();
    let mut elsewhere = false;
    for candidate in matching.index.candidates(node, &tag_name.to_ascii_lowercase()) {
        if !names.have(&candidate.needs) {
            continue;
        }
        elsewhere |= candidate.elsewhere;
        if let Some(conditions) = &candidate.containers {
            if !conditions.iter().all(|condition| container_holds(condition, shown_in, matching.sizes)) {
                continue;
            }
        }
        match candidate.pseudo.as_ref() {
            Some((pseudo, rest)) => {
                if matches_components(node, if apart && of_slot(rest) { shown_in } else { ancestors }, rest) {
                    boxes[match pseudo {
                        Pseudo::Before => 0,
                        Pseudo::After => 1,
                        Pseudo::Marker => 2,
                    }]
                    .push(candidate);
                }
            }
            None => {
                let selector = matching.rule(candidate).0;
                if matches_selector(node, if apart && of_slot(&selector.components) { shown_in } else { ancestors }, selector) {
                    own.push(candidate);
                }
            }
        }
    }
    if elsewhere {
        shared.loose.push(node.id());
    }
    let won = |matched: &[&Candidate]| {
        let mut winners = Winners::new();
        for candidate in matched {
            let (selector, declarations) = matching.rule(candidate);
            let s = &selector.specificity;
            for (offset, declaration) in declarations.iter().enumerate() {
                let layer = layer_rank(candidate.layer, declaration.important);
                keep(declaration, (declaration.important, layer, (s.0, s.1, s.2), candidate.order + offset), &mut winners);
            }
        }
        winners
    };
    let key = |matched: &[&Candidate]| matched.iter().map(|c| std::ptr::from_ref::<Candidate>(c) as usize).collect::<Vec<_>>();
    for (pseudo, matched) in [Pseudo::Before, Pseudo::After, Pseudo::Marker].into_iter().zip(&boxes) {
        if matched.iter().any(|candidate| !matching.rule(candidate).1.is_empty()) {
            let key = (key(matched), None);
            let list = matching.lists.get(&key).cloned().unwrap_or_else(|| Arc::clone(shared.lists.entry(key).or_insert_with(|| in_order(won(matched)))));
            out.insert(pseudo_key(node.id(), pseudo), list);
        }
    }
    let inline = node.get_attribute("style");
    let key = (key(&own), inline.map(str::to_string));
    if let Some(list) = matching.lists.get(&key) {
        out.insert(node.id(), Arc::clone(list));
        return;
    }
    let list = shared.lists.entry(key).or_insert_with(|| {
        let mut winners = won(&own);
        let Some(inline) = inline else { return in_order(winners) };
        let parsed = super::parser::CssParser::new(format!("* {{{inline}}}")).parse();
        let mut order = usize::MAX / 2;
        for rule in parsed.style_rules() {
            if let Rule::StyleRule { declarations, .. } = rule {
                for declaration in declarations {
                    order += 1;
                    keep(declaration, (declaration.important, layer_rank(None, declaration.important), (u32::MAX, 0, 0), order), &mut winners);
                }
            }
        }
        in_order(winners)
    });
    out.insert(node.id(), Arc::clone(list));
}

/// Whether a selector is a `::slotted()` one, which looks at the slot around the element.
fn of_slot(components: &[SelectorComponent]) -> bool {
    components.iter().any(|c| matches!(c, SelectorComponent::Attribute(name, _) if name == SLOTTED_ATTR))
}

/// Whether a container condition holds for the nearest ancestor that is a matching container.
fn container_holds(condition: &ContainerCondition, ancestors: &[&Node], sizes: &HashMap<usize, ContainerBox>) -> bool {
    for ancestor in ancestors.iter().rev() {
        let Some(size) = sizes.get(&ancestor.id()) else { continue };
        if condition.name.is_none() || size.name == condition.name {
            return container_query_holds(&condition.condition, size);
        }
    }
    false
}

thread_local! {
    /// Selector lists inside `:not()`, `:is()` and `:where()`, parsed once.
    static INNER_SELECTORS: std::cell::RefCell<HashMap<String, std::rc::Rc<Vec<Selector>>>> = Default::default();
}

/// The user's interaction with the page, as the cascade matches it: the chains (an
/// element and its ancestors, nearest first) of the hovered and pressed elements, and
/// the focused element with its chain. `focus_visible` is set when focus came from the keyboard.
#[derive(Default, Clone, Debug)]
pub struct Interaction {
    pub hover: Vec<usize>,
    pub active: Vec<usize>,
    pub focus: Option<usize>,
    pub focus_chain: Vec<usize>,
    pub focus_visible: bool,
}

thread_local! {
    static INTERACTION: std::cell::RefCell<Interaction> = std::cell::RefCell::new(Interaction::default());
}

/// Replaces the interaction state the cascade matches on this thread.
pub fn set_interaction(state: Interaction) {
    INTERACTION.with(|current| *current.borrow_mut() = state);
}

/// A compound with a user-action pseudo-class: the states it follows, and its simple parts that
/// an element must match for the state to matter.
struct UserAction {
    hover: bool,
    active: bool,
    focus: bool,
    parts: Vec<SelectorComponent>,
}

/// The user-action compounds of `rules`, each once.
fn user_actions<'a>(rules: &mut dyn Iterator<Item = &'a Rule>, seen: &mut std::collections::HashSet<String>, out: &mut Vec<UserAction>) {
    for rule in rules {
        match rule {
            Rule::StyleRule { selectors, .. } => {
                for selector in selectors {
                    let compounds = selector.components.split(|c| {
                        matches!(c, SelectorComponent::Descendant | SelectorComponent::Child | SelectorComponent::Adjacent | SelectorComponent::Sibling)
                    });
                    for compound in compounds {
                        let Some(found) = user_action(compound) else { continue };
                        if seen.insert(format!("{:?}{}{}{}", found.parts, found.hover, found.active, found.focus)) {
                            out.push(found);
                        }
                    }
                }
            }
            Rule::AtRule(
                super::AtRule::Media { rules, .. }
                | super::AtRule::Supports { rules, .. }
                | super::AtRule::Layer { rules, .. }
                | super::AtRule::Container { rules, .. },
            ) => user_actions(&mut rules.iter().map(|rule| rule.as_ref()), seen, out),
            _ => {}
        }
    }
}

fn user_action(compound: &[SelectorComponent]) -> Option<UserAction> {
    let mut found = UserAction { hover: false, active: false, focus: false, parts: Vec::new() };
    let mut anywhere = false;
    for component in compound {
        match component {
            SelectorComponent::PseudoClass(name) => {
                let name = name.to_ascii_lowercase();
                let (head, argument) = name.split_once('(').unwrap_or((&name, ""));
                let follows = |state: &str| head.starts_with(state) || argument.contains(&format!(":{state}"));
                let (hover, active, focus) = (follows("hover"), follows("active"), follows("focus"));
                found.hover |= hover;
                found.active |= active;
                found.focus |= focus;
                // An argument can test other elements than the compound's own.
                let nested = !argument.is_empty() && (hover || active || focus);
                anywhere |= nested && (head == "has" || argument.contains([' ', '>', '+', '~']));
            }
            // Marks the composed shadow tree adds, absent from the page's own tree.
            SelectorComponent::Attribute(name, _) if name.starts_with("data-celeris-") => {}
            SelectorComponent::PseudoElement(_) => {}
            _ => found.parts.push(component.clone()),
        }
    }
    if anywhere {
        found.parts.clear();
    }
    (found.hover || found.active || found.focus).then_some(found)
}

impl StyleEngine {
    /// Whether going from the current interaction to `next` can change which rules apply in the
    /// tree under `root`.
    pub fn interaction_matters(&self, root: &Node, next: &Interaction) -> bool {
        let changed = |a: &[usize], b: &[usize]| -> Vec<usize> {
            a.iter().filter(|id| !b.contains(id)).chain(b.iter().filter(|id| !a.contains(id))).copied().collect()
        };
        let (hover, active, focus) = INTERACTION.with(|state| {
            let state = state.borrow();
            let mut focus = changed(&state.focus_chain, &next.focus_chain);
            if state.focus != next.focus || state.focus_visible != next.focus_visible {
                focus.extend(state.focus.into_iter().chain(next.focus));
            }
            (changed(&state.hover, &next.hover), changed(&state.active, &next.active), focus)
        });
        if hover.is_empty() && active.is_empty() && focus.is_empty() {
            return false;
        }
        let actions = self.user_actions();
        if actions.is_empty() {
            return false;
        }
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            let id = node.id();
            let (hover, active, focus) = (hover.contains(&id), active.contains(&id), focus.contains(&id));
            let touched = |action: &UserAction| (action.hover && hover) || (action.active && active) || (action.focus && focus);
            if (hover || active || focus)
                && actions.iter().any(|action| touched(action) && action.parts.iter().all(|part| matches_simple(node, part)))
            {
                return true;
            }
            stack.extend(node.children());
        }
        false
    }
}

/// Whether a user-action pseudo-class holds for the element `id`.
fn interaction_holds(pseudo: &str, id: usize) -> bool {
    INTERACTION.with(|state| {
        let state = state.borrow();
        match pseudo {
            "hover" => state.hover.contains(&id),
            "active" => state.active.contains(&id),
            "focus" => state.focus == Some(id),
            "focus-visible" => state.focus == Some(id) && state.focus_visible,
            "focus-within" => state.focus_chain.contains(&id),
            _ => false,
        }
    })
}

/// Whether a pseudo-class holds for `node`. User-action states (`:hover`,
/// `:focus`, ...) follow the interaction state the host sets.
/// A selector list, parsed once per thread.
fn inner_selectors(text: &str) -> std::rc::Rc<Vec<Selector>> {
    // Cloned out so nested `:not(:is(..))` can use the cache too.
    INNER_SELECTORS.with(|cache| {
        if let Some(known) = cache.borrow().get(text) {
            return std::rc::Rc::clone(known);
        }
        let mut cache = cache.borrow_mut();
        cache
            .entry(text.to_string())
            .or_insert_with(|| {
                super::parser::CssParser::new(format!("{text} {{}}"))
                    .parse()
                    .style_rules()
                    .into_iter()
                    .find_map(|rule| match rule {
                        Rule::StyleRule { selectors, .. } => Some(selectors.clone()),
                        _ => None,
                    })
                    .map(std::rc::Rc::new)
                    // `:is()` and `:where()` keep the parts of their list that are valid.
                    .unwrap_or_else(|| {
                        let parts = super::parser::split_top_commas(text);
                        let valid: Vec<String> = parts.into_iter().map(|part| part.to_string()).filter(|part| super::parser::valid_selectors(part)).collect();
                        std::rc::Rc::new(super::parser::CssParser::new(format!("{} {{}}", valid.join(","))).parse().style_rules().into_iter().find_map(|rule| match rule {
                            Rule::StyleRule { selectors, .. } => Some(selectors.clone()),
                            _ => None,
                        }).unwrap_or_default())
                    })
            })
            .clone()
    })
}

/// The pseudo-class `:has()` arguments are anchored with: matches only the
/// element `:has()` is being tested on.
const HAS_ANCHOR: &str = "-celeris-has-anchor";

thread_local! {
    /// Each `:has()` argument, parsed once.
    static HAS_SELECTORS: std::cell::RefCell<HashMap<String, (std::rc::Rc<Vec<Selector>>, bool)>> = Default::default();
    static HAS_ANCHOR_ID: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// `:has(<relative selectors>)`: whether an element relative to `node`
/// (a descendant, or a later sibling for `+`/`~`) matches one of them.
fn has(node: &Node, ancestors: &[&Node], argument: &str) -> bool {
    let known = HAS_SELECTORS.with(|cache| cache.borrow().get(argument).cloned());
    let (selectors, siblings_too) = known.unwrap_or_else(|| {
        let made = has_selectors(argument);
        HAS_SELECTORS.with(|cache| cache.borrow_mut().insert(argument.to_string(), made.clone()));
        made
    });
    let saved = HAS_ANCHOR_ID.with(|anchor| anchor.replace(Some(node.id())));
    let mut path: Vec<&Node> = ancestors.to_vec();
    let found = if siblings_too && let Some(parent) = ancestors.last() {
        let later = parent.children().iter().skip_while(|c| c.id() != node.id()).skip(1);
        later.into_iter().any(|sibling| any_matches(sibling, &mut path, &selectors))
    } else {
        false
    } || {
        path.push(node);
        let found = node.children().iter().any(|child| any_matches(child, &mut path, &selectors));
        path.pop();
        found
    };
    HAS_ANCHOR_ID.with(|anchor| anchor.set(saved));
    found
}

/// The selectors of a `:has()` argument, anchored, and whether one looks at later siblings.
fn has_selectors(argument: &str) -> (std::rc::Rc<Vec<Selector>>, bool) {
    let mut relative = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, c) in argument.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                relative.push(&argument[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    relative.push(&argument[start..]);
    let anchored: Vec<String> = relative.iter().map(|r| format!(":{HAS_ANCHOR} {}", r.trim())).collect();
    (inner_selectors(&anchored.join(", ")), relative.iter().any(|r| r.trim_start().starts_with(['+', '~'])))
}

/// Whether `node` or an element below it matches one of `selectors`.
fn any_matches<'a>(node: &'a Node, path: &mut Vec<&'a Node>, selectors: &[Selector]) -> bool {
    if !matches!(node.node_type(), NodeType::Element { .. }) || node.is_element(SHADOW_ROOT_TAG) {
        return false;
    }
    if selectors.iter().any(|s| matches_selector(node, path, s)) {
        return true;
    }
    path.push(node);
    let found = node.children().iter().any(|child| any_matches(child, path, selectors));
    path.pop();
    found
}

fn pseudo_class(node: &Node, ancestors: &[&Node], name: &str) -> bool {
    use crate::forms;
    // Only the name is case-insensitive; class names in an argument are not.
    let (head, argument) = match name.split_once('(') {
        Some((head, rest)) => (head, Some(rest.strip_suffix(')').unwrap_or(rest).trim())),
        None => (name, None),
    };
    let lowered;
    let head = if head.bytes().any(|b| b.is_ascii_uppercase()) {
        lowered = head.to_ascii_lowercase();
        lowered.as_str()
    } else {
        head
    };
    let NodeType::Element { tag_name: tag, .. } = node.node_type() else { return false };
    let one_of = |tags: &[&str]| tags.iter().any(|known| tag.eq_ignore_ascii_case(known));
    // The element's place among its siblings (those of its type), and how many there are.
    let position = |same_type: bool, from_end: bool| -> Option<(usize, usize)> {
        let (mut count, mut at) = (0, None);
        for child in siblings(node, ancestors.last()?) {
            if (!same_type || child.is_element(tag)) {
                if child.id() == node.id() {
                    at = Some(count);
                }
                count += 1;
            }
        }
        let index = at?;
        Some(if from_end { (count - index, count) } else { (index + 1, count) })
    };
    match head {
        "root" => node.is_element("html") && ancestors.iter().all(|a| a.is_element("#document")),
        "hover" | "active" | "focus" | "focus-visible" | "focus-within" => interaction_holds(head, node.id()),
        "link" | "any-link" => one_of(&["a", "area"]) && node.get_attribute("href").is_some(),
        "first-child" => position(false, false).is_some_and(|(i, _)| i == 1),
        "last-child" => position(false, true).is_some_and(|(i, _)| i == 1),
        "only-child" => position(false, false).is_some_and(|(_, n)| n == 1),
        "first-of-type" => position(true, false).is_some_and(|(i, _)| i == 1),
        "last-of-type" => position(true, true).is_some_and(|(i, _)| i == 1),
        "only-of-type" => position(true, false).is_some_and(|(_, n)| n == 1),
        "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
            let Some(formula) = argument.map(str::to_ascii_lowercase).and_then(|a| nth(a.split(" of ").next().unwrap_or(&a))) else { return false };
            position(head.ends_with("of-type"), head.contains("last")).is_some_and(|(i, _)| formula(i as i64))
        }
        "empty" => node.children().iter().all(|c| match c.node_type() {
            NodeType::Text(t) => t.is_empty(),
            NodeType::Comment(_) => true,
            NodeType::Element { .. } => c.is_element(SHADOW_ROOT_TAG),
        }),
        "checked" => node.get_attribute("checked").is_some() || node.get_attribute("selected").is_some(),
        "disabled" => forms::is_disabled(node, ancestors),
        "enabled" => one_of(&["input", "button", "select", "textarea", "fieldset", "option", "optgroup"]) && !forms::is_disabled(node, ancestors),
        "indeterminate" => forms::is_indeterminate(node, ancestors),
        "open" => one_of(&["details", "dialog"]) && node.get_attribute("open").is_some(),
        "in-range" => forms::in_range(node, ancestors) == Some(true),
        "out-of-range" => forms::in_range(node, ancestors) == Some(false),
        "required" => one_of(&["input", "select", "textarea"]) && node.get_attribute("required").is_some(),
        "optional" => one_of(&["input", "select", "textarea"]) && node.get_attribute("required").is_none(),
        "read-only" => !forms::is_editable(node, ancestors),
        "read-write" => forms::is_editable(node, ancestors),
        "placeholder-shown" => one_of(&["input", "textarea"]) && node.get_attribute("placeholder").is_some() && forms::value_of(node).is_empty(),
        "invalid" if one_of(&["form", "fieldset"]) => forms::holds_invalid(node, ancestors),
        "valid" if one_of(&["form", "fieldset"]) => !forms::holds_invalid(node, ancestors),
        "invalid" => forms::is_invalid(node, ancestors),
        "valid" => forms::is_candidate(node, ancestors) && !forms::is_invalid(node, ancestors),
        "popover-open" => node.get_attribute("data-celeris-popover").is_some(),
        "modal" => node.get_attribute("data-celeris-modal").is_some(),
        "state" => argument.is_some_and(|state| forms::has_state(node.id(), state)),
        "defined" | "scope" => true,
        "not" | "is" | "where" | "matches" | "-webkit-any" => {
            let Some(argument) = argument else { return false };
            let list = inner_selectors(argument);
            let any = list.iter().any(|selector| matches_selector(node, ancestors, selector));
            if head == "not" { !any } else { any }
        }
        "has" => argument.is_some_and(|argument| has(node, ancestors, argument)),
        HAS_ANCHOR => HAS_ANCHOR_ID.with(|anchor| anchor.get() == Some(node.id())),
        _ => false,
    }
}

/// `an+b`, `odd`, `even` or a number, as a test on 1-based positions.
fn nth(formula: &str) -> Option<Box<dyn Fn(i64) -> bool>> {
    let f = formula.replace(' ', "");
    let (a, b) = match f.as_str() {
        "odd" => (2, 1),
        "even" => (2, 0),
        _ => match f.split_once('n') {
            Some((a, b)) => {
                let a = match a {
                    "" | "+" => 1,
                    "-" => -1,
                    n => n.parse().ok()?,
                };
                let b = if b.is_empty() { 0 } else { b.trim_start_matches('+').parse().ok()? };
                (a, b)
            }
            None => (0, f.parse().ok()?),
        },
    };
    Some(Box::new(move |i: i64| {
        if a == 0 {
            i == b
        } else {
            let k = (i - b) / a;
            k >= 0 && (i - b) % a == 0
        }
    }))
}

pub(crate) fn matches_selector(node: &Node, ancestors: &[&Node], selector: &Selector) -> bool {
    matches_components(node, ancestors, &selector.components)
}

fn matches_components(node: &Node, ancestors: &[&Node], components: &[SelectorComponent]) -> bool {
    let split = components.iter().rposition(|c| {
        matches!(
            c,
            SelectorComponent::Descendant | SelectorComponent::Child | SelectorComponent::Adjacent | SelectorComponent::Sibling
        )
    });
    let right = split.map_or(components, |i| &components[i + 1..]);
    let simple = |c: &SelectorComponent| match c {
        SelectorComponent::PseudoClass(p) => pseudo_class(node, ancestors, p),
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
        SelectorComponent::Adjacent | SelectorComponent::Sibling => {
            let Some(parent) = ancestors.last() else { return false };
            let mut earlier = siblings(node, parent);
            earlier.truncate(earlier.iter().position(|c| c.id() == node.id()).unwrap_or(0));
            if components[split] == SelectorComponent::Adjacent {
                earlier = earlier.pop().into_iter().collect();
            }
            earlier.into_iter().any(|sibling| matches_components(sibling, ancestors, &components[..split]))
        }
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
            // The case-insensitivity flag (`i`) rides on the value as a marker character.
            let (value, ignore_case) = match value.strip_suffix('\u{1}') {
                Some(value) => (value, true),
                None => (value.as_str(), false),
            };
            node.get_attribute(name).is_some_and(|actual| {
                if ignore_case {
                    return attribute_value_matches(&actual.to_ascii_lowercase(), &value.to_ascii_lowercase());
                }
                attribute_value_matches(actual, value)
            })
        }
        _ => false,
    }
}

/// Whether an attribute's value satisfies one selector value (`=v`, `~=v`, `|=v`, `^=v`, `$=v`, `*=v`).
fn attribute_value_matches(actual: &str, value: &str) -> bool {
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
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_colour_scheme_media_feature_follows_the_flag() {
        let light = Media { width: 800.0, height: 600.0, dark: false };
        let dark = Media { dark: true, ..light };
        assert!(media_matches("(prefers-color-scheme: light)", &light));
        assert!(!media_matches("(prefers-color-scheme: dark)", &light));
        assert!(media_matches("(prefers-color-scheme: dark)", &dark));
        assert!(!media_matches("(prefers-color-scheme: light)", &dark));
    }

    use super::*;
    use crate::css::Value;

    #[test]
    fn selectors_weigh_what_their_arguments_do() {
        let weight = |text: &str| crate::css::parser::selector_of(text).unwrap().specificity;
        use crate::css::selector::Specificity;
        assert_eq!(weight(":where(#a .b)"), Specificity(0, 0, 0));
        assert_eq!(weight("p:not(.b, #a)"), Specificity(1, 0, 1));
        assert_eq!(weight("a:is(b, .c):hover"), Specificity(0, 2, 1));
        assert_eq!(weight("li:nth-child(2 of .c)::before"), Specificity(0, 2, 2));
        assert_eq!(weight("a:has(> #x)"), Specificity(1, 0, 1));
    }

    #[test]
    fn an_unknown_selector_drops_its_rule() {
        use crate::css::parser::valid_selectors;
        for good in ["a:hover, b::-webkit-scrollbar", ":is(:nonsense, p)", "::slotted(b)", "li:nth-child(2n + 1)", "A:HOVER", "a:not(.b, :focus)", "::view-transition-old(root)"] {
            assert!(valid_selectors(good), "{good}");
        }
        for bad in [":nonsense", "a, ::-moz-focus-inner", "a:not(:nonsense)", "a,", "a b)", "::before(x)", ""] {
            assert!(!valid_selectors(bad), "{bad}");
        }
        let sheet = crate::css::parser::CssParser::new("a, b:nope { color: red } p { color: blue } q { i:nope { color: red } b { color: red } }".into()).parse();
        assert_eq!(sheet.style_rules().len(), 3);
    }

    #[test]
    fn the_kept_rule_index_follows_the_media() {
        let dom = crate::html::parser::Parser::new("<p>hello</p>".into()).parse();
        let root = dom.root().expect("root").clone();
        let p = root.children()[0].children()[1].children()[0].id();
        let engine = StyleEngine::new(crate::css::parser::CssParser::new("@media (max-width: 500px) { b { top: 0 } p { color: red } } p { left: 0 } @media (min-width: 501px) { p { color: blue } }".into()).parse());
        let color = |width: f32| {
            let cascade = engine.cascade(&root, &Media { width, height: 600.0, dark: false });
            cascade[&p].iter().find(|d| d.property == "color").map(|d| d.value.css_text())
        };
        assert_eq!(color(400.0).as_deref(), Some("red"));
        assert_eq!(color(450.0).as_deref(), Some("red"));
        assert_eq!(color(800.0).as_deref(), Some("blue"));
        assert_eq!(color(500.0).as_deref(), Some("red"));
    }

    #[test]
    fn child_styles_use_compounds_ancestors_and_cascade() {
        let dom = crate::html::parser::Parser::new("<div class='parent'><p id='chosen' class='item'>hello</p><span class='item'>world</span></div>".into()).parse();
        let sheet = crate::css::parser::CssParser::new("div { color: blue } p.item { color: red } span.item { color: black } .parent > p { color: green } #chosen { color: white } p { color: yellow !important } .missing.item { display: none }".into()).parse();
        let styled = StyleEngine::new(sheet).apply_styles(&dom.root().expect("root").children()[0].children()[1]);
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
        let styled = StyleEngine::new(sheet).apply_styles(&dom.root().expect("root").children()[0].children()[1]);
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

#[cfg(test)]
mod pseudo_tests {
    use super::*;

    fn matched(css: &str, html: &str) -> Vec<String> {
        let dom = crate::html::parser::Parser::new(html.into()).parse();
        let root = dom.root().expect("root").clone();
        let sheet = crate::css::parser::CssParser::new(css.into()).parse();
        let cascade = StyleEngine::new(sheet).cascade(&root, &Media { width: 800.0, height: 600.0, dark: false });
        let mut out = Vec::new();
        fn walk(node: &Node, cascade: &Cascade, out: &mut Vec<String>) {
            if cascade.get(&node.id()).is_some_and(|d| d.iter().any(|d| d.property == "color")) {
                out.push(node.get_attribute("id").unwrap_or("?").to_string());
            }
            for child in node.children() {
                walk(child, cascade, out);
            }
        }
        walk(&root, &cascade, &mut out);
        out
    }

    #[test]
    fn parallel_cascade_matches_the_serial_one() {
        let mut html = String::from("<html><body>");
        for i in 0..400 {
            html.push_str(&format!(
                "<div class='card c{m}' id='d{i}'><p>t</p><span class='x'>a</span><ul><li>1</li><li>2</li></ul></div>",
                m = i % 7
            ));
        }
        html.push_str("</body></html>");
        let dom = crate::html::parser::Parser::new(html).parse();
        let root = dom.root().expect("root").clone();
        let sheet = crate::css::parser::CssParser::new(
            ".card p { color: red } .c3 > span { margin: 1px } li:nth-child(2) { padding: 2px }              span + ul { border: 1px solid } #d7 li::before { content: 'x' } div:not(.c1) li { color: blue }"
                .to_string(),
        )
        .parse();
        let engine = StyleEngine::new(sheet);
        let media = Media { width: 800.0, height: 600.0, dark: false };
        let serial = engine.cascade_with(&root, &media, false, &HashMap::new());
        let parallel = engine.cascade_with(&root, &media, true, &HashMap::new());
        assert!(serial.len() > 2000);
        assert_eq!(serial, parallel);
    }

    #[test]
    fn structural_and_negation_pseudo_classes_match() {
        let html = "<html><body><ul><li id='a'>1</li><li id='b' class='x'>2</li><li id='c'>3</li></ul><p id='d'></p></body></html>";
        assert_eq!(matched("li:first-child { color: red }", html), ["a"]);
        assert_eq!(matched("li:last-child { color: red }", html), ["c"]);
        assert_eq!(matched("li:nth-child(2n+1) { color: red }", html), ["a", "c"]);
        assert_eq!(matched("li:not(.x) { color: red }", html), ["a", "c"]);
        assert_eq!(matched("li:is(.x, #c) { color: red }", html), ["b", "c"]);
        assert_eq!(matched("p:empty { color: red }", html), ["d"]);
        assert!(matched("li:hover { color: red }", html).is_empty());
    }

    #[test]
    fn has_matches_relative_selectors_and_keeps_class_case() {
        let html = "<html><body><section id='s1'><h1 id='h1'>A</h1><p>x</p></section><section id='s2'><h1 id='h2'>B</h1></section><div id='d' class='Big'><span class='Inner'></span></div><em id='e'></em></body></html>";
        assert_eq!(matched("section:has(> h1 + *) { color: red }", html), ["s1"]);
        assert_eq!(matched("section:not(:has(>h1+*)) > h1 { color: red }", html), ["h2"]);
        assert_eq!(matched("div:has(.Inner) { color: red }", html), ["d"]);
        assert_eq!(matched("div:has(+ em) { color: red }", html), ["d"]);
        assert_eq!(matched("div:not(.Big) { color: red }", html), Vec::<String>::new());
        assert!(matched("div:has(.inner) { color: red }", html).is_empty());
        assert_eq!(matched("h1 + p { color: red } #d ~ em { color: red }", html), ["?", "e"]);
    }
}

#[cfg(test)]
mod mask_url_tests {
    use super::StyleEngine;
    use crate::css::parser::CssParser;
}

