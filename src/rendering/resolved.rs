//! The values `getComputedStyle` reports: what the layout uses, as CSS text.

use super::computed::{self, Display, Len, LineHeight, Position, Style};
use super::{Color, LayoutService, flow};
use crate::css::values::{Unit, Value};
use crate::dom::Node;
use std::rc::Rc;

const INHERITED: &[&str] = &[
    "border-collapse", "caption-side", "color-scheme", "cursor", "direction", "empty-cells", "fill", "font-feature-settings", "font-stretch",
    "font-variant", "hyphens", "line-break", "list-style-image", "list-style-position", "list-style-type", "overflow-wrap", "pointer-events",
    "quotes", "stroke", "tab-size", "text-align", "text-indent", "text-rendering", "text-shadow", "text-transform", "user-select", "visibility",
    "-webkit-font-smoothing", "-webkit-user-select", "white-space", "word-break", "word-spacing", "word-wrap", "writing-mode",
];
/// Elements that show something of their own, so they have a size even inline.
const REPLACED: &[&str] = &["img", "svg", "video", "canvas", "iframe", "input", "select", "textarea", "button", "object", "embed", "audio"];
const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];

/// The computed style of an element, and its parent.
#[derive(Clone)]
pub(super) struct Resolved {
    style: Rc<Style>,
    parent: Option<usize>,
    replaced: bool,
}

/// Text being put together for `innerText`.
#[derive(Default)]
struct Reading {
    text: String,
    /// Line breaks and a space to put before the next text.
    breaks: usize,
    space: bool,
}

impl Reading {
    fn line(&mut self, count: usize) {
        self.space = false;
        if !self.text.is_empty() {
            self.breaks = self.breaks.max(count);
        }
    }

    fn put(&mut self, text: &str) {
        if self.breaks > 0 {
            self.text.extend(std::iter::repeat_n('\n', std::mem::take(&mut self.breaks)));
        } else if std::mem::take(&mut self.space) {
            self.text.push(' ');
        }
        self.space = false;
        self.text.push_str(text);
    }
}

fn read(node: &Node, parent: &Rc<Style>, cascade: &crate::css::style::Cascade, viewport: computed::Viewport, out: &mut Reading) {
    let tag = match node.node_type() {
        crate::dom::NodeType::Text(text) => {
            if !parent.visible {
                return;
            }
            let shown = match parent.uppercase {
                Some(true) => text.to_uppercase(),
                Some(false) => text.to_lowercase(),
                None => text.clone(),
            };
            if parent.pre {
                if !shown.is_empty() {
                    out.put(&shown);
                }
                return;
            }
            let blank = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
            if shown.starts_with(blank) {
                out.space = !out.text.is_empty() && out.breaks == 0 && !out.text.ends_with(['\n', '\t']);
            }
            let words = shown.split(blank).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
            if !words.is_empty() {
                out.put(&words);
                out.space = shown.ends_with(blank);
            }
            return;
        }
        crate::dom::NodeType::Element { tag_name, .. } => tag_name.to_ascii_lowercase(),
        _ => return,
    };
    if tag == super::shadow::SHADOW_ROOT_TAG || matches!(tag.as_str(), "input" | "textarea" | "select" | "video" | "audio" | "canvas" | "iframe" | "svg" | "object") {
        return;
    }
    if tag == "br" {
        out.space = false;
        let before = std::mem::take(&mut out.breaks);
        out.text.extend(std::iter::repeat_n('\n', before + 1));
        return;
    }
    let own = cascade.get(&node.id()).map_or(&[][..], |own| own.as_slice());
    let style = Rc::new(computed::compute(node, own, parent, viewport));
    if style.display == Display::None {
        return;
    }
    let block = !style.display.is_inline_level() && !matches!(style.display, Display::Contents | Display::TableCell | Display::TableRow);
    let lines = if tag == "p" { 2 } else { 1 };
    if block {
        out.line(lines);
    }
    for child in super::flow::shown(node) {
        read(child, &style, cascade, viewport, out);
    }
    match style.display {
        Display::TableCell => {
            out.space = false;
            out.text.push('\t');
        }
        Display::TableRow => {
            let end = out.text.trim_end_matches('\t').len();
            out.text.truncate(end);
            out.line(1);
        }
        _ if block => out.line(lines),
        _ => {}
    }
}

impl LayoutService {
    /// A property of an element as `getComputedStyle` reports it. `None` when the element is not in the
    /// page or the property has its initial value.
    pub fn resolved_text(&self, node: usize, property: &str) -> Option<String> {
        let own = self.resolved(node)?;
        let style = &*own.style;
        if property.starts_with("--") {
            return style.vars.get(property).map(Value::css_text);
        }
        if let Some(text) = self.side_text(node, &own, property) {
            return Some(text);
        }
        let parent = || own.parent.and_then(|id| self.resolved(id));
        Some(match property {
            "display" => {
                let inside = parent().is_some_and(|p| p.style.display.is_flex() || p.style.display.is_grid());
                let block = inside || style.float || matches!(style.position, Position::Absolute | Position::Fixed) || own.parent.is_none();
                self.display_text(node, style.display, block)
            }
            "position" => match style.position {
                Position::Static => "static",
                Position::Relative => "relative",
                Position::Absolute => "absolute",
                Position::Fixed => "fixed",
                Position::Sticky => "sticky",
            }
            .into(),
            "float" => if !style.float { "none" } else if style.float_right { "right" } else { "left" }.into(),
            "box-sizing" => if style.border_box { "border-box" } else { "content-box" }.into(),
            "color" => colour(style.color),
            "background-color" => colour(style.background?),
            "opacity" => number(style.opacity),
            "z-index" => style.z_index?.to_string(),
            "font-size" => px(style.font_size),
            "font-weight" => style.weight.to_string(),
            "font-style" => if style.italic { "italic" } else { "normal" }.into(),
            "font-family" => {
                let quoted = |f: &String| if f.contains(' ') && !f.starts_with(['"', '\'']) { format!("\"{f}\"") } else { f.clone() };
                style.families.iter().map(quoted).collect::<Vec<_>>().join(", ")
            }
            "line-height" => match style.line_height {
                LineHeight::Normal => return None,
                LineHeight::Factor(factor) => px(factor * style.font_size),
                LineHeight::Px(size) => px(size),
            },
            "letter-spacing" => if style.tracking == 0.0 { "normal".into() } else { px(style.tracking) },
            "width" | "height" => self.size_text(node, &own, property == "width"),
            "min-width" | "min-height" => {
                let len = if property == "min-width" { style.min_width } else { style.min_height };
                let item = || parent().is_some_and(|p| p.style.display.is_flex() || p.style.display.is_grid());
                if len.is_auto() && !item() { "0px".into() } else { length(len) }
            }
            "max-width" | "max-height" => {
                let len = if property == "max-width" { style.max_width } else { style.max_height };
                if len.is_auto() { "none".into() } else { length(len) }
            }
            "transform" => {
                if style.transform_ops.is_empty() {
                    return None;
                }
                let relative = style.transform_ops.iter().any(|op| matches!(op, computed::TransformOp::Translate(x, y) if x.has_percent() || y.has_percent()));
                let [_, _, w, h] = if relative { self.element_box(node).unwrap_or_default() } else { [0.0; 4] };
                let matrix = flow::functions_matrix(style, w / self.zoom(), h / self.zoom());
                format!("matrix({})", matrix.map(number).join(", "))
            }
            "row-gap" | "column-gap" => {
                let gap = if property == "row-gap" { style.row_gap } else { style.column_gap };
                if gap == 0.0 { "normal".into() } else { px(gap) }
            }
            "gap" => match (style.row_gap, style.column_gap) {
                (0.0, 0.0) => "normal".into(),
                (row, column) if row == column => px(row),
                (row, column) => format!("{} {}", px(row), px(column)),
            },
            "flex-direction" => match (style.column, style.reverse) {
                (false, false) => "row",
                (false, true) => "row-reverse",
                (true, false) => "column",
                (true, true) => "column-reverse",
            }
            .into(),
            "flex-grow" => number(style.grow),
            "flex-shrink" => number(style.shrink),
            "flex-basis" => length(style.basis),
            "order" => style.order.to_string(),
            "overflow" | "overflow-x" | "overflow-y" => self.overflow_text(node, property)?,
            _ => {
                if let Some((shorthand, part)) = timing(property) {
                    let whole = || self.declared_text(node, shorthand).map(|text| times(&text, part));
                    return self.declared_text(node, property).or_else(whole);
                }
                return self.declared_text(node, property);
            }
        })
    }

    /// The style of an element as the page's rules are now; it needs no layout.
    /// An element's text as it reads on the page: nothing hidden, spaces as shown, a line for each
    /// block. None when the element is not shown itself.
    pub fn inner_text(&self, node: usize) -> Option<String> {
        let own = self.resolved(node)?;
        if own.style.display == Display::None {
            return None;
        }
        let root = self.root.borrow();
        let mut path = Vec::new();
        path_to(&root, node, &mut path);
        let media = self.media();
        let viewport = computed::Viewport { width: media.width, height: media.height };
        let cascade = self.cascade.borrow();
        let mut out = Reading::default();
        computed::with_quirks(self.quirks.get(), || {
            for child in path.first()?.children() {
                read(child, &own.style, &cascade, viewport, &mut out);
            }
            Some(())
        });
        Some(out.text)
    }

    fn resolved(&self, node: usize) -> Option<Resolved> {
        self.freshen_cascade();
        if let Some(found) = self.resolved.borrow().get(&node) {
            return Some(found.clone());
        }
        let root = self.root.borrow();
        let mut path = Vec::new();
        if !path_to(&root, node, &mut path) {
            return None;
        }
        let media = self.media();
        let viewport = computed::Viewport { width: media.width, height: media.height };
        let cascade = self.cascade.borrow();
        let mut resolved = self.resolved.borrow_mut();
        let mut parent: Option<(usize, Rc<Style>)> = None;
        computed::set_rem(None);
        computed::with_quirks(self.quirks.get(), || {
            for at in path.iter().rev().filter(|at| !at.is_element("#document") && !at.is_element(super::shadow::SHADOW_ROOT_TAG)) {
                let entry = resolved.entry(at.id()).or_insert_with(|| {
                    let own = cascade.get(&at.id()).map_or(&[][..], |own| own.as_slice());
                    let above = parent.as_ref().map(|(_, style)| Rc::clone(style)).unwrap_or_else(|| Rc::new(Style::initial()));
                    Resolved {
                        style: Rc::new(computed::compute(at, own, &above, viewport)),
                        parent: parent.as_ref().map(|(id, _)| *id),
                        replaced: at.tag_name().is_some_and(|tag| REPLACED.iter().any(|r| tag.eq_ignore_ascii_case(r))),
                    }
                });
                if parent.is_none() {
                    computed::set_rem(Some(entry.style.font_size));
                }
                parent = Some((at.id(), Rc::clone(&entry.style)));
            }
        });
        resolved.get(&node).cloned()
    }

    /// The text of what the rules declare for a property that inherits by its name alone.
    fn declared_text(&self, node: usize, property: &str) -> Option<String> {
        let inherits = INHERITED.contains(&property);
        let mut at = node;
        loop {
            let own = self.resolved(at)?;
            let value = self.cascade_value(at, property).map(|value| computed::substitute(&value, &own.style.vars, 0));
            let up = match &value {
                None => inherits,
                Some(Value::None) => inherits,
                Some(Value::Keyword(word)) => match word.to_ascii_lowercase().as_str() {
                    "inherit" => true,
                    "unset" | "revert" | "revert-layer" => inherits,
                    "initial" => false,
                    _ => {
                        let named = property.ends_with("color").then(|| computed::color(value.as_ref()?, own.style.color)).flatten();
                        return Some(named.map_or_else(|| word.clone(), colour));
                    }
                },
                Some(value) => return Some(absolute(value, &own.style, self.media()).css_text()),
            };
            if !up {
                return None;
            }
            at = own.parent?;
        }
    }

    fn display_text(&self, node: usize, display: Display, block: bool) -> String {
        let name = match display {
            Display::None => "none",
            Display::Contents => "contents",
            Display::Inline | Display::InlineBlock if block => "block",
            Display::InlineFlex if block => "flex",
            Display::InlineGrid if block => "grid",
            Display::Block => match self.declared_text(node, "display").as_deref() {
                Some("flow-root") => "flow-root",
                Some("table-caption") => "table-caption",
                _ => "block",
            },
            Display::Inline => "inline",
            Display::InlineBlock => "inline-block",
            Display::Flex => "flex",
            Display::InlineFlex => "inline-flex",
            Display::Grid => "grid",
            Display::InlineGrid => "inline-grid",
            Display::ListItem => "list-item",
            Display::Table => "table",
            Display::TableRow => "table-row",
            Display::TableCell => "table-cell",
            Display::TableGroup => "table-row-group",
        };
        name.into()
    }

    fn overflow_text(&self, node: usize, property: &str) -> Option<String> {
        let whole = self.declared_text(node, "overflow");
        let mut words = whole.as_deref().unwrap_or("visible").split_whitespace();
        let x = words.next().unwrap_or("visible").to_string();
        let y = words.next().map_or_else(|| x.clone(), str::to_string);
        let mut axes = [self.declared_text(node, "overflow-x").unwrap_or(x), self.declared_text(node, "overflow-y").unwrap_or(y)];
        // An axis cannot stay visible beside one that scrolls.
        let open = |axis: &String| axis == "visible" || axis == "clip";
        if open(&axes[0]) != open(&axes[1]) {
            axes.iter_mut().filter(|axis| *axis == "visible").for_each(|axis| *axis = "auto".into());
        }
        let [x, y] = axes;
        Some(match property {
            "overflow-x" => x,
            "overflow-y" => y,
            _ if x == y => x,
            _ => format!("{x} {y}"),
        })
    }

    /// The used size of a box, or the declared one of an element without a box.
    fn size_text(&self, node: usize, own: &Resolved, across: bool) -> String {
        let style = &own.style;
        let declared = if across { style.width } else { style.height };
        if matches!(style.display, Display::None | Display::Contents) || (style.display == Display::Inline && !own.replaced) {
            return length(declared);
        }
        let Some([_, _, w, h]) = self.element_box(node) else { return length(declared) };
        let edges = if style.border_box { [0.0; 8] } else { self.edges(node) };
        let size = if across { w - edges[1] - edges[3] - edges[5] - edges[7] } else { h - edges[0] - edges[2] - edges[4] - edges[6] };
        px(size.max(0.0) / self.zoom())
    }

    /// The properties with a value for each side or corner, and their shorthands.
    fn side_text(&self, node: usize, own: &Resolved, property: &str) -> Option<String> {
        let style = &own.style;
        let base = || {
            let (Some(parent), true) = (own.parent, style.margin.iter().any(|m| m.has_percent())) else { return 0.0 };
            let edges = self.edges(parent);
            self.element_box(parent).map_or(0.0, |b| (b[2] - edges[1] - edges[3] - edges[5] - edges[7]) / self.zoom())
        };
        let margin = |i: usize| px(style.margin[i].or_zero(base()));
        let padding = |i: usize| px(if style.padding[i].has_percent() { self.edges(node)[4 + i] / self.zoom() } else { style.padding[i].or_zero(0.0) });
        let width = |i: usize| px(style.border[i]);
        let line = |i: usize| {
            let long = self.declared_text(node, &format!("border-{}-style", SIDES[i])).or_else(|| self.declared_text(node, "border-style").filter(|t| !t.contains(' ')));
            long.unwrap_or_else(|| if style.border[i] > 0.0 { "solid" } else { "none" }.into())
        };
        let tint = |i: usize| colour(style.border_color[i]);
        let inset = |i: usize| length(style.inset[i]);
        let radius = |i: usize| length(style.radii[i]);
        let of = |names: &[&str; 4], name: &str| names.iter().position(|n| *n == name);
        match property {
            "margin" => return Some(four(margin)),
            "padding" => return Some(four(padding)),
            "border-width" => return Some(four(width)),
            "border-style" => return Some(four(line)),
            "border-color" => return Some(four(tint)),
            "border-radius" => return Some(four(radius)),
            "inset" => return Some(four(inset)),
            "border" => return Some(format!("{} {} {}", width(0), line(0), tint(0))),
            _ => {}
        }
        if let Some(i) = of(&SIDES, property) {
            return Some(inset(i));
        }
        let (group, rest) = property.split_once('-')?;
        match group {
            "margin" => of(&SIDES, rest).map(margin),
            "padding" => of(&SIDES, rest).map(padding),
            "border" => {
                let (at, what) = rest.rsplit_once('-').unwrap_or((rest, ""));
                match what {
                    "width" => of(&SIDES, at).map(width),
                    "style" => of(&SIDES, at).map(line),
                    "color" => of(&SIDES, at).map(tint),
                    "radius" => of(&CORNERS, at).map(radius),
                    "" => of(&SIDES, at).map(|i| format!("{} {} {}", width(i), line(i), tint(i))),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// The nodes from `id` up to `node`, when it is in there.
fn path_to<'n>(node: &'n Node, id: usize, out: &mut Vec<&'n Node>) -> bool {
    let found = node.id() == id || node.children().iter().any(|child| path_to(child, id, out));
    if found {
        out.push(node);
    }
    found
}

/// Four values as a shorthand writes them.
fn four(value: impl Fn(usize) -> String) -> String {
    let v = [value(0), value(1), value(2), value(3)];
    let count = if v[1] != v[3] { 4 } else if v[0] != v[2] { 3 } else if v[0] != v[1] { 2 } else { 1 };
    v[..count].join(" ")
}

fn number(value: f32) -> String {
    let rounded = (f64::from(value) * 10_000.0).round() / 10_000.0;
    format!("{}", if rounded == 0.0 { 0.0 } else { rounded })
}

fn px(value: f32) -> String {
    format!("{}px", number(value))
}

fn length(len: Len) -> String {
    match len {
        Len::Auto => "auto".into(),
        Len::Fixed { px: size, pct } if pct == 0.0 => px(size),
        Len::Fixed { px: size, pct } if size == 0.0 => format!("{}%", number(pct)),
        Len::Limits(_) => "auto".into(),
        Len::Fixed { px: size, pct } => format!("calc({}% {} {})", number(pct), if size < 0.0 { '-' } else { '+' }, px(size.abs())),
    }
}

fn colour(color: Color) -> String {
    match color.a {
        255 => format!("rgb({}, {}, {})", color.r, color.g, color.b),
        a => format!("rgba({}, {}, {}, {})", color.r, color.g, color.b, (f64::from(a) / 255.0 * 1000.0).round() / 1000.0),
    }
}

/// A value with its lengths in pixels.
fn absolute(value: &Value, style: &Style, media: crate::css::style::Media) -> Value {
    let each = |values: &[Value]| values.iter().map(|v| absolute(v, style, media)).collect();
    match value {
        Value::Length(_, Unit::Px | Unit::Percent) => value.clone(),
        Value::Length(..) => {
            let viewport = computed::Viewport { width: media.width, height: media.height };
            match computed::length(value, style.font_size, viewport) {
                Some(Len::Fixed { px, .. }) => Value::Length(px, Unit::Px),
                _ => value.clone(),
            }
        }
        Value::Multiple(values) => Value::Multiple(each(values)),
        Value::Function(name, args) => Value::Function(name.clone(), each(args)),
        other => other.clone(),
    }
}

/// The shorthand of a transition or animation time and which of its times that is.
fn timing(property: &str) -> Option<(&'static str, usize)> {
    match property {
        "transition-duration" => Some(("transition", 0)),
        "transition-delay" => Some(("transition", 1)),
        "animation-duration" => Some(("animation", 0)),
        "animation-delay" => Some(("animation", 1)),
        _ => None,
    }
}

/// The `part`-th time of each item in a `transition` or `animation` value, in seconds.
fn times(text: &str, part: usize) -> String {
    let mut items = vec![String::new()];
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                items.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(item) = items.last_mut() {
            item.push(if depth > 0 && c == ' ' { '_' } else { c });
        }
    }
    let seconds = |word: &str| {
        let ms = word.strip_suffix("ms").and_then(|n| n.parse::<f32>().ok()).map(|n| n / 1000.0);
        ms.or_else(|| word.strip_suffix('s').and_then(|n| n.parse().ok()))
    };
    let time = |item: &String| format!("{}s", number(item.split_whitespace().filter_map(seconds).nth(part).unwrap_or(0.0)));
    items.iter().map(time).collect::<Vec<_>>().join(", ")
}
