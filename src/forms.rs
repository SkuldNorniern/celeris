//! Constraint validation for form controls: which controls are candidates, and which of them
//! fail `required`, `pattern`, `type`, `min`, `max`, `step` or a message of the page's own.

mod pattern;
pub mod submission;
pub mod values;

use std::cell::RefCell;
use std::collections::HashMap;

use crate::dom::Node;
use crate::locale::Text;

/// The lower-cased `type` of an `<input>`, `text` when absent.
fn input_type(node: &Node) -> String {
    node.get_attribute("type").unwrap_or("text").trim().to_ascii_lowercase()
}

/// What a control has that is not in the tree: the value it was written with, once its own value
/// went another way, and the message a page set with `setCustomValidity`.
#[derive(Default)]
struct Kept {
    default: Option<Option<String>>,
    message: String,
    /// What a custom element submits: names (none for the element's own) and values.
    entries: Vec<(Option<String>, String)>,
    /// The states a custom element gave itself, for `:state()`.
    states: Vec<String>,
}

thread_local! {
    static KEPT: RefCell<HashMap<usize, Kept>> = RefCell::default();
}

/// Notes the `value` attribute of a control whose value now differs from it.
pub fn note_default(id: usize, default: Option<String>) {
    KEPT.with_borrow_mut(|kept| kept.entry(id).or_default().default = Some(default));
}

/// Sets the message a page gives a control, empty for none. Whether that changed it.
pub fn set_message(id: usize, message: &str) -> bool {
    KEPT.with_borrow_mut(|kept| {
        if message.is_empty() && !kept.contains_key(&id) {
            return false;
        }
        let own = &mut kept.entry(id).or_default().message;
        let changed = own != message;
        *own = message.to_string();
        changed
    })
}

pub fn set_entries(id: usize, entries: Vec<(Option<String>, String)>) {
    KEPT.with_borrow_mut(|kept| kept.entry(id).or_default().entries = entries);
}

pub fn entries_of(id: usize) -> Vec<(Option<String>, String)> {
    KEPT.with_borrow(|kept| kept.get(&id).map(|own| own.entries.clone()).unwrap_or_default())
}

pub fn set_states(id: usize, states: Vec<String>) {
    KEPT.with_borrow_mut(|kept| kept.entry(id).or_default().states = states);
}

pub fn has_state(id: usize, state: &str) -> bool {
    KEPT.with_borrow(|kept| kept.get(&id).is_some_and(|own| own.states.iter().any(|one| one == state)))
}

/// Drops what is kept for controls of a page that is gone.
pub fn forget(ids: impl Iterator<Item = usize>) {
    KEPT.try_with(|kept| {
        let mut kept = kept.borrow_mut();
        ids.for_each(|id| drop(kept.remove(&id)));
    })
    .ok();
}

/// Whether the control is disabled, by itself or by a `<fieldset>` around it whose first legend
/// it is not in.
pub fn is_disabled(node: &Node, ancestors: &[&Node]) -> bool {
    let Some(tag) = node.tag_name().map(str::to_ascii_lowercase) else { return false };
    let own = node.get_attribute("disabled").is_some();
    match tag.as_str() {
        "option" => own || ancestors.last().is_some_and(|parent| parent.is_element("optgroup") && parent.get_attribute("disabled").is_some()),
        "optgroup" => own,
        "input" | "button" | "select" | "textarea" | "fieldset" => {
            own || ancestors.iter().enumerate().any(|(i, around)| {
                around.is_element("fieldset") && around.get_attribute("disabled").is_some() && {
                    let first = around.children().iter().find(|child| child.is_element("legend"));
                    !(first.is_some() && ancestors.get(i + 1).map(|below| below.id()) == first.map(Node::id))
                }
            })
        }
        _ => false,
    }
}

/// Whether what the control holds can be changed by typing or picking.
pub fn is_editable(node: &Node, ancestors: &[&Node]) -> bool {
    let typed = match node.tag_name().map(str::to_ascii_lowercase).as_deref() {
        Some("textarea") => true,
        Some("input") => takes_read_only(&input_type(node)),
        _ => {
            let own = std::iter::once(node).chain(ancestors.iter().rev().copied()).find_map(|n| n.get_attribute("contenteditable"));
            return own.is_some_and(|value| !value.eq_ignore_ascii_case("false"));
        }
    };
    typed && node.get_attribute("readonly").is_none() && !is_disabled(node, ancestors)
}

/// The input types `readonly` means something for.
fn takes_read_only(kind: &str) -> bool {
    !matches!(kind, "hidden" | "submit" | "reset" | "button" | "image" | "color" | "range" | "file" | "checkbox" | "radio")
}

/// Whether the control takes part in constraint validation: one that is not disabled, not
/// read-only, not in a `<datalist>` and not a plain button.
pub fn is_candidate(node: &Node, ancestors: &[&Node]) -> bool {
    let Some(tag) = node.tag_name() else { return false };
    let read_only = || node.get_attribute("readonly").is_some();
    let takes_part = match tag.to_ascii_lowercase().as_str() {
        "textarea" => !read_only(),
        "select" => true,
        "button" => !node.get_attribute("type").is_some_and(|kind| matches!(kind.to_ascii_lowercase().as_str(), "button" | "reset")),
        "input" => {
            let kind = input_type(node);
            !matches!(kind.as_str(), "hidden" | "reset" | "button") && !(takes_read_only(&kind) && read_only())
        }
        _ => false,
    };
    takes_part && !is_disabled(node, ancestors) && !ancestors.iter().any(|around| around.is_element("datalist"))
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

/// The value a page reads from an `<input>`.
pub fn input_value(node: &Node) -> String {
    let held = node.get_attribute("value");
    match (held, input_type(node).as_str()) {
        (None, "checkbox" | "radio") => "on".to_string(),
        (held, _) => values::cleaned(node, held.unwrap_or("")),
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

/// The constraints a control fails, a bit for each flag of the page's `ValidityState`.
pub mod fault {
    pub const VALUE_MISSING: u32 = 1;
    pub const TYPE_MISMATCH: u32 = 2;
    pub const PATTERN_MISMATCH: u32 = 4;
    pub const RANGE_UNDERFLOW: u32 = 32;
    pub const RANGE_OVERFLOW: u32 = 64;
    pub const STEP_MISMATCH: u32 = 128;
    pub const BAD_INPUT: u32 = 256;
    pub const CUSTOM_ERROR: u32 = 512;
}

/// Whether the control fails one of its constraints. `ancestors` runs from the root down to the
/// parent. Controls that are not candidates never fail.
pub fn is_invalid(node: &Node, ancestors: &[&Node]) -> bool {
    is_candidate(node, ancestors) && faults(node, ancestors) != 0
}

/// Every constraint the control fails, as `fault` bits.
pub fn faults(node: &Node, ancestors: &[&Node]) -> u32 {
    let mut found = 0;
    if KEPT.with_borrow(|kept| kept.get(&node.id()).is_some_and(|own| !own.message.is_empty())) {
        found |= fault::CUSTOM_ERROR;
    }
    if !is_candidate(node, ancestors) {
        return found;
    }
    let tag = node.tag_name().map(str::to_ascii_lowercase).unwrap_or_default();
    let required = node.get_attribute("required").is_some();
    let kind = if tag == "input" { input_type(node) } else { String::new() };
    match kind.as_str() {
        "checkbox" | "radio" => {
            if required && !checked_in_group(node, ancestors) {
                found |= fault::VALUE_MISSING;
            }
            return found;
        }
        "submit" | "image" | "range" | "color" | "file" => return found,
        _ if tag == "button" => return found,
        _ => {}
    }
    let held = value_of(node);
    let value = if tag == "input" { values::cleaned(node, &held) } else { held.clone() };
    if value.is_empty() {
        if required {
            found |= fault::VALUE_MISSING;
        }
        if values::is_counted(&kind) && !held.trim().is_empty() {
            found |= fault::BAD_INPUT;
        }
        return found;
    }
    match kind.as_str() {
        "email" => {
            let multiple = node.get_attribute("multiple").is_some();
            let addresses: Vec<&str> = if multiple { value.split(',').map(str::trim).collect() } else { vec![&value] };
            if addresses.iter().any(|a| !valid_email(a)) {
                found |= fault::TYPE_MISMATCH;
            }
        }
        "url" if crate::url::Url::parse(&value).is_err() => found |= fault::TYPE_MISMATCH,
        kind if values::is_counted(kind) => {
            let n = values::reads_as(kind, &value).unwrap_or_default();
            let (min, max) = values::limits(node, kind);
            if min.is_some_and(|min| n < min) {
                found |= fault::RANGE_UNDERFLOW;
            }
            if max.is_some_and(|max| n > max) {
                found |= fault::RANGE_OVERFLOW;
            }
            // The control's own first value is where its steps start, so only another can be off them.
            let default = KEPT.with_borrow(|kept| kept.get(&node.id()).and_then(|own| own.default.clone()));
            if default.is_some_and(|default| values::off_step(node, kind, n, default.as_deref())) || node.get_attribute("min").is_some() && values::off_step(node, kind, n, None) {
                found |= fault::STEP_MISMATCH;
            }
            return found;
        }
        _ => {}
    }
    if tag != "input" {
        return found;
    }
    if let Some(pattern) = node.get_attribute("pattern")
        && pattern::matches_whole(pattern, &value) == Some(false)
    {
        found |= fault::PATTERN_MISMATCH;
    }
    found
}

/// Whether the control has a value between its limits. None when it has no limits.
pub fn in_range(node: &Node, ancestors: &[&Node]) -> Option<bool> {
    let kind = input_type(node);
    if !node.is_element("input") || !values::is_counted(&kind) || !is_candidate(node, ancestors) {
        return None;
    }
    let (min, max) = values::limits(node, &kind);
    if min.is_none() && max.is_none() {
        return None;
    }
    Some(faults(node, ancestors) & (fault::RANGE_UNDERFLOW | fault::RANGE_OVERFLOW) == 0)
}

/// The message to show for a control's faults, in the page's language.
fn message(node: &Node, ancestors: &[&Node]) -> String {
    if !is_candidate(node, ancestors) {
        return String::new();
    }
    let found = faults(node, ancestors);
    if found & fault::CUSTOM_ERROR != 0 {
        return KEPT.with_borrow(|kept| kept.get(&node.id()).map(|own| own.message.clone()).unwrap_or_default());
    }
    let key = match found {
        0 => return String::new(),
        f if f & fault::BAD_INPUT != 0 => if input_type(node) == "number" { Text::BadInput } else { Text::BadValue },
        f if f & fault::VALUE_MISSING != 0 => Text::ValueMissing,
        f if f & fault::TYPE_MISMATCH != 0 => if input_type(node) == "email" { Text::TypeMismatchEmail } else { Text::TypeMismatchUrl },
        f if f & fault::RANGE_UNDERFLOW != 0 => Text::RangeUnderflow,
        f if f & fault::RANGE_OVERFLOW != 0 => Text::RangeOverflow,
        f if f & fault::PATTERN_MISMATCH != 0 => Text::PatternMismatch,
        _ => Text::BadValue,
    };
    crate::locale::text(key).to_string()
}

/// Whether the control's state is undecided: a progress bar without a value, or a radio group with
/// nothing picked.
pub fn is_indeterminate(node: &Node, ancestors: &[&Node]) -> bool {
    if node.is_element("progress") {
        return node.get_attribute("value").is_none();
    }
    node.is_element("input") && input_type(node) == "radio" && !checked_in_group(node, ancestors)
}

/// Whether a form or fieldset holds a control that fails.
pub fn holds_invalid(node: &Node, ancestors: &[&Node]) -> bool {
    let mut path: Vec<&Node> = ancestors.to_vec();
    path.push(node);
    let mut out = Vec::new();
    collect_invalid(node, &mut path, &mut out);
    !out.is_empty()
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
    if local.is_empty() || !local.chars().all(|c| c.is_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c)) || domain.is_empty() || address.chars().any(|c| c.is_whitespace()) || domain.contains('@') {
        return false;
    }
    domain.split('.').all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'))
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

/// What a page asks a control: its faults, whether it is checked at all, and its message.
pub struct Verdict {
    pub faults: u32,
    pub candidate: bool,
    pub message: String,
}

pub fn verdict(node: &Node, ancestors: &[&Node]) -> Verdict {
    Verdict { faults: faults(node, ancestors), candidate: is_candidate(node, ancestors), message: message(node, ancestors) }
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
