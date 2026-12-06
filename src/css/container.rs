//! Container queries: `@container` conditions, evaluated against the laid-out size of the
//! nearest ancestor container (`container-type` and `container-name` select it).

/// The size of a box that establishes a query container: its content box.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerBox {
    pub name: Option<String>,
    /// `container-type: size`: the block size can be queried too. `inline-size` queries only width.
    pub queries_height: bool,
    pub width: f32,
    pub height: f32,
}

/// One `@container` a rule sits inside: its optional name and its condition text.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerCondition {
    pub name: Option<String>,
    pub condition: String,
}

/// Splits an `@container` prelude into its optional container name and its condition.
/// `sidebar (min-width: 400px)` names the container `sidebar`; `(width > 4px)` names none.
pub fn split_prelude(prelude: &str) -> (Option<String>, String) {
    let prelude = prelude.trim();
    let word_end = prelude.find(|c: char| c.is_whitespace() || c == '(').unwrap_or(prelude.len());
    let word = &prelude[..word_end];
    let is_keyword = matches!(word.to_ascii_lowercase().as_str(), "not" | "and" | "or" | "");
    if !is_keyword && word_end < prelude.len() && prelude[word_end..].trim_start().starts_with('(') {
        return (Some(word.to_string()), prelude[word_end..].trim().to_string());
    }
    (None, prelude.to_string())
}

/// Whether a container condition holds for the container `container`.
pub fn holds(condition: &str, container: &ContainerBox) -> bool {
    parse_or(condition.trim(), container)
}

/// Lengths a query can compare against, in CSS pixels. Viewport units and percentages are not
/// meaningful inside a container query here, so they never hold.
fn length(text: &str) -> Option<f32> {
    let text = text.trim();
    if text == "0" {
        return Some(0.0);
    }
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+')).unwrap_or(text.len());
    let number: f32 = text[..split].parse().ok()?;
    let px = match text[split..].to_ascii_lowercase().as_str() {
        "px" => 1.0,
        "em" | "rem" => 16.0,
        "lh" => 19.2,
        "ch" => 8.0,
        _ => return None,
    };
    Some(number * px)
}

/// `a or b`, split at the top level.
fn parse_or(text: &str, container: &ContainerBox) -> bool {
    let parts = split_top(text, "or");
    if parts.len() > 1 {
        return parts.iter().any(|part| parse_and(part, container));
    }
    parse_and(text, container)
}

fn parse_and(text: &str, container: &ContainerBox) -> bool {
    let parts = split_top(text, "and");
    if parts.len() > 1 {
        return parts.iter().all(|part| parse_not(part, container));
    }
    parse_not(text, container)
}

fn parse_not(text: &str, container: &ContainerBox) -> bool {
    let text = text.trim();
    if text.len() > 3 && text[..3].eq_ignore_ascii_case("not") && text[3..].starts_with(|c: char| c.is_whitespace() || c == '(') {
        return !parse_atom(text[3..].trim(), container);
    }
    parse_atom(text, container)
}

/// A parenthesized condition or feature.
fn parse_atom(text: &str, container: &ContainerBox) -> bool {
    let text = text.trim();
    let Some(inner) = text.strip_prefix('(') else { return false };
    if matching_close(text) != Some(text.len() - 1) {
        return false;
    }
    let inner = inner[..inner.len() - 1].trim();
    let nested = inner.starts_with('(') || inner.to_ascii_lowercase().starts_with("not ") || split_top(inner, "and").len() > 1 || split_top(inner, "or").len() > 1;
    if nested {
        return parse_or(inner, container);
    }
    feature(inner, container)
}

/// The index of the `)` closing the `(` at the start of `text`.
fn matching_close(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Splits `text` at the keyword `word` where it stands at the top level (outside parentheses).
fn split_top<'a>(text: &'a str, word: &str) -> Vec<&'a str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        if depth == 0 && index > 0 && bytes[index - 1].is_ascii_whitespace() && index + word.len() <= bytes.len() {
            let after = index + word.len();
            let boundary = after == bytes.len() || bytes[after].is_ascii_whitespace() || bytes[after] == b'(';
            if boundary && text[index..after].eq_ignore_ascii_case(word) {
                parts.push(text[start..index - 1].trim());
                start = after;
                index = after;
                continue;
            }
        }
        index += 1;
    }
    if parts.is_empty() {
        return vec![text];
    }
    parts.push(text[start..].trim());
    parts
}

#[derive(Clone, Copy, PartialEq)]
enum Relation {
    Less,
    LessEqual,
    Equal,
    GreaterEqual,
    Greater,
}

impl Relation {
    fn flipped(self) -> Relation {
        match self {
            Relation::Less => Relation::Greater,
            Relation::LessEqual => Relation::GreaterEqual,
            Relation::Equal => Relation::Equal,
            Relation::GreaterEqual => Relation::LessEqual,
            Relation::Greater => Relation::Less,
        }
    }

    fn holds(self, left: f32, right: f32) -> bool {
        match self {
            Relation::Less => left < right,
            Relation::LessEqual => left <= right,
            Relation::Equal => left == right,
            Relation::GreaterEqual => left >= right,
            Relation::Greater => left > right,
        }
    }
}

/// The size a feature name reads: `(axis, is_height)`, or None for an unknown name.
fn axis_of(name: &str) -> Option<bool> {
    match name {
        "width" | "inline-size" | "min-width" | "max-width" | "min-inline-size" | "max-inline-size" => Some(false),
        "height" | "block-size" | "min-height" | "max-height" | "min-block-size" | "max-block-size" => Some(true),
        _ => None,
    }
}

fn size_on(container: &ContainerBox, height: bool) -> Option<f32> {
    if height {
        container.queries_height.then_some(container.height)
    } else {
        Some(container.width)
    }
}

/// One feature: `(min-width: 4px)`, `(width > 4px)`, `(4px <= width < 9px)`, or `(width)` (not supported).
fn feature(text: &str, container: &ContainerBox) -> bool {
    let text = text.trim();
    if let Some((name, value)) = text.split_once(':') {
        let name = name.trim().to_ascii_lowercase();
        let Some(height) = axis_of(&name) else { return false };
        let Some(value) = length(value) else { return false };
        let Some(actual) = size_on(container, height) else { return false };
        let relation = if name.starts_with("min-") {
            Relation::GreaterEqual
        } else if name.starts_with("max-") {
            Relation::LessEqual
        } else {
            Relation::Equal
        };
        return relation.holds(actual, value);
    }
    range(text, container)
}

/// A range feature: one comparison (`width > 4px`, `4px < width`) or two (`4px <= width < 9px`).
fn range(text: &str, container: &ContainerBox) -> bool {
    // Split into operands and operators in order.
    let mut operands = Vec::new();
    let mut operators = Vec::new();
    let mut rest = text;
    loop {
        match find_operator(rest) {
            Some((at, relation, width)) => {
                operands.push(rest[..at].trim());
                operators.push(relation);
                rest = &rest[at + width..];
            }
            None => {
                operands.push(rest.trim());
                break;
            }
        }
    }
    match (operands.as_slice(), operators.as_slice()) {
        ([x, y], [relation]) => {
            // The feature name on either side: `width > 4px` or `4px < width`.
            if let Some(height) = axis_of(&x.to_ascii_lowercase()) {
                let Some(actual) = size_on(container, height) else { return false };
                let Some(value) = length(y) else { return false };
                relation.holds(actual, value)
            } else if let Some(height) = axis_of(&y.to_ascii_lowercase()) {
                let Some(actual) = size_on(container, height) else { return false };
                let Some(value) = length(x) else { return false };
                relation.flipped().holds(actual, value)
            } else {
                false
            }
        }
        ([a, name, b], [first, second]) => {
            let Some(height) = axis_of(&name.to_ascii_lowercase()) else { return false };
            let Some(actual) = size_on(container, height) else { return false };
            let (Some(low), Some(high)) = (length(a), length(b)) else { return false };
            first.flipped().holds(actual, low) && second.holds(actual, high)
        }
        _ => false,
    }
}

/// Where the first comparison operator in `text` is, its relation and its width.
fn find_operator(text: &str) -> Option<(usize, Relation, usize)> {
    let bytes = text.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        let next = bytes.get(index + 1).copied();
        match (byte, next) {
            (b'<', Some(b'=')) => return Some((index, Relation::LessEqual, 2)),
            (b'>', Some(b'=')) => return Some((index, Relation::GreaterEqual, 2)),
            (b'<', _) => return Some((index, Relation::Less, 1)),
            (b'>', _) => return Some((index, Relation::Greater, 1)),
            (b'=', _) => return Some((index, Relation::Equal, 1)),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_of(width: f32, height: f32) -> ContainerBox {
        ContainerBox { name: None, queries_height: true, width, height }
    }

    #[test]
    fn size_features_compare_in_every_form() {
        let c = box_of(500.0, 300.0);
        assert!(holds("(min-width: 400px)", &c));
        assert!(!holds("(min-width: 600px)", &c));
        assert!(holds("(max-width: 500px)", &c));
        assert!(holds("(width > 4px)", &c));
        assert!(holds("(width >= 500px)", &c));
        assert!(!holds("(width < 500px)", &c));
        assert!(holds("(400px <= width)", &c));
        assert!(holds("(400px <= width <= 600px)", &c));
        assert!(!holds("(600px <= width <= 700px)", &c));
        assert!(holds("(height: 300px)", &c));
        assert!(holds("(min-height: 1lh)", &c));
    }

    #[test]
    fn logical_operators_and_nesting() {
        let c = box_of(500.0, 300.0);
        assert!(holds("(min-width: 400px) and (max-width: 600px)", &c));
        assert!(!holds("(min-width: 400px) and (max-width: 450px)", &c));
        assert!(holds("(min-width: 900px) or (height > 100px)", &c));
        assert!(holds("not (min-width: 900px)", &c));
        assert!(!holds("not (min-width: 400px)", &c));
        assert!(holds("((min-width: 900px) or (max-width: 600px)) and (height > 1px)", &c));
    }

    #[test]
    fn height_needs_size_containment_and_units_must_be_known() {
        let inline_only = ContainerBox { name: None, queries_height: false, width: 500.0, height: 300.0 };
        assert!(!holds("(min-height: 100px)", &inline_only));
        assert!(holds("(min-width: 100px)", &inline_only));
        assert!(!holds("(min-width: 50%)", &box_of(500.0, 300.0)), "percentages do not resolve here");
        assert!(!holds("(min-width: 10vw)", &box_of(500.0, 300.0)));
    }

    #[test]
    fn prelude_names_the_container() {
        assert_eq!(split_prelude("sidebar (min-width: 400px)"), (Some("sidebar".to_string()), "(min-width: 400px)".to_string()));
        assert_eq!(split_prelude("(min-width: 400px)"), (None, "(min-width: 400px)".to_string()));
        assert_eq!(split_prelude("not (min-width: 400px)"), (None, "not (min-width: 400px)".to_string()));
    }
}
