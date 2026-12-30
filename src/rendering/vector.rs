//! The markup of an `<svg>` as the embedder paints it: what `<use>` names is written in its
//! place, what is only a definition is left out, and all style is written as attributes.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::animation::Keyframes;
use super::computed::{self, Display, Len, Style, Viewport};
use super::{Color, transform};
use crate::css::style::{Cascade, Media, StyleEngine};
use crate::dom::{Node, NodeType};

/// How deep one `<use>` may lead to another.
const MAX_DEPTH: usize = 8;
/// Markup all `<use>` elements of a layout may add: nested ones grow exponentially.
const MAX_ADDED: usize = 16 * 1024 * 1024;
/// Parsed sprite files kept.
const MAX_FILES: usize = 4;

/// Never painted where they stand.
const UNPAINTED: &[&str] = &[
    "defs", "symbol", "clippath", "mask", "pattern", "marker", "lineargradient", "radialgradient", "filter", "style", "script", "title", "desc", "metadata",
    "foreignobject", "animate", "animatetransform", "animatemotion", "set", "view",
];
/// Attributes that say no more than the computed style does, or nothing about the picture.
const STYLED: &[&str] = &["style", "color", "opacity", "display", "visibility", "font-size", "font-family", "font-weight", "font-style", "letter-spacing", "transform", "id", "class", "xmlns"];

/// Whether the attributes of an element count as its style.
pub(super) fn takes_paint(tag: &str) -> bool {
    matches!(tag, "svg" | "g" | "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "text" | "tspan" | "textpath" | "use" | "symbol" | "image" | "switch" | "stop")
}

thread_local! {
    static FILES: RefCell<Vec<(Arc<[u8]>, Rc<File>)>> = const { RefCell::new(Vec::new()) };
}

/// The file and the ID that a `<use>` names; the file is empty for the page itself.
pub(crate) fn target(node: &Node) -> Option<(&str, &str)> {
    let link = node.get_attribute("href").or_else(|| node.get_attribute("xlink:href"))?;
    link.trim().split_once('#').filter(|(_, id)| !id.is_empty())
}

/// Where an `<svg>` stands: what gives its elements their style.
pub(crate) trait Stage {
    /// A loaded sprite file.
    fn file(&self, source: &str) -> Option<Rc<File>>;
    /// The style of an element where it is written.
    fn style(&self, node: &Node, parent: &Style) -> Rc<Style>;
    /// The style of an element that a `<use>` shows inside `parent`.
    fn style_used(&self, node: &Node, parent: &Style) -> Rc<Style> {
        self.style(node, parent)
    }
    /// The file that IDs are looked up in, when it is not the page.
    fn tree(&self) -> Option<&Node> {
        None
    }
}

/// An SVG file with the style its own sheets give it.
pub(crate) struct File {
    tree: Node,
    cascade: Cascade,
    keyframes: Arc<HashMap<String, Keyframes>>,
    viewport: Viewport,
}

impl File {
    pub(crate) fn read(text: &str) -> Self {
        let mut tree = Node::new(NodeType::Element { tag_name: "div".into(), attributes: Vec::new(), events: Vec::new() });
        for node in crate::script::dom_tree::parse_fragment(text) {
            tree.add_child(node);
        }
        let size = find_svg(&tree).map_or(DEFAULT_SIZE, natural_size);
        let mut css = String::new();
        sheets(&tree, &mut css);
        // The file is a stranger's: whatever its sheet does to the reader, its shapes are shown.
        let sheet = std::panic::catch_unwind(|| crate::css::parser::CssParser::new(css).parse()).unwrap_or_default();
        let media = Media { width: size.0, height: size.1, dark: false };
        let engine = StyleEngine::new(sheet);
        Self { cascade: engine.cascade(&tree, &media), keyframes: engine.keyframes(&media), tree, viewport: Viewport { width: size.0, height: size.1 } }
    }

    /// The whole picture as plain markup.
    pub(crate) fn markup(&self) -> Option<String> {
        let svg = find_svg(&self.tree)?;
        let style = self.style(svg, &Style::initial());
        Some(Sprites::new(&self.tree).markup(svg, &style, (self.viewport.width, self.viewport.height), self))
    }
}

impl Stage for File {
    /// A picture loads nothing else.
    fn file(&self, _: &str) -> Option<Rc<File>> {
        None
    }

    fn style(&self, node: &Node, parent: &Style) -> Rc<Style> {
        let own = self.cascade.get(&node.id()).map_or(&[][..], |own| own.as_slice());
        let style = computed::compute(node, own, parent, self.viewport);
        ended(Rc::new(style), parent, &self.keyframes, self.viewport)
    }

    fn tree(&self) -> Option<&Node> {
        Some(&self.tree)
    }
}

/// `style` as its animations leave it: a picture is shown as it is once they are over.
pub(super) fn ended(style: Rc<Style>, parent: &Style, keyframes: &HashMap<String, Keyframes>, viewport: Viewport) -> Rc<Style> {
    let Some(animations) = style.animations.clone() else { return style };
    let mut end = Rc::clone(&style);
    for (i, name) in animations.names.iter().enumerate() {
        let stays = i.checked_rem(animations.fills.len()).is_some_and(|at| animations.fills[at].1);
        let endless = i.checked_rem(animations.counts.len()).is_some_and(|at| animations.counts[at].is_infinite());
        let Some(frames) = keyframes.get(name).filter(|_| stays && !endless) else { continue };
        for (_, declarations) in frames.iter().filter(|(at, _)| *at == 1.0) {
            for declaration in declarations.iter() {
                computed::apply_one(declaration, Rc::make_mut(&mut end), parent, viewport);
            }
        }
    }
    end
}

/// What the `<use>` elements of one layout find.
pub(super) struct Sprites<'a> {
    root: &'a Node,
    ids: OnceCell<HashMap<&'a str, &'a Node>>,
    /// Each gradient asked for, by element.
    gradients: RefCell<HashMap<usize, Option<Rc<Ramp>>>>,
    /// The gradients of the markup being written. Its name there is `p` and the place here.
    used: RefCell<Vec<usize>>,
    room: Cell<usize>,
}

/// A gradient, ready to write.
struct Ramp {
    /// The element without its id, from its attributes on.
    body: String,
    radial: bool,
    /// The mean of its stops, for what cannot be painted in a gradient.
    mean: String,
}

/// What a gradient may take from another.
const RAMP_ATTRIBUTES: [&str; 13] = ["gradientUnits", "gradientTransform", "spreadMethod", "x1", "y1", "x2", "y2", "cx", "cy", "r", "fx", "fy", "fr"];
const MAX_STOPS: usize = 256;

/// The size of the viewport that lengths in percent refer to.
type Size = (f32, f32);
/// An SVG file that gives no size is as large as a frame.
const DEFAULT_SIZE: Size = (300.0, 150.0);

/// What an element is drawn in.
#[derive(Clone, Copy)]
struct Place<'s> {
    stage: &'s dyn Stage,
    /// The style of the element around it.
    parent: &'s Style,
    size: Size,
    /// The colour the embedder draws `currentColor` in.
    base: Color,
    depth: usize,
}

impl Place<'_> {
    fn style(&self, node: &Node) -> Rc<Style> {
        if self.depth > 0 { self.stage.style_used(node, self.parent) } else { self.stage.style(node, self.parent) }
    }
}

impl<'a> Sprites<'a> {
    pub(super) fn new(root: &'a Node) -> Self {
        Self { root, ids: OnceCell::new(), gradients: RefCell::default(), used: RefCell::default(), room: Cell::new(MAX_ADDED) }
    }

    /// `svg`, of the computed style `style`, drawn at `size`.
    pub(super) fn markup(&self, svg: &Node, style: &Style, size: Size, stage: &dyn Stage) -> String {
        let [x, y, w, h] = view_box(svg).unwrap_or([0.0, 0.0, size.0, size.1]);
        let place = Place { stage, parent: style, size: (w, h), base: style.color, depth: 0 };
        self.used.borrow_mut().clear();
        let mut out = String::from("<svg");
        for (name, value) in style.all_paints() {
            self.paint(style, name, value, place, &mut out);
        }
        out.push_str(&format!(" viewBox=\"{x} {y} {w} {h}\">"));
        self.children(svg, place, &mut out);
        self.ramps(&mut out);
        out.push_str("</svg>");
        out
    }

    fn children(&self, node: &Node, place: Place, out: &mut String) {
        for child in node.children() {
            self.element(child, place, out);
        }
    }

    fn element(&self, node: &Node, place: Place, out: &mut String) {
        let Some(name) = node.tag_name().map(str::to_ascii_lowercase) else { return };
        if UNPAINTED.contains(&name.as_str()) || (place.depth > 0 && self.room.get() == 0) {
            return;
        }
        let style = place.style(node);
        if style.display == Display::None {
            return;
        }
        let before = out.len();
        let inside = Place { parent: &style, ..place };
        match name.as_str() {
            "use" => return self.used(node, &style, place, out),
            "svg" => self.viewport(node, node, &style, place, out),
            "g" | "a" | "switch" => {
                out.push_str("<g");
                self.attributes(node, &style, &[], place, out);
                out.push('>');
                crate::stack::grow(|| self.children(node, inside, out));
                out.push_str("</g>");
            }
            _ if !style.visible => return,
            "text" => self.text(node, &style, inside, out),
            "image" => self.image(node, &style, place, out),
            _ => {
                out.push('<');
                out.push_str(&name);
                self.attributes(node, &style, &[], place, out);
                out.push_str("/>");
            }
        }
        // What is inside was counted by itself; counting it again only errs to the safe side.
        if place.depth > 0 {
            self.room.set(self.room.get().saturating_sub(out.len() - before));
        }
    }

    fn used(&self, node: &Node, style: &Style, place: Place, out: &mut String) {
        let Some((source, id)) = target(node).filter(|_| place.depth < MAX_DEPTH) else { return };
        let file;
        let mut stage = place.stage;
        if !source.is_empty() {
            let Some(found) = stage.file(source) else { return };
            file = found;
            stage = &*file;
        }
        let Some(found) = self.named(id, stage) else { return };
        let inside = Place { stage, parent: style, depth: place.depth + 1, ..place };
        out.push_str("<g");
        self.attributes(node, style, &["href", "xlink:href", "x", "y", "width", "height", "transform"], place, out);
        let (x, y) = (length(node, "x", place.size.0).unwrap_or(0.0), length(node, "y", place.size.1).unwrap_or(0.0));
        out.push_str(&format!(" transform=\"{} translate({x} {y})\">", placed(node, style, place.size).unwrap_or_default()));
        if found.is_element("symbol") || found.is_element("svg") {
            let own = inside.style(found);
            self.viewport(found, node, &own, inside, out);
        } else {
            self.element(found, inside, out);
        }
        out.push_str("</g>");
    }

    /// The element of an ID in the page or file `stage` is.
    fn named<'n>(&'n self, id: &str, stage: &'n dyn Stage) -> Option<&'n Node> {
        match stage.tree() {
            Some(tree) if !std::ptr::eq(tree, self.root) => find(tree, id),
            _ => self.ids.get_or_init(|| ids(self.root)).get(id).copied(),
        }
    }

    /// The contents of a `<symbol>` or inner `<svg>`, fitted into the size `by` gives it.
    fn viewport(&self, node: &Node, by: &Node, style: &Style, place: Place, out: &mut String) {
        let size = place.size;
        let side = |name: &str, full: f32| length(by, name, full).or_else(|| length(node, name, full)).unwrap_or(full);
        let (w, h) = (side("width", size.0), side("height", size.1));
        let (x, y) = if std::ptr::eq(node, by) { (length(node, "x", size.0).unwrap_or(0.0), length(node, "y", size.1).unwrap_or(0.0)) } else { (0.0, 0.0) };
        out.push_str("<g");
        self.attributes(node, style, &["viewbox", "viewBox", "width", "height", "x", "y", "transform"], place, out);
        let inner = match view_box(node) {
            Some([left, top, vw, vh]) => {
                let scale = (w / vw).min(h / vh);
                let (dx, dy) = (x + (w - vw * scale) / 2.0, y + (h - vh * scale) / 2.0);
                out.push_str(&format!(" transform=\"translate({dx} {dy}) scale({scale}) translate({} {})\">", -left, -top));
                (vw, vh)
            }
            None => {
                out.push_str(&format!(" transform=\"translate({x} {y})\">"));
                (w, h)
            }
        };
        crate::stack::grow(|| self.children(node, Place { parent: style, size: inner, ..place }, out));
        out.push_str("</g>");
    }

    /// A `<text>` with its parts; `place` is inside it.
    fn text(&self, node: &Node, style: &Style, place: Place, out: &mut String) {
        out.push_str("<text");
        self.letters(node, style, place, out);
        out.push('>');
        self.words(node, place, out);
        out.push_str("</text>");
    }

    /// The attributes of a part of a text, with all of its font.
    fn letters(&self, node: &Node, style: &Style, place: Place, out: &mut String) {
        self.attributes(node, style, &["href", "xlink:href"], place, out);
        let font = style.text_style();
        let families = font.families.iter().map(|family| format!("'{}'", family.replace('\'', ""))).collect::<Vec<_>>().join(",");
        out.push_str(&format!(" font-family=\"{}\" font-size=\"{}\" font-weight=\"{}\"", escaped(&families), font.size, font.weight));
        if font.italic {
            out.push_str(" font-style=\"italic\"");
        }
        if font.tracking != 0.0 {
            out.push_str(&format!(" letter-spacing=\"{}\"", font.tracking));
        }
    }

    fn words(&self, node: &Node, place: Place, out: &mut String) {
        for child in node.children() {
            if let NodeType::Text(text) = child.node_type() {
                out.push_str(&escaped(text));
                continue;
            }
            let Some(name) = child.tag_name().map(str::to_ascii_lowercase) else { continue };
            if !matches!(name.as_str(), "tspan" | "a" | "textpath") {
                continue;
            }
            let style = place.style(child);
            if style.display == Display::None || !style.visible {
                continue;
            }
            out.push_str("<tspan");
            self.letters(child, &style, place, out);
            if name == "textpath"
                && let Some((x, y)) = self.path_start(child, node, place)
            {
                out.push_str(&format!(" x=\"{x}\" y=\"{y}\""));
            }
            out.push('>');
            crate::stack::grow(|| self.words(child, Place { parent: &style, ..place }, out));
            out.push_str("</tspan>");
        }
    }

    /// Where the text of a `<textPath>` starts. It is drawn level from there, as along a level path.
    fn path_start(&self, node: &Node, text: &Node, place: Place) -> Option<(f32, f32)> {
        let path = self.named(target(node)?.1, place.stage)?;
        let shape = end_values(path).into_iter().find(|(name, _)| *name == "d").map(|(_, value)| value).or_else(|| path.get_attribute("d"))?;
        let mut numbers = shape.trim_start().trim_start_matches(['m', 'M']).split(|c: char| c == ',' || c.is_whitespace() || c.is_ascii_alphabetic()).filter(|part| !part.is_empty()).map(str::parse::<f32>);
        let (x, y) = (numbers.next()?.ok()?, numbers.next()?.ok()?);
        let along = length(text, "x", place.size.0).unwrap_or(0.0) + length(node, "startOffset", place.size.0).unwrap_or(0.0);
        Some((x + along, y))
    }

    /// Only a picture that is written in the page itself.
    fn image(&self, node: &Node, style: &Style, place: Place, out: &mut String) {
        let link = node.get_attribute("href").or_else(|| node.get_attribute("xlink:href"));
        let Some(link) = link.map(str::trim).filter(|link| link.get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))) else { return };
        out.push_str("<image");
        self.attributes(node, style, &["href", "xlink:href"], place, out);
        out.push_str(&format!(" href=\"{}\"/>", escaped(link)));
    }

    /// The attributes of an element: what is its own, and the style it declares.
    fn attributes(&self, node: &Node, style: &Style, but: &[&str], place: Place, out: &mut String) {
        let NodeType::Element { attributes, .. } = node.node_type() else { return };
        let ends = end_values(node);
        for attribute in attributes {
            let name = attribute.name.as_str();
            let shown = !STYLED.contains(&name) && !computed::is_paint(name) && !["data-", "aria-", "on"].iter().any(|start| name.starts_with(start));
            if shown && !but.contains(&name) && !ends.iter().any(|(ended, _)| *ended == name) {
                push(name, &geometry(name, &attribute.value, place.size), out);
            }
        }
        for (name, value) in style.paints.iter().flat_map(|own| own.iter()) {
            if !ends.iter().any(|(ended, _)| ended == name) {
                self.paint(style, name, value, place, out);
            }
        }
        for (name, value) in &ends {
            push(name, &geometry(name, value, place.size), out);
        }
        if style.opacity < 1.0 && !ends.iter().any(|(ended, _)| *ended == "opacity") {
            push("opacity", &style.opacity.to_string(), out);
        }
        if !but.contains(&"transform")
            && let Some(matrix) = placed(node, style, place.size)
        {
            push("transform", &matrix, out);
        }
    }

    /// Writes one paint as an attribute that needs nothing else to be read.
    fn paint(&self, style: &Style, name: &str, value: &str, place: Place, out: &mut String) {
        let opacity = match name {
            "fill" => "fill-opacity",
            "stroke" => "stroke-opacity",
            // Written with the colour when that has an opacity of its own.
            "fill-opacity" | "stroke-opacity" => {
                let colour = style.paint(name.trim_end_matches("-opacity"));
                if !colour.is_some_and(|colour| colour.starts_with('#') && colour.len() == 9) {
                    push(name, value, out);
                }
                return;
            }
            "stop-color" | "stop-opacity" | "transform-origin" => return,
            _ => return push(name, value, out),
        };
        let server;
        let value = match value.strip_prefix("url(") {
            Some(link) => {
                server = self.server(link.trim_end_matches(')').trim_start_matches('#'), place);
                server.as_str()
            }
            None => value,
        };
        let current;
        let value = if value == "currentColor" && style.color != place.base {
            current = format!("#{:02x}{:02x}{:02x}{:02x}", style.color.r, style.color.g, style.color.b, style.color.a);
            current.as_str()
        } else {
            value
        };
        match value.get(7..).filter(|_| value.starts_with('#')).and_then(|alpha| u8::from_str_radix(alpha, 16).ok()) {
            Some(alpha) => {
                let declared = style.paint(opacity).and_then(|text| text.parse::<f32>().ok()).unwrap_or(1.0);
                push(name, &value[..7], out);
                push(opacity, &(declared * f32::from(alpha) / 255.0).to_string(), out);
            }
            None => push(name, value, out),
        }
    }

    /// The paint for what `id` names: a gradient, and its mean colour to fall back to.
    fn server(&self, id: &str, place: Place) -> String {
        let Some(node) = self.named(id, place.stage) else { return "none".into() };
        let key = node.id();
        let known = self.gradients.borrow().get(&key).cloned();
        let ramp = known.unwrap_or_else(|| {
            let ramp = self.ramp(node, place).map(Rc::new);
            self.gradients.borrow_mut().insert(key, ramp.clone());
            ramp
        });
        let Some(ramp) = ramp else { return "none".into() };
        let mut used = self.used.borrow_mut();
        let index = match used.iter().position(|other| *other == key) {
            Some(index) => index,
            // Every picture has its own copy, so many small ones must not add up without end.
            None => {
                let Some(room) = self.room.get().checked_sub(ramp.body.len()) else { return ramp.mean.clone() };
                self.room.set(room);
                used.push(key);
                used.len() - 1
            }
        };
        format!("url(#p{index}) {}", ramp.mean)
    }

    /// Reads a gradient, with what it takes from those it refers to.
    fn ramp(&self, node: &Node, place: Place) -> Option<Ramp> {
        let radial = node.is_element("radialGradient");
        if !radial && !node.is_element("linearGradient") {
            return None;
        }
        let mut chain = vec![node];
        while chain.len() < MAX_DEPTH
            && let Some(next) = chain.last().and_then(|last| target(last)).and_then(|(_, id)| self.named(id, place.stage))
        {
            chain.push(next);
        }
        let find = |name: &str| chain.iter().find_map(|node| node.get_attribute(name));
        let user = find("gradientUnits").is_some_and(|units| units.trim() == "userSpaceOnUse");
        let mut body = String::new();
        for name in RAMP_ATTRIBUTES {
            if let Some(value) = find(name) {
                push(name, &if user { geometry(name, value, place.size) } else { value.into() }, &mut body);
            }
        }
        body.push('>');
        let stops: Vec<&Node> = chain.iter().map(|node| node.children().iter().filter(|child| child.is_element("stop")).take(MAX_STOPS).collect::<Vec<_>>()).find(|stops| !stops.is_empty())?;
        let mut sum = [0u32; 3];
        for stop in &stops {
            let Color { r, g, b, a } = stop_colour(&place.stage.style(stop, place.parent));
            for (sum, part) in sum.iter_mut().zip([r, g, b]) {
                *sum += u32::from(part);
            }
            let offset = stop.get_attribute("offset").unwrap_or("0");
            body.push_str("<stop");
            push("offset", offset, &mut body);
            push("stop-color", &format!("#{r:02x}{g:02x}{b:02x}{a:02x}"), &mut body);
            body.push_str("/>");
        }
        let [r, g, b] = sum.map(|part| part / stops.len() as u32);
        Some(Ramp { body, radial, mean: format!("#{r:02x}{g:02x}{b:02x}") })
    }

    /// Writes the gradients that the markup so far refers to.
    fn ramps(&self, out: &mut String) {
        let used = self.used.borrow();
        if used.is_empty() {
            return;
        }
        let known = self.gradients.borrow();
        out.push_str("<defs>");
        for (index, ramp) in used.iter().enumerate().filter_map(|(index, key)| Some((index, known.get(key)?.as_ref()?))) {
            let name = if ramp.radial { "radialGradient" } else { "linearGradient" };
            out.push_str(&format!("<{name} id=\"p{index}\"{}</{name}>", ramp.body));
        }
        out.push_str("</defs>");
    }
}

fn stop_colour(style: &Style) -> Color {
    let color = match style.paint("stop-color") {
        Some("currentColor") => style.color,
        Some(text) => computed::parse_colour(text).unwrap_or(Color::new(0, 0, 0, 255)),
        None => Color::new(0, 0, 0, 255),
    };
    let opacity = style.paint("stop-opacity").and_then(|text| text.parse::<f32>().ok()).unwrap_or(1.0);
    Color { a: (f32::from(color.a) * opacity.clamp(0.0, 1.0)).round() as u8, ..color }
}

fn push(name: &str, value: &str, out: &mut String) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    out.push_str(&escaped(value));
    out.push('"');
}

/// A length in percent as the number it comes to; anything else as it is.
fn geometry<'v>(name: &str, value: &'v str, size: Size) -> std::borrow::Cow<'v, str> {
    let full = match name {
        "x" | "dx" | "width" | "cx" | "rx" | "x1" | "x2" | "fx" => size.0,
        "y" | "dy" | "height" | "cy" | "ry" | "y1" | "y2" | "fy" => size.1,
        "r" | "fr" => ((size.0 * size.0 + size.1 * size.1) / 2.0).sqrt(),
        _ => return value.into(),
    };
    match value.trim().strip_suffix('%').and_then(|part| part.trim().parse::<f32>().ok()) {
        Some(part) => (part * full / 100.0).to_string().into(),
        None => value.into(),
    }
}

/// What the `<animate>` elements of an element leave its attributes at.
fn end_values(node: &Node) -> Vec<(&str, &str)> {
    let end = |child: &'_ Node| -> bool { (child.is_element("animate") || child.is_element("set")) && child.get_attribute("fill") == Some("freeze") };
    let mut out: Vec<(&str, &str)> = Vec::new();
    for child in node.children().iter().filter(|child| end(child)) {
        let Some(name) = child.get_attribute("attributeName") else { continue };
        let last = child.get_attribute("values").and_then(|values| values.trim_end_matches([';', ' ']).rsplit(';').next()).or_else(|| child.get_attribute("to"));
        if let Some(value) = last {
            out.retain(|(known, _)| *known != name);
            out.push((name, value.trim()));
        }
    }
    out
}

/// The `transform` of an element, of its style or else its attribute.
fn placed(node: &Node, style: &Style, (w, h): Size) -> Option<String> {
    let moved = style.translate != [Len::ZERO; 2];
    if style.transform_ops.is_empty() && !moved {
        return node.get_attribute("transform").map(str::to_string);
    }
    let matrix = if style.transform_ops.is_empty() {
        transform::translation(style.translate[0].or_zero(w), style.translate[1].or_zero(h))
    } else {
        super::flow::functions_matrix(style, w, h)
    };
    // Without an origin of its own it turns about the corner of the picture.
    let (x, y) = if style.own_paint("transform-origin").is_some() { (style.transform_origin[0].or_zero(w), style.transform_origin[1].or_zero(h)) } else { (0.0, 0.0) };
    let [a, b, c, d, e, f] = transform::mul(transform::translation(x, y), transform::mul(matrix, transform::translation(-x, -y)));
    Some(format!("matrix({a} {b} {c} {d} {e} {f})"))
}

fn find_svg(root: &Node) -> Option<&Node> {
    root.children().iter().find(|node| node.is_element("svg"))
}

/// The size an SVG file has when nothing gives it another.
fn natural_size(svg: &Node) -> Size {
    let view = view_box(svg);
    let side = |name: &str| svg.get_attribute(name).filter(|text| !text.trim().ends_with('%')).and_then(|_| length(svg, name, 0.0)).filter(|side| *side > 0.0);
    match (side("width"), side("height"), view) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some([_, _, vw, vh])) => (w, w * vh / vw),
        (None, Some(h), Some([_, _, vw, vh])) => (h * vw / vh, h),
        (None, None, Some([_, _, vw, vh])) => (vw, vh),
        _ => DEFAULT_SIZE,
    }
}

/// The text of every `<style>`.
fn sheets(node: &Node, out: &mut String) {
    for child in node.children() {
        if child.is_element("style") {
            for text in child.children() {
                if let NodeType::Text(text) = text.node_type() {
                    out.push_str(text);
                    out.push('\n');
                }
            }
        } else {
            crate::stack::grow(|| sheets(child, out));
        }
    }
}

pub(crate) fn view_box(node: &Node) -> Option<[f32; 4]> {
    let text = node.get_attribute("viewBox").or_else(|| node.get_attribute("viewbox"))?;
    let numbers: Vec<f32> = text.split([' ', ',', '\n', '\t']).filter(|part| !part.is_empty()).map(|part| part.parse().ok()).collect::<Option<_>>()?;
    <[f32; 4]>::try_from(numbers).ok().filter(|[_, _, w, h]| *w > 0.0 && *h > 0.0 && w.is_finite() && h.is_finite())
}

fn length(node: &Node, name: &str, full: f32) -> Option<f32> {
    let text = node.get_attribute(name)?.trim();
    let value = match text.strip_suffix('%') {
        Some(part) => part.parse::<f32>().ok()? * full / 100.0,
        None => text.trim_end_matches("px").parse().ok()?,
    };
    value.is_finite().then_some(value)
}

pub(crate) fn escaped(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

fn ids(root: &Node) -> HashMap<&str, &Node> {
    let mut found = HashMap::new();
    let mut open = vec![root];
    while let Some(node) = open.pop() {
        if let Some(id) = node.get_attribute("id") {
            found.entry(id).or_insert(node);
        }
        open.extend(node.children().iter().rev());
    }
    found
}

fn find<'n>(root: &'n Node, id: &str) -> Option<&'n Node> {
    let mut open = vec![root];
    while let Some(node) = open.pop() {
        if node.get_attribute("id") == Some(id) {
            return Some(node);
        }
        open.extend(node.children().iter().rev());
    }
    None
}

/// A sprite file, kept because every icon of a page asks for the same one.
pub(super) fn parse(bytes: &Arc<[u8]>) -> Rc<File> {
    FILES.with(|files| {
        let mut files = files.borrow_mut();
        if let Some((_, file)) = files.iter().find(|(known, _)| Arc::ptr_eq(known, bytes)) {
            return Rc::clone(file);
        }
        let file = Rc::new(File::read(&String::from_utf8_lossy(bytes)));
        if files.len() == MAX_FILES {
            files.remove(0);
        }
        files.push((Arc::clone(bytes), Rc::clone(&file)));
        file
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPRITE: &str = "<?xml version='1.0'?><svg xmlns='http://www.w3.org/2000/svg'><symbol id='a' viewBox='0 0 10 10' fill='none'><path d='M1 1'/><path d='M2 2'/></symbol><g id='b'><circle r='1'/></g></svg>";

    struct Page(File);

    impl Stage for Page {
        fn file(&self, source: &str) -> Option<Rc<File>> {
            (source == "/i.svg").then(|| Rc::new(File::read(SPRITE)))
        }
        fn style(&self, node: &Node, parent: &Style) -> Rc<Style> {
            self.0.style(node, parent)
        }
    }

    /// The style of `svg` with all it takes from the elements around it.
    fn style_under(node: &Node, svg: &Node, parent: &Style, page: &Page) -> Option<Rc<Style>> {
        let style = page.style(node, parent);
        if std::ptr::eq(node, svg) {
            return Some(style);
        }
        node.children().iter().find_map(|child| style_under(child, svg, &style, page))
    }

    fn drawn(html: &str) -> String {
        let mut parser = crate::html::parser::Parser::new(html.into());
        let tree = parser.parse();
        let root = tree.root().unwrap();
        let svg = find(root, "s").unwrap();
        let mut css = String::new();
        sheets(root, &mut css);
        let engine = StyleEngine::new(crate::css::parser::CssParser::new(css).parse());
        let media = Media { width: 20.0, height: 20.0, dark: false };
        let page = Page(File { tree: Node::new(NodeType::Text(String::new())), cascade: engine.cascade(root, &media), keyframes: engine.keyframes(&media), viewport: Viewport { width: 20.0, height: 20.0 } });
        let style = style_under(root, svg, &Style::initial(), &page).unwrap();
        Sprites::new(root).markup(svg, &style, (20.0, 20.0), &page)
    }

    #[test]
    fn use_draws_what_it_names() {
        let local = drawn("<body><svg style='display:none'><symbol id='x' viewBox='0 0 40 40'><path d='M3 3'/></symbol></svg><svg id='s'><use xlink:href='#x'/></svg></body>");
        assert!(local.contains("viewBox=\"0 0 20 20\"") && local.contains("scale(0.5)") && local.contains("d=\"M3 3\""), "{local}");
        let file = drawn("<body><svg id='s' viewBox='0 0 20 20'><use href='/i.svg#a' x='4' width='10' height='10'></use><use href='/i.svg#b'/><use href='/no.svg#a'/></svg></body>");
        assert!(file.contains("translate(4 0)") && file.contains("scale(1)") && file.contains("fill=\"none\""), "{file}");
        assert!(file.contains("d=\"M1 1\"") && file.contains("d=\"M2 2\"") && file.contains("<circle"), "{file}");
    }

    #[test]
    fn definitions_are_not_drawn() {
        let out = drawn("<body><svg id='s' viewBox='0 0 9 9'><defs><clipPath id='c'><rect width='9' height='9'/></clipPath></defs><g clip-path='url(#c)'><path d='M4 4'/></g><path style='display: none' d='M5 5'/></svg></body>");
        assert!(!out.contains("rect") && !out.contains("M5") && out.contains("M4 4"), "{out}");
    }

    #[test]
    fn use_that_names_itself_or_grows_without_end_stops() {
        let mut html = String::from("<body><svg id='s'><g id='l0'><path d='M0 0'/></g><use href='#s'/>");
        for level in 1..30 {
            html.push_str(&format!("<g id='l{level}'>{}</g>", format!("<use href='#l{}'/>", level - 1).repeat(10)));
        }
        html.push_str("</svg></body>");
        assert!(drawn(&html).len() < 4 * MAX_ADDED);
    }

    #[test]
    fn style_is_written_as_attributes() {
        let out = drawn("<head><style>:root{--ink:rgb(1,2,3)} .on{color:#00ff00;fill:currentColor} .p{stroke:var(--ink);stroke-width:2px;fill:#ff000080} .t{transform:translate(2px,3px)}</style></head><body class=on><svg id='s'><path class=p d='M1 1' fill='blue'/><g class=t style='color:red'><rect width='50%' height='10' fill='currentColor'/></g></svg></body>");
        assert!(out.starts_with("<svg fill=\"currentColor\""), "{out}");
        assert!(out.contains("stroke=\"#010203\"") && out.contains("stroke-width=\"2\"") && out.contains("fill=\"#ff0000\" fill-opacity=\"0.50"), "{out}");
        assert!(out.contains("matrix(1 0 0 1 2 3)") && out.contains("width=\"10\"") && out.contains("fill=\"#ff0000\" fill-opacity=\"1\""), "{out}");
    }

    #[test]
    fn gradients_are_written_whole_with_their_mean_colour() {
        let out = drawn("<body><svg id='s' viewBox='0 0 40 20'><defs><linearGradient id='a' x1='50%' x2='9'><stop stop-color='#000'/><stop offset='50%' style='stop-color:#fff;stop-opacity:.5'/></linearGradient><linearGradient id='b' href='#a' x2='5' gradientUnits='userSpaceOnUse'/></defs><path fill='url(#b)' d='M1 1'/><path stroke='url(#b)' d='M1 1'/><path fill='url(#gone)' d='M1 1'/></svg></body>");
        assert!(out.contains("fill=\"url(#p0) #7f7f7f\"") && out.contains("stroke=\"url(#p0) #7f7f7f\"") && out.contains("fill=\"none\""), "{out}");
        let ramp = "<defs><linearGradient id=\"p0\" gradientUnits=\"userSpaceOnUse\" x1=\"20\" x2=\"5\"><stop offset=\"0\" stop-color=\"#000000ff\"/><stop offset=\"50%\" stop-color=\"#ffffff80\"/></linearGradient></defs></svg>";
        assert!(out.ends_with(ramp), "{out}");
    }

    #[test]
    fn animations_are_shown_as_they_end() {
        let file = File::read("<svg viewBox='0 0 100 50'><style>.a{opacity:0;animation:in 1s forwards} .b{opacity:.5;animation:in 1s infinite} @keyframes in{to{opacity:1}}</style><path id='p'><animate attributeName='d' values='m0,25 h0 ; m0,25 h100' fill='freeze'/></path><text class='a' x='50%' text-anchor='middle'><textPath xlink:href='#p'>Hi &amp; <tspan>you</tspan></textPath></text><rect class='b' width='1' height='1'/></svg>");
        let out = file.markup().unwrap();
        assert!(out.contains("d=\"m0,25 h100\"") && out.contains(" x=\"50\" y=\"25\"") && out.contains("Hi &amp; <tspan"), "{out}");
        assert!(!out.contains("opacity=\"0\"") && out.contains("opacity=\"0.5\""), "{out}");
    }
}
