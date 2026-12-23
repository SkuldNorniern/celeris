//! CSS rule types and structures

use super::selector::Selector;
use super::values::Value;

/// CSS rule types
#[derive(Clone, Debug, PartialEq)]
pub enum Rule {
    StyleRule {
        selectors: Vec<Selector>,
        declarations: Vec<Declaration>,
    },
    AtRule(AtRule),
}

/// At-rule types
#[derive(Clone, Debug, PartialEq)]
pub enum AtRule {
    Media {
        condition: String,
        rules: Vec<Box<Rule>>,
    },
    Keyframes {
        name: String,
        keyframes: Vec<Keyframe>,
    },
    FontFace {
        declarations: Vec<Declaration>,
    },
    Import {
        url: String,
    },
    Supports {
        condition: String,
        rules: Vec<Box<Rule>>,
    },
    /// `@container name (condition) { rules }`: applies where the nearest container matches.
    Container {
        name: Option<String>,
        condition: String,
        rules: Vec<Box<Rule>>,
    },
    /// A cascade layer block; an empty name is an anonymous layer.
    Layer {
        name: String,
        rules: Vec<Box<Rule>>,
    },
    /// `@layer a, b;`, fixing the layers' order before their rules appear.
    LayerOrder {
        names: Vec<String>,
    },
    /// A registered custom property; its `initial-value` applies where the
    /// property is not set.
    Property {
        name: String,
        declarations: Vec<Declaration>,
    },
}

/// CSS declaration (property-value pair)
#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub property: String,
    pub value: Value,
    pub important: bool, // For !important declarations
}

/// Keyframe rule for animations
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    pub selector: String, // "0%", "50%", "100%", "from", "to"
    pub declarations: Vec<Declaration>,
}

/// CSS stylesheet containing all rules
#[derive(Clone, Debug, Default)]
pub struct StyleSheet {
    rules: Vec<Rule>,
}

impl StyleSheet {
    pub fn new() -> Self {
        Self { rules: Vec::new() }
    }

    pub fn add_rule(&mut self, rule: Rule) {
        self.rules.push(rule);
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Get all style rules (filtering out at-rules)
    pub fn style_rules(&self) -> Vec<&Rule> {
        self.rules.iter().filter(|rule| matches!(rule, Rule::StyleRule { .. })).collect()
    }

    /// Get all at-rules
    pub fn at_rules(&self) -> Vec<&Rule> {
        self.rules.iter().filter(|rule| matches!(rule, Rule::AtRule(_))).collect()
    }

    /// Get media rules specifically
    pub fn media_rules(&self) -> Vec<&AtRule> {
        self.at_rules().iter().filter_map(|rule| {
            if let Rule::AtRule(at_rule) = rule {
                if matches!(at_rule, AtRule::Media { .. }) {
                    Some(at_rule)
                } else {
                    None
                }
            } else {
                None
            }
        }).collect()
    }

    /// Get keyframes rules
    pub fn keyframes_rules(&self) -> Vec<&AtRule> {
        self.at_rules().iter().filter_map(|rule| {
            if let Rule::AtRule(at_rule) = rule {
                if matches!(at_rule, AtRule::Keyframes { .. }) {
                    Some(at_rule)
                } else {
                    None
                }
            } else {
                None
            }
        }).collect()
    }
}

impl Declaration {
    pub fn new(property: String, value: Value) -> Self {
        Self {
            property,
            value,
            important: false,
        }
    }

    pub fn important(mut self, important: bool) -> Self {
        self.important = important;
        self
    }
}

impl Default for Declaration {
    fn default() -> Self {
        Self {
            property: String::new(),
            value: Value::None,
            important: false,
        }
    }
}






/// The rules as JSON for the page's CSSOM: each is `{"type", "selectorText",
/// "declarations": [[name, value]...]}` for a style rule, or `{"type",
/// "conditionText", "cssRules"}` for `@media`, `@supports` and `@layer`; other rules are
/// `{"type": 0}`.
pub fn rules_json(rules: &[Rule]) -> String {
    let items: Vec<String> = rules.iter().map(rule_json).collect();
    format!("[{}]", items.join(","))
}

fn rule_json(rule: &Rule) -> String {
    match rule {
        Rule::StyleRule { selectors, declarations } => {
            let selector = selectors.iter().map(crate::css::selector::Selector::text).collect::<Vec<_>>().join(", ");
            let declarations: Vec<String> = declarations
                .iter()
                .map(|d| format!("[{},{}]", json_text(&d.property), json_text(&d.value.css_text())))
                .collect();
            format!("{{\"type\":1,\"selectorText\":{},\"declarations\":[{}]}}", json_text(&selector), declarations.join(","))
        }
        Rule::AtRule(AtRule::Media { condition, rules }) => nested_json(4, condition, rules),
        Rule::AtRule(AtRule::Supports { condition, rules }) => nested_json(12, condition, rules),
        // `CSSRule.type` has no number for a layer; script reads 0.
        Rule::AtRule(AtRule::Layer { name, rules }) => nested_json(100, name, rules),
        _ => "{\"type\":0}".to_string(),
    }
}

fn nested_json(kind: u32, condition: &str, rules: &[Box<Rule>]) -> String {
    let inner: Vec<String> = rules.iter().map(|rule| rule_json(rule)).collect();
    format!("{{\"type\":{kind},\"conditionText\":{},\"cssRules\":[{}]}}", json_text(condition), inner.join(","))
}

/// A JSON string literal.
fn json_text(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\u{5c}' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
