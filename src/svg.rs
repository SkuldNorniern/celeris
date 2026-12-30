//! SVG pictures taken apart for the embedder: runs of shapes, which it draws as vectors, and the
//! texts and pictures between them, in painting order.



use crate::dom::{Node, NodeType};
use crate::rendering::TextStyle;
use crate::rendering::transform::{IDENTITY, Matrix, mul, translation};
use crate::rendering::vector::{File, escaped, view_box};

/// The largest SVG file read.
const MAX_BYTES: usize = 16 * 1024 * 1024;
/// The most parts a picture is taken apart into: each repeats the groups it is in.
const MAX_PARTS: usize = 4096;
/// The most markup all parts have together.
const MAX_MARKUP: usize = 32 * 1024 * 1024;

/// An SVG picture, in the units of its view box.
#[derive(Debug, PartialEq)]
pub struct Picture {
    /// Left, top, width and height.
    pub view: [f32; 4],
    pub parts: Vec<Part>,
}

#[derive(Debug, PartialEq)]
pub enum Part {
    /// An `<svg>` of the same view box with shapes only.
    Shapes(String),
    Text(Label),
    Image(Embedded),
}

/// The words of one `<text>`.
#[derive(Debug, PartialEq)]
pub struct Label {
    /// From the text's units to the view box's.
    pub matrix: Matrix,
    pub chunks: Vec<Chunk>,
}

/// Words that follow one another from a place of their own.
#[derive(Debug, PartialEq)]
pub struct Chunk {
    /// Where the first baseline is.
    pub x: f32,
    pub y: f32,
    /// The part of its width that lies before `x`: 0, 0.5 or 1.
    pub anchor: f32,
    pub pieces: Vec<Piece>,
}

/// Words of one style.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub text: String,
    pub style: TextStyle,
    /// Red, green and blue; `None` is the colour the picture is drawn in.
    pub color: Option<[u8; 3]>,
    pub opacity: f32,
    /// How far this piece and all after it are moved.
    pub dx: f32,
    pub dy: f32,
    /// How far below the line its baseline is, as `dominant-baseline` says.
    pub drop: f32,
    /// The width it is spread to.
    pub width: Option<f32>,
}

/// A picture file inside the picture.
#[derive(Debug, PartialEq)]
pub struct Embedded {
    pub matrix: Matrix,
    pub data: Vec<u8>,
    pub x: f32,
    pub y: f32,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub opacity: f32,
    pub fit: Fit,
}

/// `preserveAspectRatio`, about the middle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    Stretch,
    Inside,
    Cover,
}

/// Whether a file or markup shows more than shapes that carry their own paint.
pub fn needs_reading(svg: &str) -> bool {
    ["<text", "<image", "<use", "<style", "<animate", "<set", "%\"", "%'", "style="].iter().any(|sign| svg.contains(sign)) || svg.matches("<svg").count() > 1
}

/// Reads an SVG file.
pub fn read_file(text: &str) -> Option<Picture> {
    if text.len() > MAX_BYTES {
        return None;
    }
    read_markup(&File::read(text).markup()?)
}

/// Reads the markup of a [`DisplayItem::Vector`](crate::rendering::DisplayItem::Vector).
pub fn read_markup(markup: &str) -> Option<Picture> {
    let nodes = crate::script::dom_tree::parse_fragment(markup);
    let svg = nodes.iter().find(|node| node.is_element("svg"))?;
    let view = view_box(svg)?;
    let [x, y, w, h] = view;
    let mut walk = Walk { open: vec![tag("svg", svg, &["viewBox"], &format!(" viewBox=\"{x} {y} {w} {h}\""))], shapes: String::new(), drawn: false, parts: Vec::new(), defs: String::new(), written: 0 };
    // They are written last.
    if let Some(defs) = svg.children().iter().find(|node| node.is_element("defs")) {
        walk.defs = whole(defs);
    }
    walk.shapes.push_str(&walk.open[0]);
    walk.children(svg, &State::default().inside(svg));
    walk.close_shapes();
    Some(Picture { view, parts: walk.parts })
}

/// What an element takes from those around it.
#[derive(Clone)]
struct State {
    matrix: Matrix,
    opacity: f32,
    fill: Option<[u8; 3]>,
    /// Without a fill nothing is painted.
    filled: bool,
    fill_opacity: f32,
    anchor: f32,
    /// `dominant-baseline`, as a part of the font size.
    drop: f32,
    font: TextStyle,
}

impl Default for State {
    fn default() -> Self {
        let font = TextStyle { families: ["serif".to_string()].into(), size: 16.0, weight: 400, line_height: 19.0, italic: false, tracking: 0.0 };
        Self { matrix: IDENTITY, opacity: 1.0, fill: Some([0; 3]), filled: true, fill_opacity: 1.0, anchor: 0.0, drop: 0.0, font }
    }
}

impl State {
    fn inside(&self, node: &Node) -> Self {
        let mut state = self.clone();
        let NodeType::Element { attributes, .. } = node.node_type() else { return state };
        for attribute in attributes {
            state.take(&attribute.name, attribute.value.trim());
        }
        state.font.line_height = state.font.size * 1.2;
        state
    }

    fn take(&mut self, name: &str, value: &str) {
        let number = || value.trim_end_matches("px").parse::<f32>().ok().filter(|n| n.is_finite());
        match name {
            "transform" => self.matrix = mul(self.matrix, matrix(value)),
            "opacity" => self.opacity *= number().unwrap_or(1.0).clamp(0.0, 1.0),
            "fill-opacity" => self.fill_opacity = number().unwrap_or(1.0).clamp(0.0, 1.0),
            "fill" => self.fill(value),
            "text-anchor" => self.anchor = match value {
                "middle" => 0.5,
                "end" => 1.0,
                _ => 0.0,
            },
            "dominant-baseline" | "alignment-baseline" => self.drop = drop_of(value),
            _ => self.letters(name, value, number()),
        }
    }

    fn fill(&mut self, value: &str) {
        // Text takes the colour given beside a gradient.
        let value = if value.starts_with("url(") { value.split_once(')').map_or("none", |(_, after)| after.trim()) } else { value };
        self.filled = value != "none";
        if value == "currentColor" {
            self.fill = None;
        } else if let Some((r, g, b, _)) = crate::css_color(value) {
            self.fill = Some([r, g, b]);
        }
    }

    fn letters(&mut self, name: &str, value: &str, number: Option<f32>) {
        match name {
            "font-size" => self.font.size = number.unwrap_or(self.font.size),
            "font-weight" => self.font.weight = number.map_or(self.font.weight, |n| n as u16),
            "font-style" => self.font.italic = value != "normal",
            "letter-spacing" => self.font.tracking = number.unwrap_or(0.0),
            "font-family" => self.font.families = value.split(',').map(|family| family.trim().trim_matches(['\'', '"']).to_string()).filter(|family| !family.is_empty()).collect::<Vec<_>>().into(),
            _ => {}
        }
    }
}

/// How far below its line a baseline lies, as a part of the font size.
fn drop_of(baseline: &str) -> f32 {
    match baseline {
        "middle" => 0.26,
        "central" => 0.35,
        "hanging" => 0.73,
        "text-before-edge" | "text-top" | "before-edge" => 0.9,
        "text-after-edge" | "text-bottom" | "after-edge" | "ideographic" => -0.2,
        _ => 0.0,
    }
}

struct Walk {
    /// The tags of the groups open here.
    open: Vec<String>,
    /// The shapes since the last text or picture.
    shapes: String,
    drawn: bool,
    parts: Vec<Part>,
    /// The gradients, which every part with one of them needs.
    defs: String,
    written: usize,
}

impl Walk {
    fn full(&self) -> bool {
        self.parts.len() >= MAX_PARTS || self.written >= MAX_MARKUP
    }

    fn children(&mut self, node: &Node, state: &State) {
        for child in node.children() {
            if self.full() {
                return;
            }
            self.element(child, state);
        }
    }

    fn element(&mut self, node: &Node, state: &State) {
        if node.is_element("g") {
            let tag = tag("g", node, &[], "");
            self.shapes.push_str(&tag);
            self.open.push(tag);
            crate::stack::grow(|| self.children(node, &state.inside(node)));
            self.open.pop();
            self.shapes.push_str("</g>");
        } else if node.is_element("text") {
            let label = label(node, &state.inside(node));
            self.part(label.map(Part::Text));
        } else if node.is_element("image") {
            self.part(embedded(node, &state.inside(node)).map(Part::Image));
        } else if let Some(name) = node.tag_name().filter(|name| *name != "defs") {
            self.shapes.push_str(&tag(name, node, &[], ""));
            self.shapes.push_str(&format!("</{name}>"));
            self.drawn = true;
        }
    }

    /// Adds a part over the shapes so far.
    fn part(&mut self, part: Option<Part>) {
        let Some(part) = part else { return };
        self.close_shapes();
        self.parts.push(part);
    }

    fn close_shapes(&mut self) {
        if !self.drawn {
            return;
        }
        let mut shapes = std::mem::replace(&mut self.shapes, self.open.concat());
        for _ in 1..self.open.len() {
            shapes.push_str("</g>");
        }
        if shapes.contains("url(#") {
            shapes.push_str(&self.defs);
        }
        shapes.push_str("</svg>");
        self.written += shapes.len() + self.shapes.len();
        self.parts.push(Part::Shapes(shapes));
        self.drawn = false;
    }
}

/// `node` and all in it.
fn whole(node: &Node) -> String {
    let Some(name) = node.tag_name() else { return String::new() };
    let inside: String = node.children().iter().map(whole).collect();
    format!("{}{inside}</{name}>", tag(name, node, &[], ""))
}

/// The opening tag of `node` with its attributes, except for `but`, and `more`.
fn tag(name: &str, node: &Node, but: &[&str], more: &str) -> String {
    let mut out = format!("<{name}");
    if let NodeType::Element { attributes, .. } = node.node_type() {
        for attribute in attributes.iter().filter(|a| !but.contains(&a.name.as_str())) {
            out.push_str(&format!(" {}=\"{}\"", attribute.name, escaped(&attribute.value)));
        }
    }
    out.push_str(more);
    out.push('>');
    out
}

fn embedded(node: &Node, state: &State) -> Option<Embedded> {
    let data = crate::data_url(node.get_attribute("href")?)?;
    let side = |name: &str| node.get_attribute(name).and_then(|text| text.trim().trim_end_matches("px").parse::<f32>().ok()).filter(|n| n.is_finite());
    let fit = match node.get_attribute("preserveAspectRatio") {
        Some(text) if text.contains("none") => Fit::Stretch,
        Some(text) if text.contains("slice") => Fit::Cover,
        _ => Fit::Inside,
    };
    let (width, height) = (side("width"), side("height"));
    Some(Embedded { matrix: state.matrix, data, x: side("x").unwrap_or(0.0), y: side("y").unwrap_or(0.0), width, height, opacity: state.opacity, fit })
}

fn label(node: &Node, state: &State) -> Option<Label> {
    let mut words = Words { chunks: Vec::new(), dx: 0.0, dy: 0.0, spaced: true };
    words.part(node, state);
    words.trim();
    words.chunks.retain(|chunk| !chunk.pieces.is_empty());
    (!words.chunks.is_empty()).then_some(Label { matrix: state.matrix, chunks: words.chunks })
}

/// The words of a text as they are read.
struct Words {
    chunks: Vec<Chunk>,
    /// The move that the next piece takes.
    dx: f32,
    dy: f32,
    /// Whether a space here would be the second one, or the first of the text.
    spaced: bool,
}

impl Words {
    /// Reads a `<text>` or `<tspan>` whose attributes `state` already has.
    fn part(&mut self, node: &Node, state: &State) {
        let places = |name: &str| node.get_attribute(name).map(|text| lengths(text, state.font.size)).unwrap_or_default();
        let (xs, ys) = (places("x"), places("y"));
        let at = |all: &[f32], i: usize| all.get(i).or(all.last()).copied();
        if self.chunks.is_empty() || !xs.is_empty() {
            let line = self.chunks.last().map_or(0.0, |chunk| chunk.y);
            self.trim();
            self.chunks.push(Chunk { x: at(&xs, 0).unwrap_or(0.0), y: at(&ys, 0).unwrap_or(line), anchor: state.anchor, pieces: Vec::new() });
        } else if let (Some(y), Some(chunk)) = (at(&ys, 0), self.chunks.last()) {
            self.dy += y - chunk.y;
        }
        self.dx += places("dx").first().copied().unwrap_or(0.0);
        self.dy += places("dy").first().copied().unwrap_or(0.0);
        let before = self.pieces();
        for child in node.children() {
            match child.node_type() {
                NodeType::Text(text) if xs.len() > 1 => self.spread(text, &xs, &ys, state),
                NodeType::Text(text) => self.piece(text, state),
                NodeType::Element { .. } => crate::stack::grow(|| self.part(child, &state.inside(child))),
                _ => {}
            }
        }
        if self.pieces() == before + 1
            && let Some(width) = places("textLength").first().filter(|width| **width > 0.0)
            && let Some(piece) = self.chunks.last_mut().and_then(|chunk| chunk.pieces.last_mut())
        {
            piece.width = Some(*width);
        }
    }

    fn pieces(&self) -> usize {
        self.chunks.iter().map(|chunk| chunk.pieces.len()).sum()
    }

    /// Text with a place for each character.
    fn spread(&mut self, text: &str, xs: &[f32], ys: &[f32], state: &State) {
        for (i, c) in text.trim().chars().take(MAX_PARTS).enumerate() {
            if i > 0 && i < xs.len() {
                let y = ys.get(i).or(ys.last()).copied().or(self.chunks.last().map(|chunk| chunk.y)).unwrap_or(0.0);
                self.chunks.push(Chunk { x: xs[i], y, anchor: state.anchor, pieces: Vec::new() });
            }
            self.piece(c.encode_utf8(&mut [0; 4]), state);
        }
    }

    /// Adds words, with each run of white space as one space.
    fn piece(&mut self, text: &str, state: &State) {
        let mut shown = String::with_capacity(text.len());
        for c in text.chars() {
            let space = matches!(c, ' ' | '\t' | '\n' | '\r');
            if !(space && self.spaced) {
                shown.push(if space { ' ' } else { c });
            }
            self.spaced = space;
        }
        let Some(chunk) = self.chunks.last_mut().filter(|_| !shown.is_empty()) else { return };
        chunk.pieces.push(Piece {
            text: shown,
            style: state.font.clone(),
            color: state.fill,
            opacity: if state.filled { state.opacity * state.fill_opacity } else { 0.0 },
            dx: std::mem::take(&mut self.dx),
            dy: std::mem::take(&mut self.dy),
            drop: state.drop * state.font.size,
            width: None,
        });
    }

    /// Drops the space at the end of the last chunk.
    fn trim(&mut self) {
        let Some(chunk) = self.chunks.last_mut() else { return };
        if let Some(piece) = chunk.pieces.last_mut() {
            piece.text.truncate(piece.text.trim_end_matches(' ').len());
            if piece.text.is_empty() {
                chunk.pieces.pop();
            }
        }
        self.spaced = true;
    }
}

/// A list of lengths, `em` against `font`.
fn lengths(text: &str, font: f32) -> Vec<f32> {
    text.split([' ', ',', '\n', '\t'])
        .filter(|part| !part.is_empty())
        .map_while(|part| match part.strip_suffix("em") {
            Some(ems) => ems.trim_end_matches('r').parse::<f32>().ok().map(|n| n * if ems.ends_with('r') { 16.0 } else { font }),
            None => part.trim_end_matches("px").parse().ok(),
        })
        .filter(|n| n.is_finite())
        .take(MAX_PARTS)
        .collect()
}

/// A `transform` attribute; what cannot be read changes nothing.
fn matrix(text: &str) -> Matrix {
    text.split(')').filter_map(|step| step.split_once('(')).fold(IDENTITY, |all, (name, numbers)| {
        let numbers: Vec<f32> = numbers.split([' ', ',', '\n', '\t']).filter_map(|part| part.parse().ok()).collect();
        mul(all, step(name.trim_matches([' ', ',', '\n', '\t']), &numbers))
    })
}

fn step(name: &str, numbers: &[f32]) -> Matrix {
    match (name, numbers) {
        ("translate", [x]) => translation(*x, 0.0),
        ("translate", [x, y]) => translation(*x, *y),
        ("scale", [s]) => [*s, 0.0, 0.0, *s, 0.0, 0.0],
        ("scale", [x, y]) => [*x, 0.0, 0.0, *y, 0.0, 0.0],
        ("rotate", [angle]) => turn(*angle),
        ("rotate", [angle, x, y]) => mul(translation(*x, *y), mul(turn(*angle), translation(-x, -y))),
        ("skewX", [angle]) => [1.0, 0.0, angle.to_radians().tan(), 1.0, 0.0, 0.0],
        ("skewY", [angle]) => [1.0, angle.to_radians().tan(), 0.0, 1.0, 0.0, 0.0],
        ("matrix", [a, b, c, d, e, f]) => [*a, *b, *c, *d, *e, *f],
        _ => IDENTITY,
    }
}

fn turn(degrees: f32) -> Matrix {
    let (sin, cos) = degrees.to_radians().sin_cos();
    [cos, sin, -sin, cos, 0.0, 0.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(picture: &Picture) -> Vec<&Label> {
        picture.parts.iter().filter_map(|part| if let Part::Text(label) = part { Some(label) } else { None }).collect()
    }

    #[test]
    fn a_badge_has_its_words_and_logo_over_its_shapes() {
        let picture = read_file("<svg xmlns='http://www.w3.org/2000/svg' width='104.75' height='28'><title>B</title><g><rect width='104.75' height='28' fill='#f5792a'/></g><g fill='#fff' text-anchor='middle' font-family='Verdana,sans-serif' font-size='100'><image x='9' y='7' width='14' height='14' href='data:image/svg+xml;base64,PHN2Zy8+'/><text transform='scale(.1)' x='623.75' y='175' textLength='607.5' font-weight='bold'>BLENDER</text></g><rect width='1' height='1'/></svg>").unwrap();
        assert_eq!(picture.view, [0.0, 0.0, 104.75, 28.0]);
        let [Part::Shapes(under), Part::Image(logo), Part::Text(label), Part::Shapes(over)] = picture.parts.as_slice() else { panic!("{picture:?}") };
        assert!(under.contains("#f5792a") && under.ends_with("</svg>") && over.contains("<rect") && !over.contains("#f5792a"), "{under} {over}");
        assert_eq!((logo.data.as_slice(), logo.x, logo.width, logo.fit), (&b"<svg/>"[..], 9.0, Some(14.0), Fit::Inside));
        let chunk = &label.chunks[0];
        assert_eq!((label.matrix[0], chunk.x, chunk.y, chunk.anchor), (0.1, 623.75, 175.0, 0.5));
        let piece = &chunk.pieces[0];
        assert_eq!((piece.text.as_str(), piece.color, piece.width, piece.style.size, piece.style.weight), ("BLENDER", Some([255; 3]), Some(607.5), 100.0, 700));
        assert_eq!(piece.style.families[0], "Verdana");
    }

    #[test]
    fn parts_of_a_text_follow_or_stand_on_their_own() {
        let picture = read_file("<svg viewBox='0 0 9 9'><text x='1' y='2' font-size='10' fill='currentColor'>\n  one <tspan dy='.5em' font-weight='bold'>two </tspan> <tspan x='3' y='4'>three</tspan></text><text x='1 2 3' y='5'>abc</text></svg>").unwrap();
        let labels = texts(&picture);
        let chunks = &labels[0].chunks;
        assert_eq!(chunks[0].pieces.iter().map(|piece| (piece.text.as_str(), piece.dy, piece.style.weight)).collect::<Vec<_>>(), [("one ", 0.0, 400), ("two", 5.0, 700)]);
        assert_eq!((chunks[1].x, chunks[1].y, chunks[1].pieces[0].text.as_str(), chunks[1].pieces[0].color), (3.0, 4.0, "three", None));
        assert_eq!(labels[1].chunks.iter().map(|chunk| chunk.x).collect::<Vec<_>>(), [1.0, 2.0, 3.0]);
    }

    #[test]
    fn every_part_has_the_gradients_it_names() {
        let picture = read_file("<svg viewBox='0 0 9 9'><rect width='9' height='9' fill='url(#a)'/><text y='9' fill='url(#a)'>x</text><rect width='1' height='1' fill='url(#a)'/><linearGradient id='a'><stop stop-color='#000'/><stop offset='1' stop-color='#fff'/></linearGradient></svg>").unwrap();
        let [Part::Shapes(under), Part::Text(label), Part::Shapes(over)] = picture.parts.as_slice() else { panic!("{picture:?}") };
        for shapes in [under, over] {
            assert_eq!(shapes.matches("<linearGradient id=\"p0\"").count(), 1, "{shapes}");
            assert_eq!(shapes.matches("<stop ").count(), 2, "{shapes}");
        }
        assert_eq!(label.chunks[0].pieces[0].color, Some([0x7f; 3]));
    }

    #[test]
    fn a_file_loads_nothing_and_ends() {
        let picture = read_file("<svg viewBox='0 0 9 9'><image href='https://example.com/a.png' width='1' height='1'/><use href='https://example.com/a.svg#x'/><script>while(1);</script></svg>").unwrap();
        assert!(picture.parts.is_empty(), "{picture:?}");
        assert!(read_file("<html></html>").is_none() && read_file("").is_none());
        let deep = format!("<svg viewBox='0 0 9 9'>{}{}</svg>", "<g transform='scale(1)'>".repeat(400), "<path d='M0 0'/><text>x</text>".repeat(9000));
        let deep = read_file(&deep).unwrap();
        assert!(deep.parts.len() <= MAX_PARTS + 2);
        read_file(&format!("<svg viewBox='0 0 9 9'><text>{}x", "<tspan>".repeat(50_000)));
    }
}
