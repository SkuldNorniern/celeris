//! Constraint validation for form controls: which controls are candidates, and which of them
//! fail `required`, `pattern`, `type=email|url|number`, `min` and `max`.

mod pattern;
pub mod submission;

use crate::dom::Node;
use crate::locale::Text;

/// The lower-cased `type` of an `<input>`, `text` when absent.
fn input_type(node: &Node) -> String {
    node.get_attribute("type").unwrap_or("text").trim().to_ascii_lowercase()
}

/// Whether the control takes part in constraint validation: a form control that is not
/// disabled, not read-only and not a button-like input.
pub fn is_candidate(node: &Node) -> bool {
    let Some(tag) = node.tag_name() else { return false };
    if node.get_attribute("disabled").is_some() {
        return false;
    }
    match tag.to_ascii_lowercase().as_str() {
        "textarea" => node.get_attribute("readonly").is_none(),
        "select" => true,
        "input" => match input_type(node).as_str() {
            "hidden" | "submit" | "reset" | "button" | "image" | "color" | "range" | "file" => false,
            _ => node.get_attribute("readonly").is_none(),
        },
        _ => false,
    }
}

/// Whether an element is an `<input>` whose value goes its own way once typed or set, leaving
/// its `value` attribute as it was.
pub fn keeps_typed_value(node: &Node) -> bool {
    node.is_element("input") && !matches!(input_type(node).as_str(), "hidden" | "submit" | "reset" | "button" | "image" | "checkbox" | "radio" | "file")
}

/// The value a control submits as its own: the text of a textarea, the `value` of an input, and
/// the value of the selected option of a select (the first option when none is marked selected).
pub fn value_of(node: &Node) -> String {
    match node.tag_name().map(str::to_ascii_lowercase).as_deref() {
        Some("textarea") => {
            let mut text = String::new();
            node.collect_text(&mut text);
            text
        }
        Some("select") => selected_option(node).map(option_value).unwrap_or_default(),
        _ => node.get_attribute("value").unwrap_or("").to_string(),
    }
}

fn options(select: &Node) -> Vec<&Node> {
    fn collect<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
        for child in node.children() {
            if child.is_element("option") {
                out.push(child);
            } else if child.is_element("optgroup") {
                collect(child, out);
            }
        }
    }
    let mut out = Vec::new();
    collect(select, &mut out);
    out
}

fn selected_option(select: &Node) -> Option<&Node> {
    let all = options(select);
    all.iter().copied().find(|o| o.get_attribute("selected").is_some()).or(all.first().copied())
}

/// An option's value: its `value` attribute, or its text with the spaces collapsed.
pub fn option_value(option: &Node) -> String {
    match option.get_attribute("value") {
        Some(v) => v.to_string(),
        None => {
            let mut text = String::new();
            option.collect_text(&mut text);
            text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
        }
    }
}

/// Whether the control fails one of its constraints. `ancestors` runs from the root down to the
/// parent. Controls that are not candidates never fail.
pub fn is_invalid(node: &Node, ancestors: &[&Node]) -> bool {
    invalid_reason(node, ancestors).is_some()
}

/// The constraint a control fails, as the message to show for it. None when it is valid.
pub fn invalid_reason(node: &Node, ancestors: &[&Node]) -> Option<Text> {
    if !is_candidate(node) {
        return None;
    }
    let tag = node.tag_name().map(str::to_ascii_lowercase).unwrap_or_default();
    if tag == "input" && matches!(input_type(node).as_str(), "checkbox" | "radio") {
        return (node.get_attribute("required").is_some() && !checked_in_group(node, ancestors)).then_some(Text::ValueMissing);
    }
    let value = value_of(node);
    if node.get_attribute("required").is_some() && value.is_empty() {
        return Some(Text::ValueMissing);
    }
    if value.is_empty() || tag == "select" {
        return None;
    }
    if tag == "input" {
        match input_type(node).as_str() {
            "email" => {
                let multiple = node.get_attribute("multiple").is_some();
                let addresses: Vec<&str> = if multiple { value.split(',').map(str::trim).collect() } else { vec![value.trim()] };
                if addresses.iter().any(|a| !valid_email(a)) {
                    return Some(Text::TypeMismatchEmail);
                }
            }
            "url" => {
                if !valid_url(value.trim()) {
                    return Some(Text::TypeMismatchUrl);
                }
            }
            "number" => {
                let Ok(n) = value.trim().parse::<f64>() else { return Some(Text::BadInput) };
                if !n.is_finite() {
                    return Some(Text::BadInput);
                }
                let bound = |name: &str| node.get_attribute(name).and_then(|v| v.trim().parse::<f64>().ok());
                if bound("min").is_some_and(|min| n < min) {
                    return Some(Text::RangeUnderflow);
                }
                if bound("max").is_some_and(|max| n > max) {
                    return Some(Text::RangeOverflow);
                }
            }
            _ => {}
        }
    }
    if let Some(pattern) = node.get_attribute("pattern") {
        if pattern::matches_whole(pattern, &value) == Some(false) {
            return Some(Text::PatternMismatch);
        }
    }
    None
}

/// A radio button's group (same `name` in the same form, or in the whole document when outside a
/// form) has a checked member. A checkbox is checked itself.
fn checked_in_group(node: &Node, ancestors: &[&Node]) -> bool {
    if node.get_attribute("checked").is_some() {
        return true;
    }
    let Some(name) = node.get_attribute("name").filter(|n| !n.is_empty()) else { return false };
    let scope = ancestors.iter().rev().find(|a| a.is_element("form")).or(ancestors.first()).copied().unwrap_or(node);
    let mut found = false;
    visit(scope, &mut |n| {
        if !found
            && n.is_element("input")
            && input_type(n) == "radio"
            && n.get_attribute("name") == Some(name)
            && n.get_attribute("checked").is_some()
        {
            found = true;
        }
    });
    found
}

fn visit(node: &Node, f: &mut dyn FnMut(&Node)) {
    for child in node.children().iter() {
        f(child);
        visit(child, f);
    }
}

fn valid_email(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else { return false };
    if local.is_empty() || domain.is_empty() || address.chars().any(|c| c.is_whitespace()) || domain.contains('@') {
        return false;
    }
    domain.split('.').all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'))
}

fn valid_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else { return false };
    scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && !rest.is_empty()
        && !url.chars().any(char::is_whitespace)
}

/// The path from `root` to the node with `id` (ancestors first, the node itself not included),
/// and the node found there.
fn path_to<'a>(node: &'a Node, id: usize, path: &mut Vec<&'a Node>) -> Option<&'a Node> {
    if node.id() == id {
        return Some(node);
    }
    path.push(node);
    for child in node.children().iter() {
        if let Some(found) = path_to(child, id, path) {
            return Some(found);
        }
    }
    path.pop();
    None
}

/// The validation message of the node with `id` in the tree at `root`, empty when it is valid.
pub fn validation_message_by_id(root: &Node, id: usize) -> String {
    let mut path = Vec::new();
    match path_to(root, id, &mut path).and_then(|target| invalid_reason(target, &path)) {
        Some(reason) => crate::locale::text(reason).to_string(),
        None => String::new(),
    }
}

/// Whether the node with `id` in the tree at `root` fails a constraint.
pub fn is_invalid_by_id(root: &Node, id: usize) -> bool {
    let mut path = Vec::new();
    match path_to(root, id, &mut path) {
        Some(target) => is_invalid(target, &path),
        None => false,
    }
}

/// The invalid controls a form would check on submit, in tree order. A form with `novalidate`
/// checks none.
pub fn invalid_controls(root: &Node, form: usize) -> Vec<usize> {
    let mut path = Vec::new();
    let Some(form_node) = path_to(root, form, &mut path) else { return Vec::new() };
    if form_node.get_attribute("novalidate").is_some() {
        return Vec::new();
    }
    let mut out = Vec::new();
    collect_invalid(form_node, &mut path, &mut out);
    out
}

fn collect_invalid<'a>(node: &'a Node, path: &mut Vec<&'a Node>, out: &mut Vec<usize>) {
    for child in node.children().iter() {
        if is_invalid(child, path) {
            out.push(child.id());
        }
        path.push(child);
        collect_invalid(child, path, out);
        path.pop();
    }
}
