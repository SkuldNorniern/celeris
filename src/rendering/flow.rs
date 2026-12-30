//! Layout: turns the DOM plus its cascade into positioned boxes and then a
//! display list.
//!
//! Boxes come from CSS `display`: block flow (blocks stacked, inline content
//! in line boxes), inline-blocks as atoms inside lines, flex containers,
//! simple tables, list items, absolutely positioned boxes and replaced
//! elements (images, form controls). Every box is laid out relative to its
//! parent and flattened to page coordinates at the end.
//!
//! Shrink-to-fit widths (inline-blocks, flex items, table cells, absolute
//! boxes) use max-content and min-content widths, measured by laying the
//! subtree out in measuring mode; both are cached per element.

mod reuse;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::FontLine;
use super::pins::Insets;
use super::{animation, background, grid};
use super::computed::{self, Align, ClipShape, ContentSize, Display, Items, Justify, Len, LineAlign, LineDots, ListStyle, Position, Style, Viewport};
use super::{Color, ControlKind, DisplayItem, DisplayList, TextMeasure, TextStyle};
use crate::css::style::{Cascade, Pseudo, generated_text_id, host_of, is_pseudo_key, pseudo_key};
use crate::dom::{Node, NodeType};
use crate::script::profile;

const INFINITE: f32 = 1.0e7;
/// Room from here up is no limit: `INFINITE`, less the margins and padding on the way in.
const UNBOUNDED: f32 = 5.0e6;
/// Space between a list marker and the item's text.
const MARKER_GAP: f32 = 8.0;
const PLACEHOLDER: Color = Color::new(117, 117, 117, 255);
/// The colour of the browser's own controls.
const ACCENT: Color = Color::new(0, 117, 255, 255);
const WHITE: Color = Color::new(255, 255, 255, 255);

/// An image file that has loaded.
#[derive(Clone, Debug)]
pub struct LoadedImage {
    /// Intrinsic size in CSS pixels, from the file header.
    pub width: f32,
    pub height: f32,
    pub data: Arc<[u8]>,
    /// Whether the page's scripts may read it: it is of the page's own site, or its site lets them.
    pub readable: bool,
}

/// Loaded images by the source written in the page (see [`image_source`]).
pub type ImageSizes = HashMap<String, LoadedImage>;

/// What a layout needs to know about text fields: the focused field's caret (node, character
/// offset) and the horizontal scroll each field keeps. Set around a layout by `LayoutService`.
#[derive(Default)]
pub struct FieldView {
    pub caret: Option<(usize, usize)>,
    pub scrolls: HashMap<usize, f32>,
}

thread_local! {
    static FIELD_VIEW: RefCell<FieldView> = RefCell::new(FieldView::default());
}

/// Runs `work` with the field view of the layout in progress.
pub fn with_field_view<R>(view: &mut FieldView, work: impl FnOnce() -> R) -> R {
    FIELD_VIEW.with(|cell| std::mem::swap(&mut *cell.borrow_mut(), view));
    let result = work();
    FIELD_VIEW.with(|cell| std::mem::swap(&mut *cell.borrow_mut(), view));
    result
}

/// Computed styles kept from one layout to the next: an element with the same declarations,
/// attributes and parent style has the same style.
#[derive(Default)]
pub struct Kept {
    /// What every style depends on: the viewport, quirks mode and the root's font size.
    around: (u32, u32, bool),
    rem: u32,
    styles: HashMap<usize, KeptStyle>,
    boxes: reuse::KeptBoxes,
}

struct KeptStyle {
    own: Option<Arc<Vec<crate::css::rules::Declaration>>>,
    attributes: u64,
    parent: u64,
    style: Rc<Style>,
}

impl KeptStyle {
    fn fits(&self, own: Option<&Arc<Vec<crate::css::rules::Declaration>>>, attributes: u64, parent: u64) -> bool {
        let same = match (&self.own, own) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        };
        same && self.attributes == attributes && self.parent == parent
    }
}

thread_local! {
    static KEPT: RefCell<Kept> = RefCell::new(Kept::default());
    /// The number of the last style computed.
    static STAMP: Cell<u64> = const { Cell::new(0) };
}

/// Runs `work`, a layout, with the styles kept from the page's last one.
pub fn with_kept<R>(kept: &mut Kept, work: impl FnOnce() -> R) -> R {
    KEPT.with(|cell| std::mem::swap(&mut *cell.borrow_mut(), kept));
    let result = work();
    KEPT.with(|cell| std::mem::swap(&mut *cell.borrow_mut(), kept));
    result
}

thread_local! {
    static MOTION: RefCell<animation::Motion> = RefCell::new(animation::Motion::default());
}

/// Runs `work`, a layout, with the page's running animations.
pub fn with_motion<R>(motion: &mut animation::Motion, work: impl FnOnce() -> R) -> R {
    MOTION.with(|cell| std::mem::swap(&mut *cell.borrow_mut(), motion));
    let result = work();
    MOTION.with(|cell| std::mem::swap(&mut *cell.borrow_mut(), motion));
    result
}

/// A number for a style unlike any before.
pub(super) fn next_stamp() -> u64 {
    STAMP.with(|stamp| {
        stamp.set(stamp.get() + 1);
        stamp.get()
    })
}

/// Laid-out child documents of `<iframe>` elements, by the iframe's node ID.
pub type Frames = HashMap<usize, Arc<DisplayList>>;

/// What an `<img>` (or `<input type=image>`) names in its `src`, or the first file of its
/// `srcset`. [`picked_sources`] knows better when there is a choice.
pub fn image_source(node: &Node) -> Option<String> {
    if let Some(src) = node.get_attribute("src").map(str::trim).filter(|s| !s.is_empty()) {
        return Some(src.to_string());
    }
    let srcset = node.get_attribute("srcset")?;
    srcset.split_whitespace().next().map(|s| s.trim_end_matches(',').to_string()).filter(|s| !s.is_empty())
}

/// The file each `<img>` with a choice of them uses: from the `<source>`s of its `<picture>`,
/// or its own `srcset`.
pub fn picked_sources(root: &Node, media: &crate::css::style::Media) -> HashMap<usize, String> {
    fn own(node: &Node, media: &crate::css::style::Media) -> Option<String> {
        let src = node.get_attribute("src").map(str::trim).filter(|s| !s.is_empty());
        crate::images::pick(node.get_attribute("srcset")?, node.get_attribute("sizes"), src, media).map(str::to_string)
    }
    fn walk(node: &Node, media: &crate::css::style::Media, out: &mut HashMap<usize, String>) {
        if node.is_element("img") {
            if let Some(source) = own(node, media) {
                out.insert(node.id(), source);
            }
            return;
        }
        for child in node.children() {
            walk(child, media, out);
        }
        if node.is_element("picture") {
            let mut picked = None;
            for child in node.children() {
                if child.is_element("source") && picked.is_none() {
                    let fits = child.get_attribute("media").is_none_or(|m| crate::css::style::media_matches(m, media));
                    if fits && crate::images::supported(child.get_attribute("type")) {
                        picked = child.get_attribute("srcset").and_then(|s| crate::images::pick(s, child.get_attribute("sizes"), None, media));
                    }
                } else if child.is_element("img") {
                    if let Some(source) = picked {
                        out.insert(child.id(), source.to_string());
                    }
                    break;
                }
            }
        }
    }
    let mut out = HashMap::new();
    walk(root, media, &mut out);
    out
}

/// Lays out the document rooted at `root` (normally `<html>`) for a
/// viewport and returns what to paint.
pub fn layout(root: &Node, cascade: &Cascade, measure: &dyn TextMeasure, viewport: Viewport, images: &ImageSizes, frames: &Frames, scrolls: &HashMap<usize, f32>) -> DisplayList {
    // `::before` / `::after` boxes become real children of a copy of the
    // tree, styled by their own cascade entries.
    if cascade.keys().any(|key| is_pseudo_key(*key)) {
        let mut styled = cascade.clone();
        let tree = profile::part(profile::GENERATED, || with_generated_content(root, cascade, &mut styled, &mut Counters::default()));
        let lay = || layout_tree(&tree, &styled, measure, viewport, images, frames, scrolls);
        let list = lay();
        reuse::check(&list, lay);
        return list;
    }
    let lay = || layout_tree(root, cascade, measure, viewport, images, frames, scrolls);
    let list = lay();
    reuse::check(&list, lay);
    list
}

/// What of `node` is laid out: all its children, but only the summary of a closed `<details>`.
pub(super) fn shown(node: &Node) -> impl Iterator<Item = &Node> {
    let closed = node.is_element("details") && node.get_attribute("open").is_none();
    let summary = if closed { node.children().iter().find(|child| child.is_element("summary")).map(Node::id) } else { None };
    node.children().iter().filter(move |child| !closed || summary == Some(child.id()) || child.is_element(GENERATED_TAG))
}

/// The tag of a generated `::before` / `::after` box.
pub const GENERATED_TAG: &str = "::pseudo";

/// A copy of `node` with the boxes its `content` declarations generate.
fn with_generated_content(node: &Node, cascade: &Cascade, out: &mut Cascade, counters: &mut Counters) -> Node {
    if !matches!(node.node_type(), NodeType::Element { .. }) {
        return node.clone();
    }
    let mut copy = node.without_children();
    if let Some(own) = cascade.get(&node.id()) {
        counters.enter(own);
    }
    counters.depth += 1;
    let before = generated(node, Pseudo::Before, cascade, out, counters);
    copy.children_mut().extend(before);
    for child in node.children() {
        copy.children_mut().push(with_generated_content(child, cascade, out, counters));
    }
    let after = generated(node, Pseudo::After, cascade, out, counters);
    copy.children_mut().extend(after);
    counters.depth -= 1;
    counters.leave();
    copy
}

/// The `::before` or `::after` box of `node`, if its `content` makes one.
fn generated(node: &Node, pseudo: Pseudo, cascade: &Cascade, out: &mut Cascade, counters: &mut Counters) -> Option<Node> {
    let declarations = cascade.get(&pseudo_key(node.id(), pseudo))?;
    counters.enter(declarations);
    let text = generated_text(node, declarations, counters)?;
    let key = pseudo_key(node.id(), pseudo);
    let mut generated = Node::with_id(NodeType::Element { tag_name: GENERATED_TAG.into(), attributes: Vec::new(), events: Vec::new() }, key);
    if !text.is_empty() {
        generated.children_mut().push(Node::with_id(NodeType::Text(text), generated_text_id(key)));
    }
    out.insert(key, Arc::clone(declarations));
    Some(generated)
}

/// The CSS counters in scope at a place in the document.
#[derive(Default)]
struct Counters {
    /// Each counter's open instances, innermost last, with the depth of the element that made it.
    open: HashMap<String, Vec<(usize, i32)>>,
    depth: usize,
}

impl Counters {
    /// Applies an element's `counter-reset`, `counter-increment` and `counter-set`.
    fn enter(&mut self, own: &[crate::css::rules::Declaration]) {
        for (property, default) in [("counter-reset", 0), ("counter-increment", 1), ("counter-set", 0)] {
            let Some(declaration) = own.iter().rev().find(|d| d.property == property) else { continue };
            for (name, n) in computed::counters(&declaration.value, default) {
                let depth = self.depth;
                let instances = self.open.entry(name).or_default();
                match instances.last_mut() {
                    // A sibling's counter of the same name starts over.
                    Some((made, value)) if property == "counter-reset" && *made == depth => *value = n,
                    Some((_, value)) if property == "counter-increment" => *value += n,
                    Some((_, value)) if property == "counter-set" => *value = n,
                    _ => instances.push((depth, n)),
                }
            }
        }
    }

    /// Closes the counters made inside the element at the current depth.
    fn leave(&mut self) {
        let depth = self.depth;
        for instances in self.open.values_mut() {
            while instances.last().is_some_and(|(made, _)| *made > depth) {
                instances.pop();
            }
        }
    }

    fn values(&self, name: &str) -> Vec<i32> {
        self.open.get(name).filter(|open| !open.is_empty()).map_or_else(|| vec![0], |open| open.iter().map(|(_, n)| *n).collect())
    }
}

/// What `content` generates: `None` for `none`/`normal` (no box), else the
/// text of its strings, counters and `attr()` values (possibly empty).
fn generated_text(node: &Node, declarations: &[crate::css::rules::Declaration], counters: &Counters) -> Option<String> {
    use crate::css::values::Value;
    let content = declarations.iter().rev().find(|d| d.property == "content")?;
    fn piece(node: &Node, value: &Value, counters: &Counters, out: &mut String) -> bool {
        match value {
            Value::String(text) => out.push_str(text),
            Value::Function(name, args) if name.eq_ignore_ascii_case("attr") => {
                if let Some(Value::Keyword(attribute) | Value::String(attribute)) = args.first() {
                    out.push_str(node.get_attribute(attribute).unwrap_or(""));
                }
            }
            Value::Function(name, args) if name.eq_ignore_ascii_case("counter") || name.eq_ignore_ascii_case("counters") => {
                let args: Vec<&Value> = args.iter().flat_map(|a| if let Value::Multiple(inner) = a { inner.iter().collect() } else { vec![a] }).collect();
                let Some(Value::Keyword(counter)) = args.first() else { return true };
                let values = counters.values(counter);
                if let Some(Value::String(between)) = args.get(1) {
                    let style = computed::counter_style(args.get(2).copied());
                    out.push_str(&values.iter().map(|n| style.counter(*n)).collect::<Vec<_>>().join(between));
                } else {
                    out.push_str(&computed::counter_style(args.get(1).copied()).counter(values.last().copied().unwrap_or(0)));
                }
            }
            Value::Multiple(parts) => {
                for part in parts {
                    if !piece(node, part, counters, out) {
                        return false;
                    }
                }
            }
            Value::Keyword(word) if matches!(word.to_ascii_lowercase().as_str(), "none" | "normal") => return false,
            // Quotes and images generate nothing visible here yet.
            _ => {}
        }
        true
    }
    let mut text = String::new();
    piece(node, &content.value, counters, &mut text).then_some(text)
}


fn layout_tree(root: &Node, cascade: &Cascade, measure: &dyn TextMeasure, viewport: Viewport, images: &ImageSizes, frames: &Frames, scrolls: &HashMap<usize, f32>) -> DisplayList {
    let context = Context {
        cascade,
        measure,
        viewport,
        images,
        picks: picked_sources(root, &crate::css::style::Media { width: viewport.width, height: viewport.height, dark: false }),
        frames,
        sprites: super::vector::Sprites::new(root),
        scrolls,
        styles: RefCell::new(HashMap::new()),
        vars: Default::default(),
        max_content: RefCell::new(HashMap::new()),
        probed: Cell::new(None),
        items: RefCell::new(HashMap::new()),
        min_content: RefCell::new(HashMap::new()),
        floats: RefCell::new(vec![Vec::new()]),
        origin: Cell::new((0.0, 0.0)),
        // The initial containing block is the viewport.
        cb_height: Cell::new(viewport.height),
        font_lines: RefCell::new(HashMap::new()),
        content_floor: RefCell::new(HashMap::new()),
        canvas: Cell::new(None),
        in_flow: Cell::new(false),
        joined: Cell::new((false, false)),
        trailing: Cell::new(0.0),
        item_number: Cell::new(None),
        indent: Cell::new(0.0),
        lead: RefCell::new(None),
        prints: RefCell::new(HashMap::new()),
        pictures: Cell::new(None),
    };
    let mut initial = Style::initial();
    initial.font_line = measure.font_line(&initial.text_style());
    let initial = Rc::new(initial);
    let mut list = DisplayList::new();
    // The document node itself has no box; lay its element out.
    let (node, parent) = if root.is_element("#document") {
        match root.children().iter().find(|c| matches!(c.node_type(), NodeType::Element { .. })) {
            Some(html) => (html, initial),
            None => return list,
        }
    } else {
        (root, initial)
    };
    computed::set_rem(None);
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        let around = (viewport.width.to_bits(), viewport.height.to_bits(), computed::quirks());
        if kept.around != around {
            kept.around = around;
            kept.styles.clear();
        }
    });
    let style = context.style(node, &parent);
    computed::set_rem(Some(style.font_size));
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        // Every `rem` counts by the root's font size.
        if kept.rem != style.font_size.to_bits() {
            kept.rem = style.font_size.to_bits();
            kept.styles.retain(|id, _| *id == node.id());
        }
        // The styles of elements that are gone.
        if kept.styles.len() > cascade.len() * 2 + 64 {
            kept.styles.retain(|id, _| cascade.contains_key(id));
        }
    });
    if style.display == Display::None {
        return list;
    }
    // The root's pictures, or else the body's, are painted on the canvas instead of their box.
    let body = node.children().iter().find(|c| c.is_element("body")).map(|body| (body.id(), context.style(body, &style)));
    let pictures = match &body {
        _ if style.layers.is_some() => Some((node.id(), Rc::clone(&style))),
        Some((id, s)) if style.background.is_none() && s.layers.is_some() && s.display != Display::None => Some((*id, Rc::clone(s))),
        _ => None,
    };
    context.canvas.set(pictures.as_ref().map(|(id, _)| *id));
    profile::part(profile::PRINTS, || context.take_prints(node, &parent));
    let laid = profile::part(profile::PLACE, || context.layout_box(node, &style, viewport.width, viewport.width, Sizing::fill(), false));
    // The root's background, or else the body's, covers the whole canvas.
    let canvas = style.background.or_else(|| {
        node.children()
            .iter()
            .find(|c| c.is_element("body"))
            .and_then(|body| context.style(body, &style).background)
    });
    list.canvas = canvas;
    let mut frag = laid.frag;
    frag.x += laid.margin[3];
    frag.y += laid.margin[0];
    let page_h = (frag.h + laid.margin[0] + laid.margin[2]).max(viewport.height);
    let html_positioned = style.position != Position::Static;
    let mut waiting: std::collections::VecDeque<_> = context.escaped(node, true, html_positioned).into();
    let mut found = spots(&frag, waiting.make_contiguous());
    while let Some((node, s)) = waiting.pop_front() {
        let (at_x, at_y, lean) = found.get(&node.id()).map_or((0.0, 0.0, [0.0; 2]), |(x, y, lean)| (x + frag.x, y + frag.y, *lean));
        let mut placed = context.layout_absolute(node, &s, viewport.width, if s.position == Position::Fixed { viewport.height } else { page_h }, at_x, at_y, lean);
        placed.x -= frag.x;
        placed.y -= frag.y;
        placed.fixed = s.position == Position::Fixed;
        frag.overlays.push(placed);
        // Fixed boxes inside this one had no style until it was laid out.
        let inner = context.escaped(node, true, true);
        if !inner.is_empty() {
            found.extend(spots(&frag, &inner));
            waiting.extend(inner);
        }
    }
    context.drop_old_boxes();
    profile::part(profile::PAINT, || super::stacking::paint(root, &frag, &mut list));
    if canvas.is_some() || pictures.is_some() {
        // Content can overflow a root sized to the viewport (`height: 100%`).
        let bottom = list.items().iter().fold(page_h, |max, item| match item {
            DisplayItem::Rectangle { y, height, .. } => max.max(y + height),
            DisplayItem::Text { y, style, .. } => max.max(y + style.line_height),
            _ => max,
        });
        let mut under = Vec::new();
        if let Some(color) = canvas {
            under.push(rect(0.0, 0.0, viewport.width, bottom, color));
        }
        if let Some(layers) = pictures.as_ref().and_then(|(_, s)| s.layers.as_deref()) {
            let image = |url: &str| images.get(url).map(|i| (i.width, i.height, Arc::clone(&i.data)));
            background::paint(layers, [0.0, 0.0, viewport.width, bottom], [0.0; 4], [frag.x, frag.y, frag.w, frag.h], 1.0, &image, &mut under);
        }
        list.insert_under(under);
    }
    list
}

struct Context<'a> {
    cascade: &'a Cascade,
    measure: &'a dyn TextMeasure,
    viewport: Viewport,
    images: &'a ImageSizes,
    /// The file of each `<img>` that has a choice of them.
    picks: HashMap<usize, String>,
    frames: &'a Frames,
    sprites: super::vector::Sprites<'a>,
    /// The scroll offset of each scroll container, by element.
    scrolls: &'a HashMap<usize, f32>,
    styles: RefCell<HashMap<usize, Rc<Style>>>,
    /// Tables of custom properties, by lists of `cascade` and what they inherit.
    vars: computed::SharedVars,
    max_content: RefCell<HashMap<usize, f32>>,
    /// The box whose own content is being measured: its width keywords wait for the answer.
    probed: Cell<Option<usize>>,
    /// Flex items laid out at a width and height: an outer flex box that resizes an inner one
    /// lays the same items out again.
    items: RefCell<HashMap<(usize, [u32; 4]), Laid>>,
    min_content: RefCell<HashMap<usize, f32>>,
    /// Floats of each open block formatting context, innermost last, in
    /// that context's coordinates.
    floats: RefCell<Vec<Vec<FloatBox>>>,
    /// Border-box origin of the box being laid out, in its formatting
    /// context's coordinates.
    origin: Cell<(f32, f32)>,
    /// Content height of the containing block when it is definite, else
    /// `INFINITE`: what percentage heights resolve against.
    cb_height: Cell<f32>,
    /// The metrics of the fonts used so far, by family list, size, weight and slant.
    #[allow(clippy::type_complexity)]
    font_lines: RefCell<HashMap<(Arc<[String]>, u32, u16, bool), FontLine>>,
    /// The least width of the content of flex items that have a width of their own.
    content_floor: RefCell<HashMap<usize, f32>>,
    /// The element whose background pictures the canvas paints.
    canvas: Cell<Option<usize>>,
    /// Set just before a block is laid out in its parent's flow: its margins may join its children's.
    in_flow: Cell<bool>,
    /// Whether the first child's top margin and the last child's bottom margin already belong to
    /// the box whose flow is laid out next.
    joined: Cell<(bool, bool)>,
    /// The bottom margin the last flow left for its box to take.
    trailing: Cell<f32>,
    /// The number of the list item about to be laid out.
    item_number: Cell<Option<i32>>,
    /// The indent of the next first line, and the inside marker that goes before its text.
    indent: Cell<f32>,
    lead: RefCell<Option<(String, Rc<Style>)>>,
    /// What the boxes worth keeping are made of, by element.
    prints: RefCell<HashMap<usize, u64>>,
    /// A hash of the loaded pictures.
    pictures: Cell<Option<u64>>,
}

/// A placed float's margin box.
#[derive(Clone, Copy)]
struct FloatBox {
    right: bool,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// The boxes inside a box. Copies share them until one changes: a flex item is kept for the case
/// that it is laid out the same way again, which must not cost its whole content twice.
#[derive(Default, Clone)]
pub(super) struct Boxes(Rc<Vec<Frag>>);

impl Boxes {
    fn into_vec(self) -> Vec<Frag> {
        Rc::unwrap_or_clone(self.0)
    }
}

impl From<Vec<Frag>> for Boxes {
    fn from(boxes: Vec<Frag>) -> Self {
        Self(Rc::new(boxes))
    }
}

impl std::ops::Deref for Boxes {
    type Target = Vec<Frag>;
    fn deref(&self) -> &Vec<Frag> {
        &self.0
    }
}

impl std::ops::DerefMut for Boxes {
    fn deref_mut(&mut self) -> &mut Vec<Frag> {
        Rc::make_mut(&mut self.0)
    }
}

/// A laid-out box. Coordinates are relative to the parent's border box.
#[derive(Default, Clone)]
pub(super) struct Frag {
    /// The element whose border box this fragment is, for geometry queries.
    pub(super) element: Option<usize>,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
    /// Background and borders, relative to this box.
    pub(super) decoration: Vec<DisplayItem>,
    /// Text, images and links, relative to this box.
    pub(super) items: Vec<DisplayItem>,
    pub(super) children: Boxes,
    /// Painted after in-flow children (positioned boxes).
    pub(super) overlays: Vec<Frag>,
    /// The `z-index` of a positioned box (0 for auto): overlays paint in this order.
    pub(super) z_index: i32,
    /// A positioned box with a `z-index`: it paints after the in-flow content around it.
    pub(super) stacked: bool,
    /// `position: relative`: at level 0, over what is not positioned.
    pub(super) positioned: bool,
    /// It keeps the layers of its descendants together for another reason, such as a filter.
    pub(super) isolated: bool,
    /// The box's own transform (not translation only), relative to its top-left corner.
    pub(super) transform: Option<[f32; 6]>,
    /// For a scroll container (`overflow: auto` or `scroll`): how far its content reaches
    /// below the top of the box, the extent a scroll moves within.
    pub(super) scroll_extent: Option<f32>,
    /// `overflow` other than visible: content shows only in this rectangle
    /// (the padding box), relative to this box.
    pub(super) clip: Option<[f32; 4]>,
    /// The box this one is painted by is its containing block, whose `overflow` cuts it.
    pub(super) contained: bool,
    /// The `opacity` of the box with all its content, when below 1.
    pub(super) fade: Option<f32>,
    /// The `clip-path` everything of this box shows in, relative to it.
    pub(super) shape: Option<DisplayItem>,
    /// The widths of the borders, then of the padding, when there are any.
    pub(super) edges: Option<Box<[f32; 8]>>,
    /// `position: fixed`: the box stays on screen while the document scrolls.
    pub(super) fixed: bool,
    /// `position: sticky`, with the insets it keeps.
    pub(super) sticky: Option<Insets>,
    /// The root's or the body's `overflow`, which is the document's unless the box scrolls itself.
    pub(super) viewport_clip: bool,
    /// The corner radii of `clip`.
    pub(super) clip_radii: [f32; 4],
    /// The `href` of an `<a>` this box is, so the whole box is a link.
    pub(super) href: Option<String>,
    /// The DOM node this box is, for clicks (none for hidden or pointer-less boxes).
    pub(super) node: Option<usize>,
    /// Regions of text owned by inline elements, relative to this box.
    pub(super) regions: Vec<(usize, [f32; 4])>,
    /// Text runs with their character boundaries, relative to this box.
    pub(super) text_runs: Vec<crate::rendering::TextRun>,
    /// Not a box: where the positioned element of this id would have been in the flow.
    pub(super) spot: Option<(usize, Lean)>,
}

/// How much of an absolute box's own width and height lies before the place it is put at:
/// 0 starts there, a half is centred on it, 1 ends there.
pub(super) type Lean = [f32; 2];

/// Finds where the elements in `wanted` would have been, relative to `frag`, which is at `(x, y)`.
fn find_spots(frag: &Frag, x: f32, y: f32, wanted: &[usize], found: &mut HashMap<usize, (f32, f32, Lean)>) {
    for child in frag.children.iter().chain(&frag.overlays) {
        if found.len() == wanted.len() {
            return;
        }
        match child.spot {
            Some((id, lean)) if wanted.contains(&id) => {
                found.insert(id, (x + child.x, y + child.y, lean));
            }
            Some(_) => {}
            None => find_spots(child, x + child.x, y + child.y, wanted, found),
        }
    }
}

/// The spots of the boxes in `escaped` that have an axis without an inset.
fn spots(frag: &Frag, escaped: &[(&Node, Rc<Style>)]) -> HashMap<usize, (f32, f32, Lean)> {
    let wanted: Vec<usize> = escaped.iter().filter(|(_, s)| needs_spot(s)).map(|(node, _)| node.id()).collect();
    let mut found = HashMap::new();
    if !wanted.is_empty() {
        find_spots(frag, 0.0, 0.0, &wanted, &mut found);
    }
    found
}

fn needs_spot(style: &Style) -> bool {
    let auto = |a: usize, b: usize| style.inset[a].is_auto() && style.inset[b].is_auto();
    auto(0, 2) || auto(1, 3)
}

#[derive(Clone)]
struct Laid {
    frag: Frag,
    /// Resolved margins; `auto` counts as zero here.
    margin: [f32; 4],
    auto_margin: [bool; 4],
    /// Distance from the top of the margin box to the first baseline.
    baseline: Option<f32>,
}

/// How a box's width is chosen.
#[derive(Clone, Copy)]
struct Sizing {
    /// Border-box width decided by the parent (flex, table, shrink-to-fit).
    width: Option<f32>,
    /// Border-box height decided by the parent.
    height: Option<f32>,
    /// Measuring: auto widths shrink to their content.
    measure: bool,
}

impl Sizing {
    fn fill() -> Self {
        Sizing { width: None, height: None, measure: false }
    }

    fn measure() -> Self {
        Sizing { width: None, height: None, measure: true }
    }

    fn width(width: f32) -> Self {
        Sizing { width: Some(width), height: None, measure: false }
    }
}

fn tag(node: &Node) -> String {
    match node.node_type() {
        NodeType::Element { tag_name, .. } => tag_name.to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn rect(x: f32, y: f32, width: f32, height: f32, color: Color) -> DisplayItem {
    DisplayItem::Rectangle { x, y, width, height, color }
}

/// Whether a block has no height and nothing in it to see, not even further down.
fn is_void(frag: &Frag) -> bool {
    frag.h == 0.0 && frag.items.is_empty() && frag.decoration.is_empty() && frag.children.iter().all(is_void)
}

/// An element whose content is not laid out as its children, or a control that stays in one piece.
fn is_replaced(tag: &str) -> bool {
    matches!(tag, "img" | "svg" | "video" | "canvas" | "iframe" | "embed" | "object" | "input" | "select" | "textarea" | "button" | "meter" | "progress")
}

/// What kind of form control an element is, if any.
fn control_kind(node: &Node, tag: &str) -> Option<ControlKind> {
    if node.get_attribute("disabled").is_some() {
        return None;
    }
    match tag {
        "textarea" => Some(ControlKind::TextArea),
        "select" => Some(ControlKind::Select),
        "input" => Some(match node.get_attribute("type").unwrap_or("text").to_ascii_lowercase().as_str() {
            "hidden" => return None,
            "password" => ControlKind::Password,
            "checkbox" => ControlKind::Checkbox,
            "radio" => ControlKind::Radio,
            "submit" | "image" => ControlKind::Submit,
            "button" | "reset" | "file" | "range" | "color" => ControlKind::Button,
            _ => ControlKind::Text,
        }),
        _ => None,
    }
}

pub(super) fn shift(item: &mut DisplayItem, dx: f32, dy: f32) {
    match item {
        DisplayItem::Text { x, y, .. }
        | DisplayItem::Rectangle { x, y, .. }
        | DisplayItem::Image { x, y, .. }
        | DisplayItem::Video { x, y, .. }
        | DisplayItem::Canvas { x, y, .. }
        | DisplayItem::Button { x, y, .. }
        | DisplayItem::Link { x, y, .. }
        | DisplayItem::Control { x, y, .. }
        | DisplayItem::RoundedBox { x, y, .. }
        | DisplayItem::Vector { x, y, .. }
        | DisplayItem::Mask { x, y, .. }
        | DisplayItem::Background { x, y, .. }
        | DisplayItem::Shadow { x, y, .. }
        | DisplayItem::ClipRound { x, y, .. }
        | DisplayItem::Clip { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
        DisplayItem::ClipPath { points } => *points = points.iter().map(|(x, y)| (x + dx, y + dy)).collect(),
        DisplayItem::Unclip | DisplayItem::PushTransform { .. } | DisplayItem::PopTransform | DisplayItem::PushOpacity { .. } | DisplayItem::PopOpacity => {}
    }
}

pub(super) fn clip_box(x: f32, y: f32, width: f32, height: f32, radii: [f32; 4]) -> DisplayItem {
    if radii == [0.0; 4] { DisplayItem::Clip { x, y, width, height } } else { DisplayItem::ClipRound { x, y, width, height, radii } }
}

/// The part of a box below `at` as a box of its own, when its content is a plain stack of boxes
/// that can be parted there.
fn part(frag: &mut Frag, at: f32) -> Option<Frag> {
    let stacked = frag.children.windows(2).all(|pair| pair[1].y >= pair[0].y + pair[0].h - 0.5);
    if frag.element.is_none() || !stacked || !frag.decoration.is_empty() || !frag.overlays.is_empty() || frag.clip.is_some() || frag.transform.is_some() {
        return None;
    }
    let first = frag.children.iter().position(|child| child.y + child.h > at + 0.5)?;
    let inside = at - frag.children[first].y;
    let inner = part(&mut frag.children[first], inside);
    let keep = first + usize::from(inner.is_some());
    if keep == 0 {
        return None;
    }
    let mut rest: Vec<Frag> = frag.children.split_off(keep);
    let top = if inner.is_some() { at } else { rest.first()?.y };
    if let Some(mut inner) = inner {
        inner.x = frag.children[first].x;
        inner.y = top;
        rest.insert(0, inner);
    }
    for child in &mut rest {
        child.y -= top;
    }
    let below = Frag { element: frag.element, node: frag.node, href: frag.href.clone(), fade: frag.fade, x: frag.x, w: frag.w, h: (frag.h - top).max(0.0), children: rest.into(), ..Frag::default() };
    frag.h = frag.children.last().map_or(0.0, |child| child.y + child.h);
    Some(below)
}

/// Fills `count` columns of `height` with `boxes` in order; `None` when they need more.
fn fill_columns(boxes: &[Frag], count: usize, height: f32, pitch: f32) -> Option<Vec<Frag>> {
    let mut queue: std::collections::VecDeque<Frag> = boxes.iter().cloned().collect();
    let mut out = Vec::new();
    for column in 0..count {
        // Where the column's content starts in the single tall flow.
        let Some(base) = queue.front().map(|b| b.y) else { break };
        let mut filled = false;
        while let Some(mut next) = queue.pop_front() {
            let y = next.y - base;
            if y + next.h > height + 0.5 {
                let below = part(&mut next, height - y);
                let split = below.is_some();
                if let Some(mut below) = below {
                    below.y = next.y + next.h;
                    queue.push_front(below);
                }
                if !split && filled {
                    queue.push_front(next);
                    break;
                }
            }
            next.x += column as f32 * pitch;
            next.y = y;
            filled = true;
            let full = next.y + next.h >= height;
            out.push(next);
            if full {
                break;
            }
        }
    }
    queue.is_empty().then_some(out)
}

/// The clip a `clip-path` shape makes for a box of `w` by `h`.
fn clip_item(shape: &ClipShape, w: f32, h: f32) -> DisplayItem {
    match shape {
        ClipShape::Inset(sides, radii) => {
            let [t, r, b, l] = [sides[0].or_zero(h), sides[1].or_zero(w), sides[2].or_zero(h), sides[3].or_zero(w)];
            let (width, height) = ((w - l - r).max(0.0), (h - t - b).max(0.0));
            DisplayItem::ClipRound { x: l, y: t, width, height, radii: background::radii(radii, width, height) }
        }
        ClipShape::Ellipse(radii, centre) => {
            let (cx, cy) = (centre[0].or_zero(w), centre[1].or_zero(h));
            let [rx, ry] = match radii {
                [None, _] => [cx.min(w - cx).min(cy).min(h - cy).max(0.0); 2],
                [Some(rx), Some(ry)] if rx == ry => [rx.or_zero((w * w + h * h).sqrt() / std::f32::consts::SQRT_2); 2],
                [Some(rx), ry] => [rx.or_zero(w), ry.unwrap_or(*rx).or_zero(h)],
            };
            let points = (0..64).map(|i| {
                let angle = i as f32 / 64.0 * std::f32::consts::TAU;
                (cx + rx * angle.cos(), cy + ry * angle.sin())
            });
            DisplayItem::ClipPath { points: points.collect() }
        }
        ClipShape::Polygon(points) => DisplayItem::ClipPath { points: points.iter().map(|[x, y]| (x.or_zero(w), y.or_zero(h))).collect() },
    }
}

/// Moves a box's content (not its own background) down by `dy`.
/// Moves a placed box by its `transform` translation.
fn translate(frag: &mut Frag, style: &Style) {
    if style.transform_ops.iter().any(|op| !matches!(op, computed::TransformOp::Translate(..))) {
        frag.transform = Some(transform_matrix(style, frag.w, frag.h));
        return;
    }
    frag.x += style.translate[0].or_zero(frag.w);
    frag.y += style.translate[1].or_zero(frag.h);
}

/// The matrix of a box's `transform` functions about `transform-origin`, in the box's own
/// coordinates (its top-left corner is the origin of the functions' frame).
fn transform_matrix(style: &Style, w: f32, h: f32) -> [f32; 6] {
    use crate::rendering::transform::{mul, translation};
    let (ox, oy) = (style.transform_origin[0].or_zero(w), style.transform_origin[1].or_zero(h));
    mul(translation(ox, oy), mul(functions_matrix(style, w, h), translation(-ox, -oy)))
}

/// The product of a box's `transform` functions.
pub(super) fn functions_matrix(style: &Style, w: f32, h: f32) -> [f32; 6] {
    use crate::rendering::transform::{IDENTITY, mul, translation};
    let mut matrix = IDENTITY;
    for op in &style.transform_ops {
        let step = match *op {
            computed::TransformOp::Translate(x, y) => translation(x.or_zero(w), y.or_zero(h)),
            computed::TransformOp::Scale(sx, sy) => [sx, 0.0, 0.0, sy, 0.0, 0.0],
            computed::TransformOp::Rotate(angle) => {
                let (sin, cos) = angle.sin_cos();
                [cos, sin, -sin, cos, 0.0, 0.0]
            }
            computed::TransformOp::Skew(ax, ay) => [1.0, ay.tan(), ax.tan(), 1.0, 0.0, 0.0],
            computed::TransformOp::Matrix(m) => m,
        };
        matrix = mul(matrix, step);
    }
    matrix
}

fn shift_contents(frag: &mut Frag, dy: f32) {
    for item in &mut frag.items {
        shift(item, 0.0, dy);
    }
    for child in frag.children.iter_mut() {
        child.y += dy;
    }
}

fn resolve_edges(edges: &[Len; 4], base: f32) -> [f32; 4] {
    let base = if base >= UNBOUNDED { 0.0 } else { base };
    [edges[0].or_zero(base), edges[1].or_zero(base), edges[2].or_zero(base), edges[3].or_zero(base)]
}

/// A definite length against `base`, unless it needs an unknown base.
fn definite(len: Len, base: f32) -> Option<f32> {
    if base >= UNBOUNDED && len.has_percent() {
        return None;
    }
    len.resolve(base)
}

impl super::vector::Stage for Context<'_> {
    fn file(&self, source: &str) -> Option<Rc<super::vector::File>> {
        self.images.get(source).map(|image| super::vector::parse(&image.data))
    }

    fn style(&self, node: &Node, parent: &Style) -> Rc<Style> {
        self.svg_ended(self.style_at_rest(node, parent, node.content_hash()), parent)
    }

    fn style_used(&self, node: &Node, parent: &Style) -> Rc<Style> {
        let own = self.cascade.get(&node.id()).map_or(&[][..], |own| own.as_slice());
        self.svg_ended(Rc::new(computed::compute_sharing(node, own, parent, self.viewport, Some(&self.vars))), parent)
    }
}

impl<'a> Context<'a> {
    /// Shapes in a picture do not move yet: they are shown as their animations end.
    fn svg_ended(&self, style: Rc<Style>, parent: &Style) -> Rc<Style> {
        if style.animations.is_none() {
            return style;
        }
        let keyframes = MOTION.with(|motion| Arc::clone(&motion.borrow().keyframes));
        super::vector::ended(style, parent, &keyframes, self.viewport)
    }

    /// The metrics of a style's font, which are its parent's when the font is.
    fn font_line(&self, style: &Style, parent: &Style) -> FontLine {
        if style.font_size == parent.font_size && style.weight == parent.weight && style.italic == parent.italic && style.families == parent.families {
            return parent.font_line;
        }
        let key = (style.families.clone(), style.font_size.to_bits(), style.weight, style.italic);
        *self.font_lines.borrow_mut().entry(key).or_insert_with(|| self.measure.font_line(&style.text_style()))
    }

    fn style(&self, node: &Node, parent: &Style) -> Rc<Style> {
        if let Some(style) = self.styles.borrow().get(&node.id()) {
            return Rc::clone(style);
        }
        self.style_hashed(node, parent, node.content_hash())
    }

    /// [`Context::style`] of an element whose attributes hash to `attributes`.
    fn style_hashed(&self, node: &Node, parent: &Style, attributes: u64) -> Rc<Style> {
        if let Some(style) = self.styles.borrow().get(&node.id()) {
            return Rc::clone(style);
        }
        let style = self.style_at_rest(node, parent, attributes);
        let style = MOTION.with(|motion| motion.borrow_mut().show(node.id(), style, parent, self.viewport));
        self.styles.borrow_mut().insert(node.id(), Rc::clone(&style));
        style
    }

    /// The style of an element before any animation, kept from one layout to the next.
    fn style_at_rest(&self, node: &Node, parent: &Style, attributes: u64) -> Rc<Style> {
        let list = self.cascade.get(&node.id());
        if let Some(style) = KEPT.with(|kept| kept.borrow().styles.get(&node.id()).filter(|kept| kept.fits(list, attributes, parent.stamp)).map(|kept| Rc::clone(&kept.style))) {
            return style;
        }
        let own = list.map_or(&[][..], |own| own.as_slice());
        let mut style = profile::part(profile::STYLES, || computed::compute_sharing(node, own, parent, self.viewport, Some(&self.vars)));
        if style.display == Display::Contents {
            // It has no box: only what its children inherit is left of it.
            style = Style { display: Display::Contents, is_item: style.is_item, ..style.inherit() };
            if is_replaced(&tag(node)) || node.is_element("br") {
                style.display = Display::None;
            }
        }
        style.font_line = self.font_line(&style, parent);
        // One that comes out as it was before stays the same style, so what inherits from it does too.
        let before = KEPT.with(|kept| kept.borrow().styles.get(&node.id()).map(|kept| Rc::clone(&kept.style)));
        let same = before.filter(|before| {
            if !Rc::ptr_eq(&style.vars, &before.vars) && style.vars == before.vars {
                style.vars = Rc::clone(&before.vars);
            }
            style.stamp = before.stamp;
            style == **before
        });
        let style = same.unwrap_or_else(|| {
            style.stamp = next_stamp();
            Rc::new(style)
        });
        KEPT.with(|kept| {
            let entry = KeptStyle { own: list.cloned(), attributes, parent: parent.stamp, style: Rc::clone(&style) };
            kept.borrow_mut().styles.insert(node.id(), entry);
        });
        style
    }

    /// The horizontal scroll of a text field of content width `inner_w` showing `text`: the
    /// focused field keeps its caret in view, and the scroll is remembered between layouts.
    fn field_scroll(&self, node: usize, text: &str, text_style: &TextStyle, inner_w: f32) -> f32 {
        let (caret, stored) = FIELD_VIEW.with(|cell| {
            let view = cell.borrow();
            (view.caret, view.scrolls.get(&node).copied().unwrap_or(0.0))
        });
        let total = self.text_width(text, text_style);
        let scroll = match caret {
            Some((owner, offset)) if owner == node => {
                let prefix: String = text.chars().take(offset).collect();
                let at = self.text_width(&prefix, text_style);
                let mut scroll = stored;
                if at - scroll > inner_w {
                    scroll = at - inner_w;
                }
                if at - scroll < 0.0 {
                    scroll = at;
                }
                scroll.max(0.0)
            }
            _ => stored.min((total - inner_w).max(0.0)).max(0.0),
        };
        FIELD_VIEW.with(|cell| cell.borrow_mut().scrolls.insert(node, scroll));
        scroll
    }

    /// A textarea's value as the visual lines it wraps to in `width`: each line's first character
    /// index and its text. Breaks come after a space when one fits, else inside the word. Also the
    /// vertical scroll (px) that keeps the caret's line in view in `height`, remembered for the field.
    fn textarea_view(&self, node: usize, value: &str, style: &Style, width: f32, height: f32, line: f32) -> (Vec<(usize, String)>, f32) {
        let text_style = style.text_style();
        let mut lines: Vec<(usize, String)> = Vec::new();
        let mut index = 0usize;
        for logical in value.split('\n') {
            let chars: Vec<char> = logical.chars().collect();
            let measure = |s: &str| self.text_width(s, &text_style);
            let segments = crate::rendering::linebreak::wrap(&chars, width, style.word_break, style.overflow_wrap, &measure);
            if segments.is_empty() {
                lines.push((index, String::new()));
            }
            for (a, b) in segments {
                lines.push((index + a, chars[a..b].iter().collect()));
            }
            index += chars.len() + 1;
        }
        let visible = (height / line).floor().max(1.0) as usize;
        let (caret, stored) = FIELD_VIEW.with(|cell| {
            let view = cell.borrow();
            (view.caret, view.scrolls.get(&node).copied().unwrap_or(0.0))
        });
        let mut top = (stored / line).round().max(0.0) as usize;
        if let Some((owner, offset)) = caret && owner == node {
            let caret_line = lines.iter().rposition(|(start, _)| *start <= offset).unwrap_or(0);
            if caret_line < top {
                top = caret_line;
            } else if caret_line >= top + visible {
                top = caret_line + 1 - visible;
            }
        }
        top = top.min(lines.len().saturating_sub(visible));
        let scroll = top as f32 * line;
        FIELD_VIEW.with(|cell| cell.borrow_mut().scrolls.insert(node, scroll));
        (lines, scroll)
    }

    /// The character runs of a textarea: one per visual line, placed at its line and scroll.
    fn textarea_runs(&self, node: usize, value: &str, style: &Style, width: f32, height: f32) -> Vec<crate::rendering::TextRun> {
        let text_style = style.text_style();
        let line = style.line_px();
        let (lines, scroll) = self.textarea_view(node, value, style, width, height, line);
        lines
            .iter()
            .enumerate()
            .map(|(i, (start, text))| {
                let chars: Vec<char> = text.chars().collect();
                let boundaries = (0..=chars.len()).map(|k| self.text_width(&chars[..k].iter().collect::<String>(), &text_style)).collect();
                crate::rendering::TextRun { node, start: *start, x: 0.0, y: i as f32 * line - scroll, height: line, boundaries }
            })
            .collect()
    }

    /// The character runs of a text field's value: one run per line (a text box has one), each
    /// with the x of its character boundaries from the field's left edge, moved left by `scroll`.
    fn field_text_runs(&self, node: usize, value: &str, style: &Style, multi_line: bool, scroll: f32) -> Vec<crate::rendering::TextRun> {
        let text_style = style.text_style();
        let mut runs = Vec::new();
        let mut start = 0usize;
        let lines: Vec<&str> = if multi_line { value.split('\n').collect() } else { vec![value] };
        for (line_index, line) in lines.iter().enumerate() {
            let chars: Vec<char> = line.chars().collect();
            let mut boundaries = Vec::with_capacity(chars.len() + 1);
            for i in 0..=chars.len() {
                let prefix: String = chars[..i].iter().collect();
                boundaries.push(self.text_width(&prefix, &text_style) - scroll);
            }
            let y = line_index as f32 * style.line_px();
            runs.push(crate::rendering::TextRun { node, start, x: 0.0, y, height: style.line_px(), boundaries });
            start += chars.len() + 1;
        }
        runs
    }

    fn text_width(&self, text: &str, style: &TextStyle) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        crate::fonts::note(text, style);
        let tracking = if style.tracking == 0.0 { 0.0 } else { style.tracking * text.chars().count() as f32 };
        profile::part(profile::WIDTHS, || self.measure.width_styled(text, style)) + tracking
    }

    /// Width the element wants with unlimited room (border box + margins).
    fn max_content(&self, node: &Node, style: &Style) -> f32 {
        if let Some(w) = self.max_content.borrow().get(&node.id()) {
            return *w;
        }
        self.probed.set(Some(node.id()));
        let laid = self.layout_box(node, style, INFINITE, INFINITE, Sizing::measure(), false);
        let w = laid.frag.w + laid.margin[1] + laid.margin[3];
        self.max_content.borrow_mut().insert(node.id(), w);
        w
    }

    /// Narrowest width without overflowing words (border box + margins).
    fn min_content(&self, node: &Node, style: &Style) -> f32 {
        if let Some(w) = self.min_content.borrow().get(&node.id()) {
            return *w;
        }
        self.probed.set(Some(node.id()));
        let laid = self.layout_box(node, style, INFINITE, 0.0, Sizing::measure(), false);
        let w = laid.frag.w + laid.margin[1] + laid.margin[3];
        self.min_content.borrow_mut().insert(node.id(), w);
        w
    }

    /// The border-box width a content keyword asks for (`slot` 0 is `width`, 1 `min-width`,
    /// 2 `max-width`), in `room` for the margin box.
    fn content_width(&self, node: &Node, style: &Style, slot: usize, outer: f32, room: f32) -> Option<f32> {
        let size = match style.content_widths[slot]? {
            ContentSize::Max => self.max_content(node, style),
            ContentSize::Min => self.min_content(node, style),
            ContentSize::Fit => self.max_content(node, style).min(room).max(self.min_content(node, style)),
        };
        Some((size - outer).max(0.0))
    }

    /// Lays out an element box. `cb` is the containing block width (for
    /// percentages), `avail` the room for the margin box.
    fn layout_new_box(&self, node: &Node, style: &Style, cb: f32, avail: f32, sizing: Sizing, in_line: bool) -> Laid {
        if profile::enabled() {
            profile::record(profile::BOXES, std::time::Duration::ZERO);
        }
        let mut laid = crate::stack::grow(|| self.layout_box_contents(node, style, cb, avail, sizing, in_line));
        // Every rendered element has a box, whether or not it takes pointer input.
        laid.frag.element = (host_of(node.id()) == node.id()).then(|| node.id());
        if style.visible && !style.no_pointer {
            // A press on a generated box is a press on its element.
            laid.frag.node = Some(host_of(node.id()));
        }
        // Any box that is an `<a href>` is a link over its whole border box, however
        // it is laid out (block, inline-block, flex item, cell).
        if tag(node) == "a" {
            laid.frag.href = node.get_attribute("href").map(str::to_string);
        }
        laid
    }

    fn layout_box_contents(&self, node: &Node, style: &Style, cb: f32, avail: f32, sizing: Sizing, in_line: bool) -> Laid {
        let mut margin = resolve_edges(&style.margin, cb);
        let in_flow = self.in_flow.replace(false);
        let number = self.item_number.take();
        let auto_margin = [style.margin[0].is_auto(), style.margin[1].is_auto(), style.margin[2].is_auto(), style.margin[3].is_auto()];
        let padding = resolve_edges(&style.padding, cb);
        let border = style.border;
        let frame_w = padding[1] + padding[3] + border[1] + border[3];
        let frame_h = padding[0] + padding[2] + border[0] + border[2];
        let tag = tag(node);

        let to_border_box = |content: f32| if style.border_box { content } else { content + frame_w };
        let probed = self.probed.take() == Some(node.id());
        let content = |slot: usize| if probed || style.content_widths == [None; 3] || is_replaced(&tag) { None } else { self.content_width(node, style, slot, margin[1] + margin[3], avail) };
        let mut width = sizing.width.or_else(|| definite(style.width, cb).map(to_border_box)).or_else(|| content(0));
        let min_w = definite(style.min_width, cb).map(to_border_box).or_else(|| content(1)).unwrap_or(0.0);
        let max_w = definite(style.max_width, cb).map(to_border_box).or_else(|| content(2));
        let shrink = sizing.measure || in_line || style.float || tag == "legend" || matches!(style.display, Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::TableCell) || style.is_out_of_flow();

        // Replaced elements have their own content size.
        if let Some((rw, rh, mut paint)) = self.replaced(node, &tag, style, cb, width.map(|w| w - frame_w), sizing.height) {
            let mut field_runs = Vec::new();
            if let Some(kind) = control_kind(node, &tag) {
                let value = match kind {
                    ControlKind::TextArea => {
                        let mut text = String::new();
                        node.collect_text(&mut text);
                        text
                    }
                    _ => node.get_attribute("value").unwrap_or("").to_string(),
                };
                if matches!(kind, ControlKind::Text | ControlKind::Password | ControlKind::TextArea) {
                    // A password's runs are the dots that are painted.
                    let shown = if matches!(kind, ControlKind::Password) { "•".repeat(value.chars().count()) } else { value.clone() };
                    field_runs = if matches!(kind, ControlKind::TextArea) {
                        self.textarea_runs(node.id(), &value, style, rw, rh)
                    } else {
                        let scroll = self.field_scroll(node.id(), &shown, &style.text_style(), rw);
                        self.field_text_runs(node.id(), &shown, style, false, scroll - definite(style.text_indent, cb).unwrap_or(0.0))
                    };
                }
                paint.push(DisplayItem::Control { node: node.id(), kind, value, x: 0.0, y: 0.0, width: rw, height: rh });
            }
            let w = width.unwrap_or(rw + frame_w).max(min_w).min(max_w.unwrap_or(f32::MAX));
            let h = sizing.height.or_else(|| definite(style.height, self.cb_height.get()).map(|h| if style.border_box { h } else { h + frame_h })).unwrap_or(rh + frame_h);
            let mut frag = Frag { w, h, ..Frag::default() };
            self.decorate(&mut frag, style);
            if !style.visible {
                paint.clear();
                field_runs.clear();
            }
            let origin = (border[3] + padding[3], border[0] + padding[0]);
            for mut item in paint {
                shift(&mut item, origin.0, origin.1);
                frag.items.push(item);
            }
            for mut run in field_runs {
                run.x += origin.0;
                run.y += origin.1;
                for boundary in run.boundaries.iter_mut() {
                    *boundary += origin.0;
                }
                frag.text_runs.push(run);
            }
            // Pictures stand on the baseline; a control's text sits in its middle.
            let baseline = Some(if matches!(tag.as_str(), "input" | "button" | "select" | "textarea" | "meter" | "progress") {
                margin[0] + h - padding[2] - border[2] - (rh - style.font_size).max(0.0) / 2.0
            } else {
                margin[0] + h + margin[2]
            });
            return Laid { frag, margin, auto_margin, baseline };
        }

        let outer = margin[1] + margin[3];
        if width.is_none() && !shrink {
            width = Some((avail - outer).max(0.0));
        }
        if width.is_none() && style.is_out_of_flow() && tag != "button" {
            // An absolute box with both insets set stretches between them.
            if let (Some(l), Some(r)) = (definite(style.inset[3], cb), definite(style.inset[1], cb)) {
                width = Some((cb - l - r - outer).max(0.0));
            }
        }
        if width.is_none() {
            // Shrink to fit: as wide as the content wants, within the room.
            let room = (avail - outer).max(0.0);
            let wanted = if sizing.measure {
                None
            } else {
                let max = self.max_content(node, style) - outer;
                let min = self.min_content(node, style) - outer;
                Some(max.min(room).max(min))
            };
            width = wanted;
        }
        let mut w = width.map(|w| w.max(min_w).min(max_w.unwrap_or(f32::MAX)).max(min_w));
        let content_w = match w {
            Some(w) => (w - frame_w).max(0.0),
            None => (avail - outer - frame_w).max(0.0),
        };

        let mut frag = Frag::default();
        let content_x = border[3] + padding[3];
        let content_y = border[0] + padding[0];
        // Floats inside a new formatting context stay inside it.
        let new_context = sizing.measure || in_line || establishes_context(style, &tag);
        let saved_origin = self.origin.get();
        if new_context {
            self.floats.borrow_mut().push(Vec::new());
            self.origin.set((0.0, 0.0));
        }
        let base_h = self.cb_height.get();
        let explicit_h = sizing.height.map(|h| (h - frame_h).max(0.0)).or_else(|| {
            definite(style.height, base_h).map(|h| if style.border_box { (h - frame_h).max(0.0) } else { h })
        });
        let explicit_h = explicit_h.or_else(|| {
            let ratio = style.aspect_ratio?;
            let w = w?;
            Some(if style.border_box { (w / ratio - frame_h).max(0.0) } else { (w - frame_w).max(0.0) / ratio })
        });
        // Children's percentage heights resolve against this box's height.
        self.cb_height.set(explicit_h.unwrap_or(INFINITE));
        let (content_h, extent, baseline) = match style.display {
            d if d.is_flex() => self.layout_flex(node, style, content_w, explicit_h, sizing.measure, &mut frag, content_x, content_y),
            d if d.is_grid() => self.layout_grid(node, style, content_w, explicit_h, sizing.measure, &mut frag, content_x, content_y),
            Display::Table => self.layout_table(node, style, content_w, explicit_h, sizing.measure, &mut frag, content_x, content_y),
            Display::TableRow => self.layout_row(node, style, content_w, sizing.measure, &mut frag, content_x, content_y),
            _ if self.holds_only_cells(node, style) => self.layout_table(node, &Style { width: Len::Auto, ..style.clone() }, content_w, explicit_h, sizing.measure, &mut frag, content_x, content_y),
            _ => {
                let joins = in_flow && !new_context;
                let top = joins && joins_top(style);
                let bottom = joins && explicit_h.is_none() && border[2] == 0.0 && padding[2] == 0.0 && definite(style.min_height, base_h).unwrap_or(0.0) == 0.0;
                if top {
                    margin[0] = self.top_margin(node, style, cb);
                }
                self.joined.set((top, bottom));
                if style.list_inside {
                    *self.lead.borrow_mut() = self.marker(node, style, number);
                }
                let laid = match columns(style, content_w).filter(|_| !sizing.measure) {
                    Some((count, column_w, gap)) => self.layout_columns(node, style, count, column_w, gap, explicit_h, &mut frag, (content_x, content_y)),
                    None => self.layout_flow(node, style, content_w, sizing.measure, &mut frag, content_x, content_y),
                };
                if bottom {
                    margin[2] = join_margins(margin[2], self.trailing.get());
                }
                laid
            }
        };
        self.cb_height.set(base_h);
        let mut content_h = content_h;
        let mut extent = extent;
        if new_context {
            let floats = self.floats.borrow_mut().pop().unwrap_or_default();
            for f in &floats {
                content_h = content_h.max(f.y + f.h - content_y);
                extent = extent.max(f.x + f.w - content_x);
            }
            self.origin.set(saved_origin);
        }
        // A fieldset's legend sits in the middle of its top border.
        let legend = if tag == "fieldset" { node.children().iter().find(|c| c.is_element("legend")).map(Node::id) } else { None };
        let legend = legend.and_then(|id| frag.children.iter().position(|c| c.element == Some(id)));
        if let Some(at) = legend {
            let up = border[0].min(frag.children[at].h);
            for child in frag.children.iter_mut() {
                child.y -= up;
            }
            frag.children[at].y = 0.0;
            content_h -= up;
        }
        // A table is never narrower than its columns.
        if style.display == Display::Table {
            w = w.map(|w| w.max(extent + frame_w));
        }
        if w.is_none() {
            w = Some((extent + frame_w).max(min_w).min(max_w.unwrap_or(f32::MAX)).max(min_w));
        }
        let w = w.unwrap_or(0.0);
        let to_content_h = |h: f32| if style.border_box { (h - frame_h).max(0.0) } else { h };
        let min_h = definite(style.min_height, base_h).map(to_content_h).unwrap_or(0.0);
        let max_h = definite(style.max_height, base_h).map(to_content_h);
        // A table is never lower than its rows.
        let explicit_h = if style.display == Display::Table { explicit_h.map(|h| h.max(content_h)) } else { explicit_h };
        let mut h = explicit_h.unwrap_or(content_h).max(min_h);
        if let Some(max) = max_h {
            h = h.min(max);
        }
        frag.w = w;
        frag.h = h + frame_h;
        // A button's content sits in its middle.
        let mut baseline = baseline;
        if tag == "button" && h > content_h && !sizing.measure && !style.display.is_flex() && !style.display.is_grid() {
            let down = ((h - content_h) / 2.0).floor();
            for child in frag.children.iter_mut() {
                child.y += down;
            }
            baseline = baseline.map(|b| b + down);
        }
        if !sizing.measure && border.iter().chain(&padding).any(|width| *width != 0.0) {
            let mut edges = [0.0; 8];
            edges[..4].copy_from_slice(&border);
            edges[4..].copy_from_slice(&padding);
            frag.edges = Some(Box::new(edges));
        }
        self.lead.take();
        if !style.list_inside && !sizing.measure
            && let Some((text, marker)) = self.marker(node, style, number)
        {
            let text_style = marker.text_style();
            let gap = if style.list_text.is_none() && !text.ends_with(' ') { MARKER_GAP } else { 0.0 };
            let x = content_x - self.text_width(&text, &text_style) - gap;
            // The marker stands on the first line's baseline.
            let y = content_y + baseline.unwrap_or_else(|| Strut::of(style).ascent) - marker.font_size * 0.8;
            frag.items.push(DisplayItem::Text { content: text, x, y, color: marker.color, style: Arc::new(text_style) });
        }
        if self.canvas.get() == Some(node.id()) {
            let plain = Style { layers: None, background: None, ..style.clone() };
            self.decorate(&mut frag, &plain);
        } else if let Some(at) = legend {
            let (left, right) = (frag.children[at].x, frag.children[at].x + frag.children[at].w);
            let down = (frag.children[at].h - border[0]).max(0.0) / 2.0;
            let mut outline = Frag { w: frag.w, h: frag.h - down, ..Frag::default() };
            self.decorate(&mut outline, style);
            frag.fade = outline.fade;
            for mut item in outline.decoration {
                shift(&mut item, 0.0, down);
                match item {
                    // The top border stops either side of the legend.
                    DisplayItem::Rectangle { x, y, width, height, color } if y == down && height == border[0] => {
                        frag.decoration.push(rect(x, y, (left - x).max(0.0), height, color));
                        frag.decoration.push(rect(right, y, (x + width - right).max(0.0), height, color));
                    }
                    item => frag.decoration.push(item),
                }
            }
        } else {
            self.decorate(&mut frag, style);
        }
        frag.isolated = style.holds != 0;
        frag.shape = style.clip_shape.as_ref().map(|shape| clip_item(shape, frag.w, frag.h));
        if style.overflow_hidden && !sizing.measure {
            frag.clip = Some([border[3], border[0], (frag.w - border[1] - border[3]).max(0.0), (frag.h - border[0] - border[2]).max(0.0)]);
            frag.viewport_clip = node.is_element("html") || node.is_element("body");
            frag.clip_radii = background::inner_radii(background::radii(&style.radii, frag.w, frag.h), border.iter().copied().fold(0.0, f32::max));
        }
        let mut scrolled = 0.0;
        if style.overflow_scroll && !sizing.measure {
            let extent = frag.children.iter().map(|c| c.y + c.h).fold(0.0f32, f32::max);
            frag.scroll_extent = Some(extent);
            let reach = (extent - frag.h).max(0.0);
            frag.viewport_clip &= reach == 0.0;
            let offset = self.scrolls.get(&node.id()).copied().unwrap_or(0.0).clamp(0.0, reach);
            if offset > 0.0 {
                scrolled = offset;
                shift_contents(&mut frag, -offset);
            }
        }
        if !sizing.measure && (style.position != Position::Static || style.holds != 0) {
            // Absolutely positioned descendants with insets belong to this box.
            let (pw, ph) = (frag.w - border[1] - border[3], frag.h - border[0] - border[2]);
            let escaped = self.escaped(node, style.holds != 0, false);
            let found = spots(&frag, &escaped);
            for (child, s) in escaped {
                // Its place in the flow has moved with the scroll already.
                let scrolled = if s.position == Position::Fixed { 0.0 } else { scrolled };
                let (at_x, at_y, lean) = found.get(&child.id()).map_or((0.0, 0.0, [0.0; 2]), |(x, y, lean)| (x - border[3], y - border[0] + scrolled, *lean));
                let mut placed = self.layout_absolute(child, &s, pw, ph, at_x, at_y, lean);
                placed.x += border[3];
                placed.y += border[0] - scrolled;
                placed.contained = true;
                frag.overlays.push(placed);
            }
        }
        let baseline = baseline.map(|b| margin[0] + content_y + b);
        Laid { frag, margin, auto_margin, baseline }
    }

    /// A block's content in columns of equal height, as low as its content allows.
    #[allow(clippy::too_many_arguments)]
    fn layout_columns(&self, node: &Node, style: &Style, count: usize, width: f32, gap: f32, height: Option<f32>, frag: &mut Frag, (x, y): (f32, f32)) -> (f32, f32, Option<f32>) {
        let mut tall = Frag::default();
        let (total, _, baseline) = self.layout_flow(node, style, width, false, &mut tall, 0.0, 0.0);
        let pitch = width + gap;
        let (mut low, mut high) = (total / count as f32, total);
        let mut best = None;
        if let Some(filled) = fill_columns(&tall.children, count, low, pitch) {
            best = Some(filled);
        }
        for _ in 0..12 {
            if best.is_some() && high - low < 1.0 {
                break;
            }
            let middle = (low + high) / 2.0;
            match fill_columns(&tall.children, count, middle, pitch) {
                Some(filled) => (best, high) = (Some(filled), middle),
                None => low = middle,
            }
        }
        let boxes = best.unwrap_or_else(|| tall.children.into_vec());
        let used = boxes.iter().map(|b| b.y + b.h).fold(0.0f32, f32::max);
        for (from, to) in [(boxes, &mut *frag.children), (tall.overlays, &mut frag.overlays)] {
            to.extend(from.into_iter().map(|b| Frag { x: b.x + x, y: b.y + y, ..b }));
        }
        (height.unwrap_or(used), count as f32 * pitch - gap, baseline)
    }

    /// What is laid out in `node`: its children, with those of a `display: contents` element in
    /// that element's place. Each comes with the style it inherits from when that is not `style`.
    fn inside<'n>(&self, node: &'n Node, style: &Style) -> Vec<(&'n Node, Option<Rc<Style>>)> {
        let mut out = Vec::with_capacity(node.children().len());
        self.inside_into(node, style, None, &mut out);
        out
    }

    fn inside_into<'n>(&self, node: &'n Node, style: &Style, above: Option<&Rc<Style>>, out: &mut Vec<(&'n Node, Option<Rc<Style>>)>) {
        for child in shown(node) {
            if matches!(child.node_type(), NodeType::Element { .. }) {
                let own = self.style(child, above.map_or(style, Rc::as_ref));
                if own.display == Display::Contents {
                    self.inside_into(child, style, Some(&own), out);
                    continue;
                }
            }
            out.push((child, above.cloned()));
        }
    }

    /// A block's top margin once it is joined with its first child's.
    fn top_margin(&self, node: &Node, style: &Style, cb: f32) -> f32 {
        let own = resolve_edges(&style.margin, cb)[0];
        if !joins_top(style) || establishes_context(style, &tag(node)) {
            return own;
        }
        for (child, _) in self.inside(node, style) {
            match child.node_type() {
                NodeType::Text(text) if !text.trim().is_empty() => return own,
                NodeType::Element { .. } => {}
                _ => continue,
            }
            let s = self.style(child, style);
            if s.display == Display::None || s.is_out_of_flow() || s.float {
                continue;
            }
            if s.display.is_inline_level() || s.clear != 0 {
                return own;
            }
            return join_margins(own, self.top_margin(child, &s, cb));
        }
        own
    }

    /// Absolutely positioned descendants whose containing block is `node`:
    /// those with an inset, not inside a nearer positioned box. With
    /// `fixed`, fixed boxes anywhere below too (the root's job). With
    /// `positioned`, absolute ones belong to a nearer box and are left out.
    fn escaped<'n>(&self, node: &'n Node, fixed: bool, positioned: bool) -> Vec<(&'n Node, Rc<Style>)> {
        let mut out = Vec::new();
        let styles = self.styles.borrow();
        fn walk<'n>(node: &'n Node, styles: &HashMap<usize, Rc<Style>>, fixed: bool, positioned_above: bool, out: &mut Vec<(&'n Node, Rc<Style>)>) {
            for child in shown(node) {
                let Some(s) = styles.get(&child.id()) else { continue };
                if s.display == Display::None {
                    continue;
                }
                if s.is_out_of_flow() && (s.position == Position::Fixed && fixed || s.position == Position::Absolute && !positioned_above) {
                    out.push((child, Rc::clone(s)));
                    continue;
                }
                let positioned = s.position != Position::Static;
                if s.holds != 0 || positioned && !fixed {
                    continue;
                }
                walk(child, styles, fixed, positioned_above || positioned, out);
            }
        }
        walk(node, &styles, fixed, positioned, &mut out);
        out
    }

    /// The left and right edges free of floats for a band of the current
    /// formatting context, within `[left, right]`.
    fn free_band(&self, top: f32, bottom: f32, left: f32, right: f32) -> (f32, f32) {
        let floats = self.floats.borrow();
        let Some(current) = floats.last() else { return (left, right) };
        let (mut l, mut r) = (left, right);
        for f in current {
            if f.y < bottom && f.y + f.h > top {
                if f.right {
                    r = r.min(f.x);
                } else {
                    l = l.max(f.x + f.w);
                }
            }
        }
        (l, r.max(l))
    }

    /// The bottom of the floats on `sides` (bit 1 left, bit 2 right).
    fn floats_bottom(&self, sides: u8) -> f32 {
        let floats = self.floats.borrow();
        floats.last().map_or(0.0, |current| {
            current.iter().filter(|f| sides & if f.right { 2 } else { 1 } != 0).map(|f| f.y + f.h).fold(0.0, f32::max)
        })
    }

    /// Background and borders of a box, unless it is hidden, and its opacity.
    fn decorate(&self, frag: &mut Frag, style: &Style) {
        frag.fade = (style.opacity < 1.0).then_some(style.opacity);
        self.decorate_faded(frag, style, 1.0);
    }

    fn decorate_faded(&self, frag: &mut Frag, style: &Style, opacity: f32) {
        if !style.visible {
            frag.items.clear();
            return;
        }
        let fade = |c: Color| {
            let (r, g, b, a) = c.rgba();
            Color::new(r, g, b, (a as f32 * opacity) as u8)
        };
        // A mask shows its image's shape in the background colour instead of a box.
        let masked = style.mask_image.as_ref().filter(|_| style.background.is_some());
        if let (Some(url), Some(bg)) = (masked, style.background) {
            let image = self.images.get(url);
            let [x, y, width, height] = background::mask_rect(style.mask_size, &style.mask_position, image.map(|i| (i.width, i.height)), frag.w, frag.h);
            let data = image.map(|image| Arc::clone(&image.data));
            frag.decoration.push(DisplayItem::Mask { url: url.clone(), x, y, width, height, color: fade(bg), data });
        }
        let (w, h) = (frag.w, frag.h);
        let radii = background::radii(&style.radii, w, h);
        let shadow = |s: &background::Shadow| DisplayItem::Shadow {
            x: 0.0,
            y: 0.0,
            width: w,
            height: h,
            radii,
            offset: (s.x, s.y),
            blur: s.blur,
            spread: s.spread,
            color: fade(s.color),
            inset: s.inset,
        };
        let out = &mut frag.decoration;
        out.extend(style.shadows.iter().rev().filter(|s| !s.inset).map(shadow));
        let fill = style.background.filter(|_| masked.is_none()).map(fade);
        let [t, r, b, l] = style.border;
        let c = style.border_color;
        let covered = style.layers.is_some() || style.shadows.iter().any(|s| s.inset);
        let rounded = radii != [0.0; 4];
        // One rounded outline when every side is alike; otherwise the sides are straight bars.
        let ring = rounded && t > 0.0 && t == r && r == b && b == l && c.iter().all(|x| *x == c[0]);
        let outline = |fill: Option<Color>, border: f32| DisplayItem::RoundedBox { x: 0.0, y: 0.0, width: w, height: h, radii, fill, border, border_color: fade(c[0]) };
        if rounded {
            let border = if ring && !covered { t } else { 0.0 };
            if fill.is_some() || border > 0.0 {
                out.push(outline(fill, border));
            }
        } else if let Some(bg) = fill {
            out.push(rect(0.0, 0.0, w, h, bg));
        }
        // An icon with no background colour: its background image, shaped by the mask.
        if let (None, Some(_), Some(url)) = (style.background, style.mask_image.as_ref(), style.background_image.as_ref()) {
            let data = self.images.get(url).map(|image| Arc::clone(&image.data));
            let fill = super::BackgroundFill::Image { url: url.clone(), data, opacity };
            out.push(DisplayItem::Background { x: 0.0, y: 0.0, width: w, height: h, radii, tile: [0.0, 0.0, w, h], repeat: [false; 2], fill });
        } else if let (Some(layers), None) = (style.layers.as_deref(), &style.mask_image) {
            let image = |url: &str| self.images.get(url).map(|i| (i.width, i.height, Arc::clone(&i.data)));
            background::paint(layers, [0.0, 0.0, w, h], radii, [l, t, w - l - r, h - t - b], opacity, &image, out);
        }
        out.extend(style.shadows.iter().rev().filter(|s| s.inset).map(shadow));
        if ring {
            if covered {
                out.push(outline(None, t));
            }
            return;
        }
        if rounded {
            out.push(DisplayItem::ClipRound { x: 0.0, y: 0.0, width: w, height: h, radii });
        }
        let before = out.len();
        // Sides alike but for missing ones between square corners: an outline that goes on past the clip there.
        let drawn: Vec<usize> = (0..4).filter(|side| style.border[*side] > 0.0).collect();
        if rounded
            && let Some(&first) = drawn.first()
            && drawn.iter().all(|side| style.border[*side] == style.border[first] && c[*side] == c[first])
            && (0..4).all(|side| style.border[side] > 0.0 || (radii[side] == 0.0 && radii[(side + 1) % 4] == 0.0))
        {
            let width_of = style.border[first];
            let past = |side: usize| if style.border[side] > 0.0 { 0.0 } else { width_of };
            out.push(DisplayItem::RoundedBox { x: -past(3), y: -past(0), width: w + past(1) + past(3), height: h + past(0) + past(2), radii, fill: None, border: width_of, border_color: fade(c[first]) });
            out.push(DisplayItem::Unclip);
            return;
        }
        if t > 0.0 {
            out.push(rect(0.0, 0.0, w, t, fade(c[0])));
        }
        if b > 0.0 {
            out.push(rect(0.0, h - b, w, b, fade(c[2])));
        }
        if l > 0.0 {
            out.push(rect(0.0, 0.0, l, h, fade(c[3])));
        }
        if r > 0.0 {
            out.push(rect(w - r, 0.0, r, h, fade(c[1])));
        }
        if rounded {
            if out.len() > before { out.push(DisplayItem::Unclip) } else { out.truncate(before - 1) }
        }
    }

    /// The bullet or number of a list item, with its style.
    fn marker(&self, node: &Node, style: &Style, number: Option<i32>) -> Option<(String, Rc<Style>)> {
        if style.display != Display::ListItem {
            return None;
        }
        let own = self.cascade.get(&pseudo_key(node.id(), Pseudo::Marker)).map_or(&[][..], |own| own.as_slice());
        let text = match generated_text(node, own, &Counters::default()) {
            Some(text) => text,
            None if style.list_style == ListStyle::None => return None,
            None => {
                let number = node.get_attribute("value").and_then(|v| v.parse().ok()).or(number).unwrap_or(1);
                match &style.list_text {
                    Some(text) => text.to_string(),
                    None if style.list_style.numbers() => format!("{}.", style.list_style.counter(number)),
                    None => style.list_style.counter(number),
                }
            }
        };
        let mut marker = computed::marker(own, style, self.viewport);
        marker.font_line = self.font_line(&marker, style);
        Some((text, Rc::new(marker)))
    }

    /// The children of a block's flow, each with the style it inherits from. An inline element that
    /// holds a float or a block gives its children instead: they lie in the block's own flow.
    fn flow_children<'n>(&self, node: &'n Node, style: Option<&Rc<Style>>, base: &Style, out: &mut Vec<(&'n Node, Option<Rc<Style>>)>) {
        for child in shown(node) {
            if matches!(child.node_type(), NodeType::Element { .. }) {
                let own = self.style(child, style.map_or(base, Rc::as_ref));
                if own.display == Display::Contents || self.holds_blocks(child, &own) {
                    self.flow_children(child, Some(&own), base, out);
                    continue;
                }
            }
            out.push((child, style.cloned()));
        }
    }

    fn holds_blocks(&self, node: &Node, style: &Rc<Style>) -> bool {
        let plain = style.display == Display::Inline && !style.float && style.position == Position::Static && style.background.is_none() && style.border == [0.0; 4];
        plain
            && !matches!(tag(node).as_str(), "a" | "br" | "img" | "svg" | "video" | "canvas" | "iframe" | "embed" | "object" | "input" | "select" | "textarea" | "button" | "meter" | "progress")
            && self.inside(node, style).into_iter().any(|(child, _)| {
                matches!(child.node_type(), NodeType::Element { .. }) && {
                    let own = self.style(child, style);
                    own.display != Display::None && !own.is_out_of_flow() && (own.float || !own.display.is_inline_level() || self.holds_blocks(child, &own))
                }
            })
    }

    /// Children in normal flow: blocks stacked, inline content in lines.
    /// Returns content height, content extent and first baseline.
    #[allow(clippy::too_many_arguments)]
    fn layout_flow(&self, node: &Node, style: &Style, width: f32, measure: bool, frag: &mut Frag, x: f32, y: f32) -> (f32, f32, Option<f32>) {
        let (join_top, join_bottom) = self.joined.replace((false, false));
        self.trailing.set(0.0);
        let mut started = false;
        // The part of `previous_margin` that this box's own top margin already holds.
        let hoisted = Cell::new(0.0f32);
        let mut cursor = 0.0f32;
        let mut extent = 0.0f32;
        let mut baseline = None;
        let mut previous_margin = 0.0f32;
        let mut run: Vec<(&Node, Option<Rc<Style>>)> = Vec::new();
        let first_line = Cell::new(true);
        let mut absolutes: Vec<(&Node, Rc<Style>, f32)> = Vec::new();
        let reversed = node.get_attribute("reversed").is_some();
        let mut item_number = node.get_attribute("start").and_then(|s| s.parse::<i32>().ok()).unwrap_or_else(|| {
            if reversed { node.children().iter().filter(|c| c.is_element("li")).count() as i32 } else { 1 }
        });

        let owner_id = node.id();
        let flush_run = |run: &mut Vec<(&Node, Option<Rc<Style>>)>, cursor: &mut f32, extent: &mut f32, baseline: &mut Option<f32>, previous_margin: &mut f32, frag: &mut Frag| {
            if run.is_empty() {
                return;
            }
            let origin = self.origin.get();
            let band = (!measure).then_some((origin.0 + x, origin.1 + y + *cursor + *previous_margin));
            if first_line.get() {
                self.indent.set(definite(style.text_indent, if width < UNBOUNDED { width } else { 0.0 }).unwrap_or(0.0));
            }
            let (lines, height, used, first) = self.layout_inline(run, style, width, measure, band, owner_id);
            run.clear();
            self.indent.set(0.0);
            if height <= 0.0 {
                for mut line in lines {
                    line.x += x;
                    line.y += y + *cursor + *previous_margin;
                    frag.children.push(line);
                }
                return;
            }
            first_line.set(false);
            *cursor += *previous_margin - hoisted.take();
            *previous_margin = 0.0;
            for mut line in lines {
                line.x += x;
                line.y += y + *cursor;
                frag.children.push(line);
            }
            if baseline.is_none() {
                *baseline = first.map(|b| b + *cursor);
            }
            *cursor += height;
            *extent = extent.max(used);
        };

        let mut children = Vec::with_capacity(node.children().len());
        self.flow_children(node, None, style, &mut children);
        for (child, inherited) in children {
            let child_style = match child.node_type() {
                NodeType::Text(_) => {
                    run.push((child, inherited));
                    continue;
                }
                NodeType::Element { .. } => self.style(child, inherited.as_deref().unwrap_or(style)),
                _ => continue,
            };
            if child_style.display == Display::None || (child_style.caption && style.display == Display::Table) {
                continue;
            }
            if child_style.is_out_of_flow() {
                let after_text = run.iter().any(|(node, _)| !matches!(node.node_type(), NodeType::Text(t) if t.trim().is_empty()));
                if after_text {
                    // It has its place in the line, or under it.
                    run.push((child, inherited));
                } else {
                    absolutes.push((child, child_style, cursor + previous_margin));
                }
                continue;
            }
            if child_style.float && !measure {
                flush_run(&mut run, &mut cursor, &mut extent, &mut baseline, &mut previous_margin, frag);
                let mut laid = self.layout_box(child, &child_style, width, width, Sizing::fill(), true);
                let (w, h) = (laid.frag.w + laid.margin[1] + laid.margin[3], laid.frag.h + laid.margin[0] + laid.margin[2]);
                let origin = self.origin.get();
                let (left, right) = (origin.0 + x, origin.0 + x + width);
                let mut top = origin.1 + y + cursor + previous_margin;
                if child_style.clear != 0 {
                    top = top.max(self.floats_bottom(child_style.clear));
                }
                // Lower the float until it fits beside the floats already there.
                let (fx, fy) = loop {
                    let (l, r) = self.free_band(top, top + h.max(1.0), left, right);
                    if r - l >= w || (l <= left && r >= right) {
                        break (if child_style.float_right { r - w } else { l }, top);
                    }
                    let next = self.floats.borrow().last().map(|fs| fs.iter().map(|f| f.y + f.h).filter(|b| *b > top).fold(f32::INFINITY, f32::min)).unwrap_or(f32::INFINITY);
                    if !next.is_finite() {
                        break (if child_style.float_right { right - w } else { left }, top);
                    }
                    top = next;
                };
                if let Some(current) = self.floats.borrow_mut().last_mut() {
                    current.push(FloatBox { right: child_style.float_right, x: fx, y: fy, w, h });
                }
                laid.frag.x = fx - origin.0 + laid.margin[3];
                laid.frag.y = fy - origin.1 + laid.margin[0];
                extent = extent.max(w);
                frag.children.push(laid.frag);
                continue;
            }
            if child_style.display.is_inline_level() || child_style.float {
                run.push((child, inherited));
                continue;
            }
            flush_run(&mut run, &mut cursor, &mut extent, &mut baseline, &mut previous_margin, frag);
            if child_style.clear != 0 && !measure {
                let below = self.floats_bottom(child_style.clear) - self.origin.get().1 - y;
                let top = self.top_margin(child, &child_style, width);
                // Clearance puts the border edge, not the margin, at the floats' bottom.
                if below > cursor + join_margins(previous_margin, top) {
                    cursor = below - top;
                    previous_margin = 0.0;
                }
            }
            // The child's position in the formatting context, for floats.
            let child_margin = resolve_edges(&child_style.margin, width);
            // The first child's margin is already part of this box's own.
            let first = join_top && !started && cursor == 0.0;
            started = true;
            let gap_above = |top: f32| if first { 0.0 } else { join_margins(previous_margin, top) - hoisted.get() };
            let child_gap = gap_above(self.top_margin(child, &child_style, width));
            self.in_flow.set(true);
            if child.is_element("li") {
                item_number = child.get_attribute("value").and_then(|v| v.parse().ok()).unwrap_or(item_number);
                self.item_number.set(Some(item_number));
                item_number += if reversed { -1 } else { 1 };
            }
            let saved_origin = self.origin.get();
            self.origin.set((saved_origin.0 + x + child_margin[3], saved_origin.1 + y + cursor + child_gap));
            let mut laid = self.layout_box(child, &child_style, width, width, if measure { Sizing::measure() } else { Sizing::fill() }, false);
            self.origin.set(saved_origin);
            // Adjacent vertical margins collapse into the larger.
            let top = laid.margin[0];
            // An empty block (no height, content or decoration) has no box of its own:
            // its top and bottom margins collapse together and with its neighbours'.
            if is_void(&laid.frag) {
                laid.frag.x = x + laid.margin[3];
                laid.frag.y = y + cursor + gap_above(top);
                previous_margin = join_margins(join_margins(previous_margin, top), laid.margin[2]);
                if first {
                    hoisted.set(top);
                }
                frag.children.push(laid.frag);
                continue;
            }
            let gap = gap_above(top);
            hoisted.set(0.0);
            let outer_w = laid.frag.w + laid.margin[1] + laid.margin[3];
            let mut left = laid.margin[3];
            if !measure && laid.frag.w < width {
                let free = width - laid.frag.w - laid.margin[1] - laid.margin[3];
                match (laid.auto_margin[3], laid.auto_margin[1]) {
                    (true, true) => left = laid.margin[3] + free / 2.0,
                    (true, false) => left = laid.margin[3] + free,
                    _ => {
                        if style.center_blocks && free > 0.0 {
                            left += free / 2.0;
                        }
                    }
                }
            }
            laid.frag.x = x + left;
            laid.frag.y = y + cursor + gap;
            self.offset_relative(&mut laid.frag, &child_style, width);
            if baseline.is_none() {
                baseline = laid.baseline.map(|b| b - laid.margin[0] + cursor + gap);
            }
            cursor += gap + laid.frag.h;
            previous_margin = laid.margin[2];
            extent = extent.max(outer_w);
            frag.children.push(laid.frag);
        }
        flush_run(&mut run, &mut cursor, &mut extent, &mut baseline, &mut previous_margin, frag);
        if join_bottom {
            self.trailing.set(previous_margin - hoisted.get());
        } else {
            cursor += previous_margin - hoisted.get();
        }

        if !measure {
            for (child, child_style, static_y) in absolutes {
                frag.overlays.push(Self::mark(child, (x, y + static_y), [0.0; 2]));
            }
        }
        (cursor, extent, baseline)
    }

    fn offset_relative(&self, frag: &mut Frag, style: &Style, cb: f32) {
        translate(frag, style);
        // Positioned boxes and the items of flex and grid containers take a `z-index`.
        let level = style.z_index.filter(|_| style.position != Position::Static || style.is_item);
        frag.stacked = level.is_some() || style.opacity < 1.0;
        frag.z_index = level.unwrap_or(0);
        if style.position == Position::Sticky {
            let height = self.viewport.height;
            let insets = Insets { top: definite(style.inset[0], height), bottom: definite(style.inset[2], height) };
            if insets.top.is_some() || insets.bottom.is_some() {
                frag.sticky = Some(insets);
                // It paints over the content it passes.
                frag.stacked = true;
            }
        }
        if style.position != Position::Relative {
            return;
        }
        frag.positioned = true;
        if let Some(left) = definite(style.inset[3], cb) {
            frag.x += left;
        } else if let Some(right) = definite(style.inset[1], cb) {
            frag.x -= right;
        }
        if let Some(top) = definite(style.inset[0], 0.0) {
            frag.y += top;
        } else if let Some(bottom) = definite(style.inset[2], 0.0) {
            frag.y -= bottom;
        }
    }

    /// The place in the flow of an absolutely positioned box, for its containing block to find.
    fn mark(node: &Node, at: (f32, f32), lean: Lean) -> Frag {
        Frag { x: at.0, y: at.1, spot: Some((node.id(), lean)), ..Frag::default() }
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_absolute(&self, node: &Node, style: &Style, cb_w: f32, cb_h: f32, static_x: f32, static_y: f32, lean: Lean) -> Frag {
        let saved = self.cb_height.replace(cb_h);
        let (l, r) = (definite(style.inset[3], cb_w), definite(style.inset[1], cb_w));
        let (t, b) = (definite(style.inset[0], cb_h), definite(style.inset[2], cb_h));
        let mut sizing = Sizing::fill();
        // With both insets set and no height of its own, the box stretches between them.
        if let (Some(t), Some(b)) = (t, b)
            && style.height.is_auto() && !style.content_height && style.aspect_ratio.is_none() && !is_replaced(&tag(node)) && style.display != Display::Table
        {
            let margin = resolve_edges(&style.margin, cb_w);
            sizing.height = Some((cb_h - t - b - margin[0] - margin[2]).max(0.0));
        }
        let mut laid = self.layout_box(node, style, cb_w, cb_w, sizing, false);
        self.cb_height.set(saved);
        // Auto margins share what is left between two insets.
        if let (Some(t), Some(b)) = (t, b) {
            let left = cb_h - t - b - laid.frag.h - laid.margin[0] - laid.margin[2];
            match (laid.auto_margin[0], laid.auto_margin[2]) {
                (true, true) => laid.margin[0] = left / 2.0,
                (true, false) => laid.margin[0] = left,
                _ => {}
            }
        }
        if let (Some(l), Some(r)) = (l, r) {
            let left = cb_w - l - r - laid.frag.w - laid.margin[1] - laid.margin[3];
            match (laid.auto_margin[3], laid.auto_margin[1]) {
                (true, true) => laid.margin[3] = (left / 2.0).max(0.0),
                (true, false) => laid.margin[3] = left,
                _ => {}
            }
        }
        let mut frag = laid.frag;
        let static_x = static_x - lean[0] * (frag.w + laid.margin[1] + laid.margin[3]);
        let static_y = static_y - lean[1] * (frag.h + laid.margin[0] + laid.margin[2]);
        frag.x = match (l, r) {
            (Some(l), _) => l + laid.margin[3],
            (None, Some(r)) => cb_w - r - frag.w - laid.margin[1],
            (None, None) => static_x + laid.margin[3],
        };
        frag.y = match (t, b) {
            (Some(t), _) => t + laid.margin[0],
            (None, Some(b)) => cb_h - b - frag.h - laid.margin[2],
            (None, None) => static_y + laid.margin[0],
        };
        translate(&mut frag, style);
        frag.z_index = style.z_index.unwrap_or(0);
        frag.stacked = style.z_index.is_some();
        if style.position == Position::Fixed && t.is_none() && b.is_none() {
            frag.y = static_y + laid.margin[0];
        }
        frag
    }

    /// Size and paint of a replaced element's content box.
    fn replaced(&self, node: &Node, tag: &str, style: &Style, cb: f32, width: Option<f32>, height: Option<f32>) -> Option<(f32, f32, Vec<DisplayItem>)> {
        let attr = |name: &str| node.get_attribute(name).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok());
        let css_w = width.or_else(|| definite(style.width, cb).map(|w| if style.border_box { (w - style.border[1] - style.border[3]).max(0.0) } else { w }));
        let padding = resolve_edges(&style.padding, cb);
        let frame_h = padding[0] + padding[2] + style.border[0] + style.border[2];
        let css_h = definite(style.height, self.cb_height.get()).map(|h| if style.border_box { (h - frame_h).max(0.0) } else { h });
        // A control's text goes by the height the box is given.
        let css_h = height.filter(|_| matches!(tag, "input" | "select" | "textarea")).map(|h| (h - frame_h).max(0.0)).or(css_h);
        let indent = definite(style.text_indent, cb).unwrap_or(0.0);
        let text_style = style.text_style();
        let line = style.line_px();
        match tag {
            "img" | "svg" | "video" | "canvas" | "iframe" | "embed" | "object" => {
                let src = self.picks.get(&node.id()).cloned().or_else(|| image_source(node)).or_else(|| node.get_attribute("data").map(str::to_string)).unwrap_or_default();
                let loaded = self.images.get(&src);
                let video = if tag == "video" { crate::media::shown(node.id()) } else { None };
                let natural = video.map(|(_, w, h)| (w, h)).or_else(|| {
                    // The attributes are how many pixels there are, not how wide the box is.
                    let side = |name: &str, or: f32| node.get_attribute(name).and_then(|v| v.trim().parse::<u32>().ok()).map_or(or, |n| n as f32);
                    (tag == "canvas").then(|| (side("width", 300.0), side("height", 150.0)))
                }).filter(|(w, h)| *w > 0.0 && *h > 0.0);
                let intrinsic = natural.or_else(|| loaded.map(|i| (i.width, i.height))).or_else(|| match tag {
                    "img" => None,
                    "svg" => node.get_attribute("viewBox").or_else(|| node.get_attribute("viewbox")).and_then(|vb| {
                        let n: Vec<f32> = vb.split([' ', ',']).filter_map(|p| p.parse().ok()).collect();
                        (n.len() == 4 && n[2] > 0.0 && n[3] > 0.0).then(|| (n[2], n[3]))
                    }).map(|(w, h)| {
                        // Only a view box: as wide as the containing block, like a block image.
                        if css_w.is_none() && css_h.is_none() && attr("width").is_none() && attr("height").is_none() {
                            let fill = if cb > 0.0 && cb < UNBOUNDED { cb } else { 300.0 };
                            (fill, fill * h / w)
                        } else {
                            (w, h)
                        }
                    }),
                    _ => Some((300.0, 150.0)),
                });
                let (aw, ah) = (attr("width"), attr("height"));
                let (mut w, mut h) = (css_w, css_h);
                let ratio = style.aspect_ratio.or_else(|| intrinsic.filter(|(iw, ih)| *iw > 0.0 && *ih > 0.0).map(|(iw, ih)| iw / ih).or_else(|| aw.zip(ah).filter(|(_, h)| *h > 0.0).map(|(w, h)| w / h)));
                let (free_w, free_h) = (w.is_none(), h.is_none());
                match (w, h, ratio) {
                    (Some(_), None, Some(r)) => h = w.map(|w| w / r),
                    (None, Some(_), Some(r)) => w = h.map(|h| h * r),
                    _ => {}
                }
                let mut w = w.or(intrinsic.map(|i| i.0)).unwrap_or(0.0);
                let mut h = h.or(intrinsic.map(|i| i.1)).unwrap_or(0.0);
                // The limits shrink or grow both sides while the ratio is free to hold.
                let content = |len: Len, base: f32, a: usize, b: usize| {
                    definite(len, base).map(|v| if style.border_box { (v - style.border[a] - style.border[b] - style.padding[a].or_zero(cb) - style.padding[b].or_zero(cb)).max(0.0) } else { v })
                };
                let base_h = self.cb_height.get();
                let (min_w, max_w) = (content(style.min_width, cb, 1, 3).unwrap_or(0.0), content(style.max_width, cb, 1, 3).unwrap_or(f32::MAX));
                let (min_h, max_h) = (content(style.min_height, base_h, 0, 2).unwrap_or(0.0), content(style.max_height, base_h, 0, 2).unwrap_or(f32::MAX));
                let limited = w.min(max_w).max(min_w);
                if limited != w {
                    if let Some(r) = ratio.filter(|_| free_h) {
                        h = limited / r;
                    }
                    w = limited;
                }
                let limited = h.min(max_h).max(min_h);
                if limited != h {
                    if let Some(r) = ratio.filter(|_| free_w) {
                        w = (limited * r).min(max_w).max(min_w);
                    }
                    h = limited;
                }
                let mut paint = Vec::new();
                if tag == "svg" && w > 0.0 && h > 0.0 && style.visible {
                    let markup = self.sprites.markup(node, style, (w, h), self);
                    paint.push(DisplayItem::Vector { markup: markup.into(), x: 0.0, y: 0.0, width: w, height: h, color: style.color });
                }
                // A loaded iframe shows its document, clipped to the frame.
                if tag == "iframe" && w > 0.0 && h > 0.0 && style.visible
                    && let Some(frame) = self.frames.get(&node.id())
                {
                    paint.push(DisplayItem::Clip { x: 0.0, y: 0.0, width: w, height: h });
                    paint.extend(frame.items().iter().cloned());
                    paint.push(DisplayItem::Unclip);
                }
                if (video.is_some() || tag == "canvas") && natural.is_some() && w > 0.0 && h > 0.0 && style.visible {
                    let [x, y, dw, dh] = background::fit(style.fit, &style.fit_position, natural.unwrap_or_default(), w, h);
                    let radii = background::radii(&style.radii, w, h);
                    let clip = if radii != [0.0; 4] {
                        Some(DisplayItem::ClipRound { x: 0.0, y: 0.0, width: w, height: h, radii })
                    } else {
                        (dw > w + 0.5 || dh > h + 0.5).then_some(DisplayItem::Clip { x: 0.0, y: 0.0, width: w, height: h })
                    };
                    let clipped = clip.is_some();
                    paint.extend(clip);
                    paint.push(match video {
                        Some((player, ..)) => DisplayItem::Video { player, x, y, width: dw, height: dh },
                        None => DisplayItem::Canvas { node: node.id(), pixels: None, x, y, width: dw, height: dh },
                    });
                    if clipped {
                        paint.push(DisplayItem::Unclip);
                    }
                }
                if tag == "img" && (w > 0.0 || h > 0.0) {
                    let [x, y, dw, dh] = background::fit(style.fit, &style.fit_position, intrinsic.unwrap_or((0.0, 0.0)), w, h);
                    let radii = background::radii(&style.radii, w, h);
                    let clip = if radii != [0.0; 4] {
                        Some(DisplayItem::ClipRound { x: 0.0, y: 0.0, width: w, height: h, radii })
                    } else {
                        (dw > w + 0.5 || dh > h + 0.5).then_some(DisplayItem::Clip { x: 0.0, y: 0.0, width: w, height: h })
                    };
                    let clipped = clip.is_some();
                    paint.extend(clip);
                    paint.push(DisplayItem::Image { url: src, x, y, width: dw, height: dh, alt: node.get_attribute("alt").unwrap_or("").to_string(), data: loaded.map(|i| Arc::clone(&i.data)) });
                    if clipped {
                        paint.push(DisplayItem::Unclip);
                    }
                }
                Some((w, h, paint))
            }
            "input" => {
                let kind = node.get_attribute("type").unwrap_or("text").to_ascii_lowercase();
                match kind.as_str() {
                    "checkbox" | "radio" => {
                        let mut paint = Vec::new();
                        let (w, h) = (css_w.unwrap_or(11.0), css_h.unwrap_or(11.0));
                        if node.get_attribute("checked").is_some() && !style.appearance_none {
                            let (full_w, full_h) = (w + 2.0, h + 2.0);
                            let mut fill = |inset: f32, radius: f32, color: Color| {
                                paint.push(DisplayItem::RoundedBox { x: inset - 1.0, y: inset - 1.0, width: full_w - 2.0 * inset, height: full_h - 2.0 * inset, radii: [radius; 4], fill: Some(color), border: 0.0, border_color: color });
                            };
                            if kind == "radio" {
                                let round = full_w.min(full_h) / 2.0;
                                fill(0.0, round, ACCENT);
                                fill(1.0, round - 1.0, WHITE);
                                fill(round * 0.45, round * 0.55, ACCENT);
                            } else {
                                fill(0.0, 2.5, ACCENT);
                                let tick = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 13 13"><path d="M3 6.7 5.5 9.2 10.2 3.9" fill="none" stroke="#fff" stroke-width="1.8"/></svg>"##;
                                paint.push(DisplayItem::Vector { markup: tick.into(), x: -1.0, y: -1.0, width: full_w, height: full_h, color: WHITE });
                            }
                        }
                        Some((w, h, paint))
                    }
                    "file" => {
                        // The browser's own button, then the name of the chosen file (none yet).
                        let label = crate::locale::text(crate::locale::Text::ChooseFile);
                        let chosen = crate::locale::text(crate::locale::Text::NoFileChosen);
                        let button_w = self.text_width(label, &text_style) + 12.0;
                        let chosen_w = self.text_width(chosen, &text_style);
                        let w = css_w.unwrap_or(button_w + 6.0 + chosen_w + 4.0);
                        let h = css_h.unwrap_or(line);
                        let y = (h - style.font_size) / 2.0;
                        let mut paint = Vec::new();
                        if !style.appearance_none {
                            paint.push(rect(1.0, 1.0, button_w, (h - 2.0).max(0.0), Color::new(239, 239, 239, 255)));
                        }
                        paint.push(DisplayItem::Text { content: label.into(), x: 6.0, y, color: style.color, style: Arc::new(text_style.clone()) });
                        paint.push(DisplayItem::Text { content: chosen.into(), x: button_w + 6.0, y, color: style.color, style: Arc::new(text_style) });
                        Some((w, h, paint))
                    }
                    "submit" | "button" | "reset" | "image" => {
                        let label = node.get_attribute("value").map(str::to_string).unwrap_or_else(|| match kind.as_str() {
                            "submit" => "Submit".into(),
                            "reset" => "Reset".into(),
                            _ => String::new(),
                        });
                        let text_w = self.text_width(&label, &text_style);
                        let w = css_w.unwrap_or(text_w);
                        let h = css_h.unwrap_or(line);
                        let mut paint = vec![DisplayItem::Text {
                            content: label,
                            x: (w - text_w) / 2.0 + indent,
                            y: (h - style.font_size) / 2.0,
                            color: style.color,
                            style: Arc::new(text_style),
                        }];
                        // A label moved out of the button, for a picture in its place, does not show.
                        if indent != 0.0 {
                            paint.insert(0, DisplayItem::Clip { x: 0.0, y: 0.0, width: w, height: h });
                            paint.push(DisplayItem::Unclip);
                        }
                        Some((w, h, paint))
                    }
                    "range" => {
                        let (w, h) = (css_w.unwrap_or(129.0), css_h.unwrap_or(16.0));
                        if style.appearance_none {
                            return Some((w, h, Vec::new()));
                        }
                        // The track, filled up to the thumb, and the thumb at the value's place in [min, max].
                        let min = attr("min").unwrap_or(0.0);
                        let max = attr("max").unwrap_or(100.0);
                        let value = attr("value").unwrap_or((min + max) / 2.0).clamp(min.min(max), min.max(max));
                        let fraction = if max > min { (value - min) / (max - min) } else { 0.0 };
                        let thumb = h.min(16.0);
                        let track_y = h / 2.0 - 3.0;
                        let thumb_x = fraction * (w - thumb).max(0.0);
                        let bar = |x: f32, y: f32, width: f32, height: f32, color: Color| DisplayItem::RoundedBox { x, y, width, height, radii: [height / 2.0; 4], fill: Some(color), border: 0.0, border_color: color };
                        Some((w, h, vec![
                            bar(0.0, track_y, w, 6.0, Color::new(208, 208, 208, 255)),
                            bar(0.0, track_y, thumb_x + thumb / 2.0, 6.0, ACCENT),
                            bar(thumb_x, (h - thumb) / 2.0, thumb, thumb, ACCENT),
                        ]))
                    }
                    "color" => Some((css_w.unwrap_or(40.0), css_h.unwrap_or(21.0), vec![])),
                    _ => {
                        let size = attr("size").unwrap_or(20.0);
                        let w = css_w.unwrap_or(size * style.font_size * 0.64);
                        let h = css_h.unwrap_or(line);
                        let (text, color) = match node.get_attribute("value").filter(|v| !v.is_empty()) {
                            Some(v) if kind == "password" => ("•".repeat(v.chars().count()), style.color),
                            Some(v) => (v.to_string(), style.color),
                            None => (node.get_attribute("placeholder").unwrap_or("").to_string(), PLACEHOLDER),
                        };
                        let y = (h - style.font_size) / 2.0;
                        let paint = if text.is_empty() {
                            Vec::new()
                        } else if color == PLACEHOLDER {
                            vec![DisplayItem::Text { content: self.clip_text(&text, w - indent, &text_style), x: indent, y, color, style: Arc::new(text_style) }]
                        } else {
                            // The value keeps its full width; the field shows it from its scroll, clipped.
                            let scroll = self.field_scroll(node.id(), &text, &text_style, w);
                            vec![
                                DisplayItem::Clip { x: 0.0, y: 0.0, width: w, height: h },
                                DisplayItem::Text { content: text, x: indent - scroll, y, color, style: Arc::new(text_style) },
                                DisplayItem::Unclip,
                            ]
                        };
                        Some((w, h, paint))
                    }
                }
            }
            "textarea" => {
                let cols = attr("cols").unwrap_or(20.0);
                let rows = attr("rows").unwrap_or(2.0);
                let w = css_w.unwrap_or(cols * style.font_size * 0.55 + 15.0);
                let h = css_h.unwrap_or(rows * line);
                let mut text = String::new();
                node.collect_text(&mut text);
                let (text, color) = if text.is_empty() {
                    (node.get_attribute("placeholder").unwrap_or("").to_string(), PLACEHOLDER)
                } else {
                    (text, style.color)
                };
                let value_shown = color == style.color;
                let paint = if !value_shown {
                    text.lines()
                        .take((h / line).max(1.0) as usize)
                        .enumerate()
                        .map(|(i, l)| DisplayItem::Text { content: self.clip_text(l, w, &text_style), x: 0.0, y: i as f32 * line + (line - style.font_size) / 2.0, color, style: Arc::new(text_style.clone()) })
                        .collect()
                } else {
                    // The value wraps to the field's width and shows from the scroll that keeps the caret in view.
                    let (lines, scroll) = self.textarea_view(node.id(), &text, style, w, h, line);
                    let mut paint = vec![DisplayItem::Clip { x: 0.0, y: 0.0, width: w, height: h }];
                    for (i, (_, segment)) in lines.iter().enumerate() {
                        let y = i as f32 * line - scroll;
                        if y + line < 0.0 || y > h {
                            continue;
                        }
                        paint.push(DisplayItem::Text { content: segment.clone(), x: 0.0, y: y + (line - style.font_size) / 2.0, color, style: Arc::new(text_style.clone()) });
                    }
                    paint.push(DisplayItem::Unclip);
                    paint
                };
                Some((w, h, paint))
            }
            "select" => {
                let mut options = Vec::new();
                collect_options(node, &mut options);
                let chosen = options.iter().find(|(_, selected)| *selected).or(options.first()).map(|(t, _)| t.clone()).unwrap_or_default();
                let widest = options.iter().map(|(t, _)| self.text_width(t, &text_style)).fold(0.0f32, f32::max);
                // Room for the arrow, which `appearance: none` drops.
                let arrow_w = if style.appearance_none { 0.0 } else { 16.0 };
                let w = css_w.unwrap_or(widest + arrow_w);
                let h = css_h.unwrap_or(line);
                let y = (h - style.font_size) / 2.0;
                let mut paint = vec![DisplayItem::Text { content: self.clip_text(&chosen, (w - arrow_w).max(0.0), &text_style), x: 0.0, y, color: style.color, style: Arc::new(text_style) }];
                if arrow_w > 0.0 {
                    let arrow = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M1.5 3.2 5 6.8 8.5 3.2" fill="none" stroke="currentColor" stroke-width="1.6"/></svg>"#;
                    paint.push(DisplayItem::Vector { markup: arrow.into(), x: w - 9.0, y: (h - 10.0) / 2.0, width: 10.0, height: 10.0, color: style.color });
                }
                Some((w, h, paint))
            }
            "progress" | "meter" => {
                let is_meter = tag == "meter";
                let (w, h) = (css_w.unwrap_or(if is_meter { 80.0 } else { 160.0 }), css_h.unwrap_or(16.0));
                let track = Color::new(224, 224, 224, 255);
                let fill = if is_meter { Color::new(19, 160, 60, 255) } else { ACCENT };
                // A thin rounded bar in the middle of its box, filled from the left.
                let thick = (h * 0.5).max(6.0).min(h);
                let bar = |width: f32, color: Color| DisplayItem::RoundedBox { x: 0.0, y: (h - thick) / 2.0, width, height: thick, radii: [(thick / 2.0).min(width / 2.0); 4], fill: Some(color), border: 0.0, border_color: color };
                let mut paint = vec![bar(w, track)];
                let fraction = if is_meter {
                    let (min, max) = (attr("min").unwrap_or(0.0), attr("max").unwrap_or(1.0));
                    (max > min).then(|| ((attr("value").unwrap_or(min) - min) / (max - min)).clamp(0.0, 1.0))
                } else {
                    // A progress with no value is indeterminate: no fill is drawn.
                    attr("value").map(|v| (v / attr("max").filter(|m| *m > 0.0).unwrap_or(1.0)).clamp(0.0, 1.0))
                };
                if let Some(fraction) = fraction {
                    paint.push(bar(fraction * w, fill));
                }
                Some((w, h, paint))
            }
            _ => None,
        }
    }

    /// `text` cut to fit `width`.
    fn clip_text(&self, text: &str, width: f32, style: &TextStyle) -> String {
        if self.text_width(text, style) <= width {
            return text.to_string();
        }
        let mut out = String::new();
        for c in text.chars() {
            out.push(c);
            if self.text_width(&out, style) > width {
                out.pop();
                break;
            }
        }
        out
    }

    /// Inline content of `nodes` in line boxes of `width`. Returns the line
    /// fragments (relative to the content box), height, widest line and the
    /// first baseline.
    /// `owner` is the element the nodes are the inline content of (`usize::MAX`: none), for clicks.
    /// Splits the words that are wider than `width` and may break in their middle (`break-word`
    /// and `anywhere`) at the characters where they stop fitting. Other words keep their place.
    fn split_overlong(&self, atoms: Vec<Atom>, width: f32) -> Vec<Atom> {
        use crate::rendering::linebreak::{OverflowWrap, wrap};
        if !width.is_finite() || width <= 0.0 {
            return atoms;
        }
        let mut out = Vec::with_capacity(atoms.len());
        for atom in atoms {
            match atom {
                Atom::Word { text, width: word_w, style, href, owners, glue, owner, source }
                    if word_w > width && style.overflow_wrap != OverflowWrap::Normal && !style.nowrap =>
                {
                    let chars: Vec<char> = text.chars().collect();
                    let text_style = style.text_style();
                    let measure = |s: &str| self.text_width(s, &text_style);
                    for (k, (a, b)) in wrap(&chars, width, style.word_break, OverflowWrap::Anywhere, &measure).into_iter().enumerate() {
                        if k > 0 {
                            out.push(Atom::Space { width: 0.0, style: Rc::clone(&style), href: href.clone(), owners: owners.clone(), owner, source: (source.0, source.1 + a) });
                        }
                        let piece: String = chars[a..b].iter().collect();
                        out.push(Atom::Word { width: self.text_width(&piece, &text_style), text: piece, style: Rc::clone(&style), href: href.clone(), owners: owners.clone(), glue, owner, source: (source.0, source.1 + a) });
                    }
                }
                other => out.push(other),
            }
        }
        out
    }

    fn layout_inline(&self, nodes: &[(&Node, Option<Rc<Style>>)], parent: &Style, width: f32, measure: bool, band: Option<(f32, f32)>, owner: usize) -> (Vec<Frag>, f32, f32, Option<f32>) {
        let mut atoms = Vec::new();
        let mut boxes = Vec::new();
        let indent = self.indent.take();
        for (node, inherited) in nodes {
            self.atoms(node, inherited.as_deref().unwrap_or(parent), None, &[], &mut atoms, &mut boxes, width, measure, owner);
        }
        let mut atoms = self.split_overlong(atoms, width);
        if !atoms.iter().any(|a| matches!(a, Atom::Word { .. } | Atom::Box { .. } | Atom::Break { .. } | Atom::Edge { .. })) {
            let children: Vec<Frag> = atoms.into_iter().filter_map(|a| if let Atom::Placed { frag, .. } = a { Some(frag) } else { None }).collect();
            let lines = if children.is_empty() { Vec::new() } else { vec![Frag { children: children.into(), ..Frag::default() }] };
            return (lines, 0.0, 0.0, None);
        }
        if let Some((text, style)) = self.lead.take() {
            let text_style = style.text_style();
            let nowhere = (usize::MAX, 0);
            let gap = if text.ends_with(' ') { 0.0 } else { style.font_size * 0.4 };
            let text_w = self.text_width(&text, &text_style);
            atoms.insert(0, Atom::Word { text, width: text_w, style, href: None, owners: Vec::new(), glue: false, owner, source: nowhere });
            atoms.insert(1, Atom::Edge { width: gap, owners: Vec::new(), id: usize::MAX });
        }
        if indent != 0.0 {
            atoms.insert(0, Atom::Edge { width: indent, owners: Vec::new(), id: usize::MAX });
        }
        let line_estimate = parent.line_px().max(1.0);
        let room = |top: f32| -> (f32, f32) {
            match band {
                Some((bx, by)) => {
                    let (l, r) = self.free_band(by + top, by + top + line_estimate, bx, bx + width);
                    (l - bx, r - l)
                }
                None => (0.0, width),
            }
        };
        let mut lines = break_lines(&atoms, &room, line_estimate, parent);
        if let Some(most) = parent.line_clamp.filter(|most| lines.len() > *most) {
            lines.truncate(most);
            if let Some(last) = lines.last_mut() {
                self.ellipsize(&mut atoms, last, parent);
            }
        }
        if parent.ellipsis && parent.overflow_hidden && !measure {
            for line in lines.iter_mut().filter(|line| line.width > line.room + 0.5) {
                self.ellipsize(&mut atoms, line, parent);
            }
        }
        let mut out = Vec::new();
        let mut y = 0.0f32;
        let mut widest = 0.0f32;
        let mut first_baseline = None;
        let strut = Strut::of(parent);
        for line in lines {
            // An old page's line is only as high as what is in it.
            let bare = computed::quirks() && line.placed.iter().any(|(i, _)| matches!(atoms[*i], Atom::Word { .. } | Atom::Box { .. }));
            let (mut ascent, mut descent) = if bare { (f32::MIN, f32::MIN) } else { (strut.ascent, strut.descent) };
            // Boxes aligned to the line's top or bottom only make it taller.
            let mut tallest = 0.0f32;
            for &(i, _) in &line.placed {
                match &atoms[i] {
                    Atom::Word { style, .. } | Atom::Space { style, .. } => {
                        let s = Strut::of(style);
                        ascent = ascent.max(s.ascent + style.rise);
                        descent = descent.max(s.descent - style.rise);
                    }
                    Atom::Box { laid, style, .. } => {
                        let h = laid.frag.h + laid.margin[0] + laid.margin[2];
                        if matches!(style.line_align, LineAlign::Top | LineAlign::Bottom) {
                            tallest = tallest.max(h);
                        } else if style.line_align == LineAlign::Middle {
                            let half = h / 2.0;
                            let mid = strut.ascent - parent.font_size * 0.3;
                            ascent = ascent.max(half + (strut.ascent - mid));
                            descent = descent.max(half - (strut.ascent - mid));
                        } else {
                            let base = laid.baseline.unwrap_or(h);
                            ascent = ascent.max(base + style.box_rise);
                            descent = descent.max(h - base - style.box_rise);
                        }
                    }
                    _ => {}
                }
            }
            if line.placed.is_empty() && !line.forced {
                continue;
            }
            if ascent == f32::MIN {
                (ascent, descent) = (0.0, 0.0);
            }
            let height = (ascent + descent).max(tallest);
            let baseline = y + ascent;
            if first_baseline.is_none() {
                first_baseline = Some(baseline);
            }
            let shift_x = line.offset + if measure || width >= UNBOUNDED {
                0.0
            } else {
                match parent.align {
                    Align::Center => ((line.room - line.width) / 2.0).max(0.0),
                    Align::End => (line.room - line.width).max(0.0),
                    _ => 0.0,
                }
            };
            widest = widest.max(line.width);
            let mut frag = Frag { x: shift_x, y, w: line.width, h: height, ..Frag::default() };
            // Inline box backgrounds and borders, per line.
            let mut spans: HashMap<usize, (f32, f32)> = HashMap::new();
            // The opacity of inline boxes with their enclosing ones, where not 1.
            let mut fades: HashMap<usize, f32> = HashMap::new();
            for &(i, x) in &line.placed {
                let (owners, w) = match &atoms[i] {
                    Atom::Word { owners, width, .. } | Atom::Space { owners, width, .. } => (owners, *width),
                    Atom::Box { owners, laid, .. } => (owners, laid.frag.w + laid.margin[1] + laid.margin[3]),
                    Atom::Edge { owners, width, .. } => (owners, *width),
                    _ => continue,
                };
                let mut opacity = 1.0;
                for &owner in owners {
                    opacity *= boxes[owner].style.opacity;
                    if opacity < 1.0 {
                        fades.insert(owner, opacity);
                    }
                    let e = spans.entry(owner).or_insert((x, x + w));
                    e.0 = e.0.min(x);
                    e.1 = e.1.max(x + w);
                }
            }
            if !measure {
                let mut ids: Vec<&usize> = spans.keys().collect();
                ids.sort();
                for id in ids {
                    let (start, end) = spans[id];
                    let decor: &InlineBox = &boxes[*id];
                    let style = &decor.style;
                    if !style.visible {
                        continue;
                    }
                    let opacity = fades.get(id).copied().unwrap_or(1.0);
                    let baseline = baseline - y - style.rise;
                    let top = baseline - style.font_size * 0.9 - decor.padding[0] - style.border[0];
                    let bottom = baseline + style.font_size * 0.25 + decor.padding[2] + style.border[2];
                    let (x0, x1) = (start + decor.margin_left_if(start == line.start_of(*id, &atoms)), end);
                    let h = bottom - top;
                    let mut span = Frag { w: (x1 - x0).max(0.0), h, ..Frag::default() };
                    self.decorate_faded(&mut span, style, opacity);
                    for mut item in span.decoration {
                        shift(&mut item, x0, top);
                        frag.decoration.push(item);
                    }
                }
            }
            if !measure {
                self.paint_line(&atoms, &line, baseline - y, &mut frag, parent, &fades);
            }
            out.push(frag);
            y += height;
        }
        (out, y, widest, first_baseline)
    }

    /// Ends a line with an ellipsis, dropping what then no longer fits.
    fn ellipsize(&self, atoms: &mut [Atom], line: &mut Line, parent: &Style) {
        let dots = self.text_width("…", &parent.text_style());
        let limit = line.room - dots;
        for k in 0..line.placed.len() {
            let (index, x) = line.placed[k];
            match &mut atoms[index] {
                Atom::Word { text, width, style, .. } if x + *width > limit => {
                    let cut = self.clip_text(text, (limit - x).max(0.0), &style.text_style());
                    if cut.is_empty() && k > 0 {
                        line.placed.truncate(k);
                    } else {
                        *text = cut;
                        *width = self.text_width(text, &style.text_style());
                        line.placed.truncate(k + 1);
                    }
                    break;
                }
                Atom::Box { laid, .. } if k > 0 && x + laid.frag.w + laid.margin[1] + laid.margin[3] > limit => {
                    line.placed.truncate(k);
                    break;
                }
                _ => {}
            }
        }
        while let Some(&(index, x)) = line.placed.last() {
            if let Atom::Word { text, width, .. } = &mut atoms[index] {
                text.push('…');
                *width += dots;
                line.width = x + *width;
                return;
            }
            line.placed.pop();
        }
    }

    /// The lines of `text-decoration` under or through a run of text.
    fn text_line(&self, x: f32, y: f32, width: f32, style: &Style, frag: &mut Frag) {
        let thick = (style.font_size / 14.0).max(1.0);
        let color = style.line_color.unwrap_or(style.color);
        let (dash, step) = match style.line_dots {
            LineDots::Solid => return frag.items.push(rect(x, y, width, thick, color)),
            LineDots::Dotted => (thick, thick * 2.0),
            LineDots::Dashed => (thick * 3.0, thick * 5.0),
        };
        let mut at = 0.0;
        while at < width {
            frag.items.push(rect(x + at, y, dash.min(width - at), thick, color));
            at += step;
        }
    }

    /// Text, boxes and links of one line, relative to the line.
    fn paint_line(&self, atoms: &[Atom], line: &Line, baseline: f32, frag: &mut Frag, parent: &Style, fades: &HashMap<usize, f32>) {
        let opacity_in = |owners: &[usize]| owners.last().and_then(|owner| fades.get(owner)).copied().unwrap_or(1.0);
        let run_opacity = Cell::new(1.0);
        let mut run: Option<(String, f32, f32, Rc<Style>, Option<String>)> = None;
        let flush = |run: &mut Option<(String, f32, f32, Rc<Style>, Option<String>)>, frag: &mut Frag| {
            if let Some((text, x, w, style, href)) = run.take() {
                let trimmed = text.trim_end();
                if trimmed.is_empty() || !style.visible {
                    return;
                }
                let text_style = style.text_style();
                let baseline = baseline - style.rise;
                let y = baseline - style.font_size * 0.8;
                let painted = frag.items.len();
                frag.items.push(DisplayItem::Text { content: trimmed.to_string(), x, y, color: style.color, style: Arc::new(text_style) });
                if style.underline {
                    self.text_line(x, baseline + style.font_size * 0.12, w, &style, frag);
                }
                if style.strike {
                    self.text_line(x, baseline - style.font_size * 0.3, w, &style, frag);
                }
                if run_opacity.get() < 1.0 {
                    for item in &mut frag.items[painted..] {
                        if let DisplayItem::Text { color, .. } | DisplayItem::Rectangle { color, .. } = item {
                            let (r, g, b, a) = color.rgba();
                            *color = Color::new(r, g, b, (a as f32 * run_opacity.get()) as u8);
                        }
                    }
                }
                if let Some(href) = href {
                    frag.items.push(DisplayItem::Link { href, x, y: baseline - style.font_line.ascent, width: w, height: style.font_line.ascent + style.font_line.descent });
                }
            }
        };
        for &(i, x) in &line.placed {
            match &atoms[i] {
                Atom::Word { text, style, href, width, owners, owner, source, .. } => {
                    let baseline = baseline - style.rise;
                    if *owner != usize::MAX && style.visible && !style.no_pointer {
                        frag.regions.push((*owner, [x, baseline - style.font_line.ascent, *width, style.font_line.ascent + style.font_line.descent]));
                    }
                    if source.0 != usize::MAX {
                        let text_style = style.text_style();
                        let chars: Vec<char> = text.chars().collect();
                        let mut boundaries = Vec::with_capacity(chars.len() + 1);
                        for i in 0..=chars.len() {
                            let prefix: String = chars[..i].iter().collect();
                            boundaries.push(x + self.text_width(&prefix, &text_style));
                        }
                        frag.text_runs.push(crate::rendering::TextRun { node: source.0, start: source.1, x, y: baseline - style.font_line.ascent, height: style.font_line.ascent + style.font_line.descent, boundaries });
                    }
                    let joinable = run.as_ref().is_some_and(|(_, rx, rw, rs, rh)| Rc::ptr_eq(rs, style) && rh == href && (rx + rw - x).abs() < 0.5);
                    if joinable {
                        if let Some((t, _, w, _, _)) = run.as_mut() {
                            t.push_str(text);
                            *w += width;
                        }
                    } else {
                        flush(&mut run, frag);
                        run_opacity.set(opacity_in(owners));
                        run = Some((text.clone(), x, *width, Rc::clone(style), href.clone()));
                    }
                }
                Atom::Space { style, width, href, owners, owner, source, .. } => {
                    let baseline = baseline - style.rise;
                    if *owner != usize::MAX && style.visible && !style.no_pointer {
                        frag.regions.push((*owner, [x, baseline - style.font_line.ascent, *width, style.font_line.ascent + style.font_line.descent]));
                    }
                    if source.0 != usize::MAX {
                        frag.text_runs.push(crate::rendering::TextRun { node: source.0, start: source.1, x, y: baseline - style.font_line.ascent, height: style.font_line.ascent + style.font_line.descent, boundaries: vec![x, x + width] });
                    }
                    let joinable = run.as_ref().is_some_and(|(_, rx, rw, rs, rh)| Rc::ptr_eq(rs, style) && rh == href && (rx + rw - x).abs() < 0.5);
                    // A zero-width space is only a place a line may break: it adds no character.
                    if joinable {
                        if let Some((t, _, w, _, _)) = run.as_mut() {
                            if *width > 0.0 {
                                t.push(' ');
                            }
                            *w += width;
                        }
                    } else if style.underline && *width > 0.0 {
                        // Underlines run under the spaces between words too.
                        flush(&mut run, frag);
                        if !Rc::ptr_eq(style, &Rc::new(parent.clone())) {
                            run_opacity.set(opacity_in(owners));
                            run = Some((" ".into(), x, *width, Rc::clone(style), href.clone()));
                        }
                    }
                }
                Atom::Box { laid, href, style, owners } => {
                    flush(&mut run, frag);
                    let mut child = laid.frag.clone();
                    let opacity = opacity_in(owners) * child.fade.unwrap_or(1.0);
                    child.fade = (opacity < 1.0).then_some(opacity);
                    child.x += x + laid.margin[3];
                    let h = laid.frag.h + laid.margin[0] + laid.margin[2];
                    child.y += laid.margin[0] + match style.line_align {
                        LineAlign::Middle => baseline - parent.font_size * 0.3 - h / 2.0,
                        LineAlign::Top => 0.0,
                        LineAlign::Bottom => frag.h - h,
                        LineAlign::Baseline => baseline - laid.baseline.unwrap_or(h) - style.box_rise,
                    };
                    // An `<a>` box carries its own link (see `layout_box`); other boxes
                    // inside a link get one here.
                    if let Some(href) = href.as_ref().filter(|_| child.href.is_none()) {
                        frag.items.push(DisplayItem::Link { href: href.clone(), x: child.x, y: child.y, width: child.w, height: child.h });
                    }
                    frag.children.push(child);
                }
                Atom::Placed { frag: placed, under } => {
                    let mut placed = placed.clone();
                    if *under {
                        placed.y += frag.h;
                    } else {
                        placed.x += x;
                    }
                    frag.overlays.push(placed);
                }
                _ => flush(&mut run, frag),
            }
        }
        flush(&mut run, frag);
    }

    /// Flattens inline content into atoms.
    #[allow(clippy::too_many_arguments)]
    fn atoms(&self, node: &Node, parent: &Style, href: Option<&str>, owners: &[usize], out: &mut Vec<Atom>, boxes: &mut Vec<InlineBox>, width: f32, measure: bool, owner: usize) {
        match node.node_type() {
            NodeType::Text(text) => {
                let style = Rc::new(parent.clone());
                self.text_atoms(text, &style, href, owners, owner, node.id(), width <= 0.0, out);
            }
            NodeType::Element { .. } => {
                let style = self.style(node, parent);
                if style.display == Display::None {
                    return;
                }
                if style.display == Display::Contents {
                    for child in node.children() {
                        self.atoms(child, &style, href, owners, out, boxes, width, measure, node.id());
                    }
                    return;
                }
                if style.is_out_of_flow() {
                    // Without insets it stays where it would have been in the line.
                    if !measure {
                        let frag = Self::mark(node, (0.0, 0.0), [0.0; 2]);
                        out.push(Atom::Placed { frag, under: !style.display.is_inline_level() });
                    }
                    return;
                }
                let tag = tag(node);
                if tag == "br" {
                    out.push(Atom::Break { style: Rc::clone(&style) });
                    return;
                }
                let own_href = if tag == "a" { node.get_attribute("href") } else { None };
                let href = own_href.or(href);
                // Replaced elements are atomic even when `display: inline`.
                let replaced = is_replaced(&tag);
                if style.display != Display::Inline || style.float || replaced {
                    let mut laid = self.layout_box(node, &style, width, width, if measure { Sizing::measure() } else { Sizing::fill() }, true);
                    if !measure {
                        self.offset_relative(&mut laid.frag, &style, width);
                    }
                    // A clipping inline-block sits on its bottom edge, not on its text.
                    if style.display == Display::InlineBlock && style.overflow_hidden && !replaced {
                        laid.baseline = None;
                    }
                    out.push(Atom::Box { laid, href: href.map(str::to_string), owners: owners.to_vec(), style });
                    return;
                }
                let padding = resolve_edges(&style.padding, width);
                let margin = resolve_edges(&style.margin, width);
                let decorated = style.background.is_some() || style.border.iter().any(|b| *b > 0.0) || style.opacity < 1.0;
                let mut inner: Vec<usize> = owners.to_vec();
                let id = boxes.len();
                boxes.push(InlineBox { style: Rc::clone(&style), padding, margin_left: margin[3] });
                if decorated {
                    inner.push(id);
                }
                let left = margin[3] + style.border[3] + padding[3];
                if left > 0.0 {
                    out.push(Atom::Edge { width: left, owners: inner.clone(), id });
                }
                for child in node.children() {
                    self.atoms(child, &style, href, &inner, out, boxes, width, measure, node.id());
                }
                let right = margin[1] + style.border[1] + padding[1];
                if right > 0.0 {
                    out.push(Atom::Edge { width: right, owners: inner.clone(), id });
                }
            }
            _ => {}
        }
    }

    /// `min_content`: the text is measured for its min-content width (a zero-width line). Only then does
    /// `overflow-wrap: anywhere` make every character a break point; at a real width, a word is split
    /// only when it is wider than the line (`split_overlong`), as for `break-word`.
    fn text_atoms(&self, text: &str, style: &Rc<Style>, href: Option<&str>, owners: &[usize], owner: usize, node: usize, min_content: bool, out: &mut Vec<Atom>) {
        let text_style = style.text_style();
        let transformed;
        let text = match style.uppercase {
            Some(true) => {
                transformed = text.to_uppercase();
                &transformed
            }
            Some(false) => {
                transformed = text.to_lowercase();
                &transformed
            }
            None => text,
        };
        let space_width = self.text_width(" ", &text_style).max(style.font_size * 0.25);
        let href = href.map(str::to_string);
        // Places are characters in the node's text (text-transform changes the text, so they are
        // approximate then).
        let space = |width: f32, at: usize| Atom::Space { width, style: Rc::clone(style), href: href.clone(), owners: owners.to_vec(), owner, source: (node, at) };
        let piece = |text: String, glue: bool, at: usize| Atom::Word { width: self.text_width(&text, &text_style), text, style: Rc::clone(style), href: href.clone(), owners: owners.to_vec(), glue, owner, source: (node, at) };
        // A word's pieces between break opportunities (CJK, hyphens, overflow-wrap); a zero-width
        // space between two pieces is where a line may break.
        let word_pieces = |word: &str, at: usize, out: &mut Vec<Atom>| {
            let chars: Vec<char> = word.chars().collect();
            let anywhere = min_content && style.overflow_wrap == crate::rendering::linebreak::OverflowWrap::Anywhere;
            let mut from = 0usize;
            for i in 1..=chars.len() {
                if i < chars.len() && !crate::rendering::linebreak::may_break_at(&chars, i, style.word_break, anywhere) {
                    continue;
                }
                out.push(piece(chars[from..i].iter().collect(), false, at + from));
                if i < chars.len() {
                    out.push(space(0.0, at + i));
                }
                from = i;
            }
        };
        let normalized;
        let text = if style.line_breaks && text.contains('\r') {
            normalized = text.replace("\r\n", "\n");
            &normalized
        } else {
            text
        };
        let mut at = 0;
        let mut lines = if style.line_breaks { text.split('\n').collect::<Vec<_>>() } else { vec![text] }.into_iter().peekable();
        while let Some(line) = lines.next() {
            let length = line.chars().count();
            if style.pre && style.nowrap {
                if !line.is_empty() {
                    out.push(piece(line.replace('\t', "        "), true, at));
                }
            } else if style.pre {
                self.kept_spaces(line, at, &piece, &space, &word_pieces, space_width, out);
            } else {
                let char_at = |slice: &str| at + line[..(slice.as_ptr() as usize).saturating_sub(line.as_ptr() as usize)].chars().count();
                if line.starts_with(char::is_whitespace) {
                    out.push(space(space_width, at));
                }
                let mut first = true;
                for word in line.split_whitespace() {
                    let start = char_at(word);
                    if !std::mem::take(&mut first) {
                        out.push(space(space_width, start.saturating_sub(1)));
                    }
                    if style.nowrap {
                        out.push(piece(word.to_string(), true, start));
                    } else {
                        word_pieces(word, start, out);
                    }
                }
                if !first && line.ends_with(char::is_whitespace) {
                    out.push(space(space_width, at + length));
                }
            }
            if lines.peek().is_some() {
                out.push(Atom::Break { style: Rc::clone(style) });
            }
            at += length + 1;
        }
    }

    /// A line of `pre-wrap` text: it may break after its spaces, and shows every one of them.
    #[allow(clippy::too_many_arguments)]
    fn kept_spaces(&self, line: &str, at: usize, piece: &dyn Fn(String, bool, usize) -> Atom, space: &dyn Fn(f32, usize) -> Atom, word_pieces: &dyn Fn(&str, usize, &mut Vec<Atom>), space_width: f32, out: &mut Vec<Atom>) {
        let blank = |c: char| c == ' ' || c == '\t';
        let mut rest = line;
        let mut at = at;
        while !rest.is_empty() {
            let end = rest.find(blank).unwrap_or(rest.len());
            if end > 0 {
                word_pieces(&rest[..end], at, out);
                at += rest[..end].chars().count();
                rest = &rest[end..];
            }
            let spaces = rest.find(|c| !blank(c)).unwrap_or(rest.len());
            if spaces == 0 {
                continue;
            }
            // The last space between two words goes when the line breaks there; the others, and
            // those at an end of the line, are shown like a word.
            let between = end > 0 && spaces < rest.len() && rest[..spaces].ends_with(' ');
            let shown = if between { &rest[..spaces - 1] } else { &rest[..spaces] };
            if !shown.is_empty() {
                out.push(piece(shown.replace('\t', "        "), false, at));
            }
            out.push(space(if between { space_width } else { 0.0 }, at + shown.len()));
            at += spaces;
            rest = &rest[spaces..];
        }
    }

    /// Flex container children. Returns content height, extent, baseline.
    #[allow(clippy::too_many_arguments)]
    fn layout_flex(&self, node: &Node, style: &Style, width: f32, height: Option<f32>, measure: bool, frag: &mut Frag, x: f32, y: f32) -> (f32, f32, Option<f32>) {
        let mut items: Vec<(&Node, Rc<Style>)> = Vec::new();
        let mut absolutes = Vec::new();
        for (child, above) in self.inside(node, style) {
            match child.node_type() {
                NodeType::Text(t) if !t.trim().is_empty() => items.push((child, Rc::new(style_for_text(above.as_deref().unwrap_or(style))))),
                NodeType::Element { .. } => {
                    let s = self.style(child, style);
                    if s.display == Display::None {
                        continue;
                    }
                    if s.is_out_of_flow() {
                        absolutes.push((child, s));
                        continue;
                    }
                    items.push((child, s));
                }
                _ => {}
            }
        }
        items.sort_by_key(|(_, s)| s.order);
        if style.reverse {
            items.reverse();
        }
        let result = if style.column {
            self.flex_column(&items, style, width, height, measure, frag, x, y)
        } else {
            self.flex_row(&items, style, width, height, measure, frag, x, y)
        };
        if !measure {
            for (child, s) in absolutes {
                // It is placed as if it were the only item.
                let along = match style.justify {
                    Justify::Center | Justify::SpaceAround | Justify::SpaceEvenly => 0.5,
                    Justify::End => 1.0,
                    _ => 0.0,
                };
                let along = if style.reverse && along != 0.5 { 1.0 - along } else { along };
                let across = match s.align_self.unwrap_or(style.align_items) {
                    Items::Center => 0.5,
                    Items::End => 1.0,
                    _ => 0.0,
                };
                let lean = if style.column { [across, along] } else { [along, across] };
                let room = (width, height.unwrap_or(result.0));
                let at = (x + room.0 * lean[0], y + room.1 * lean[1]);
                frag.overlays.push(Self::mark(child, at, lean));
            }
        }
        result
    }

    /// Grid container children: tracks sized from the template and the
    /// items, items auto-placed row by row. Returns content height, extent,
    /// baseline.
    #[allow(clippy::too_many_arguments)]
    fn layout_grid(&self, node: &Node, style: &Style, width: f32, height: Option<f32>, measure: bool, frag: &mut Frag, x: f32, y: f32) -> (f32, f32, Option<f32>) {
        let mut items: Vec<(&Node, Rc<Style>)> = Vec::new();
        let mut absolutes = Vec::new();
        for (child, above) in self.inside(node, style) {
            match child.node_type() {
                NodeType::Text(t) if !t.trim().is_empty() => items.push((child, Rc::new(style_for_text(above.as_deref().unwrap_or(style))))),
                NodeType::Element { .. } => {
                    let s = self.style(child, style);
                    if s.display == Display::None {
                        continue;
                    }
                    if s.is_out_of_flow() {
                        absolutes.push((child, s));
                        continue;
                    }
                    items.push((child, s));
                }
                _ => {}
            }
        }
        items.sort_by_key(|(_, s)| s.order);
        let (col_gap, row_gap) = (style.column_gap, style.row_gap);
        let room = (width < UNBOUNDED).then_some(width);
        let floor = definite(style.min_height, self.cb_height.get()).unwrap_or(0.0);

        // The lines, and each item's place between them.
        let columns = grid::Explicit::of(&style.grid_columns, room.filter(|_| !measure), col_gap);
        let rows = grid::Explicit::of(&style.grid_rows, height, row_gap);
        let areas = style.named_areas();
        let across: Vec<_> = areas.iter().map(|(name, _, columns)| (*name, columns.clone())).collect();
        let down: Vec<_> = areas.iter().map(|(name, rows, _)| (*name, rows.clone())).collect();
        let column_lines = grid::Lines::new(&columns, style.grid_areas.iter().map(Vec::len).max().unwrap_or(0), &across);
        let row_lines = grid::Lines::new(&rows, style.grid_areas.len(), &down);
        let auto = &style.grid_auto;
        let wanted: Vec<_> = items.iter().map(|(_, s)| {
            let (column, row) = (column_lines.place(&s.grid_column), row_lines.place(&s.grid_row));
            if auto.by_column { (row, column) } else { (column, row) }
        }).collect();
        let explicit = if auto.by_column { (row_lines.count, column_lines.count) } else { (column_lines.count, row_lines.count) };
        let mut placed = grid::place(&wanted, explicit, auto.dense);
        if auto.by_column {
            placed.before = (placed.before.1, placed.before.0);
            placed.count = (placed.count.1, placed.count.0);
            placed.spots.iter_mut().for_each(|spot| std::mem::swap(&mut spot.along, &mut spot.across));
        }
        let column_spans: Vec<_> = placed.spots.iter().map(|spot| spot.along.clone()).collect();
        let row_spans: Vec<_> = placed.spots.iter().map(|spot| spot.across.clone()).collect();
        let collapsed = |explicit: &grid::Explicit, before: usize, count: usize, spans: &[std::ops::Range<usize>]| -> Vec<bool> {
            (0..count).map(|i| i.checked_sub(before).is_some_and(|own| explicit.fitted.contains(&own)) && !spans.iter().any(|span| span.contains(&i))).collect()
        };

        // Columns by what the items want, then the items at those widths.
        let column_tracks = grid::all_tracks(&columns.tracks, &auto.columns, placed.before.0, placed.count.0);
        let gone = collapsed(&columns, placed.before.0, placed.count.0, &column_spans);
        let axis = grid::Axis { tracks: &column_tracks, collapsed: &gone, gap: col_gap, room, floor: 0.0, measure, stretch: style.justify == Justify::Normal };
        let sizes = axis.sizes(&column_spans, &|i, want| {
            let (node, s) = &items[i];
            match want {
                grid::Want::Max => self.item_max_content(node, s, style),
                grid::Want::Least if s.width.is_auto() && (s.overflow_hidden || s.overflow_scroll || !s.min_width.is_auto()) => {
                    let (margin, padding) = (resolve_edges(&s.margin, 0.0), resolve_edges(&s.padding, 0.0));
                    let frame = padding[1] + padding[3] + s.border[1] + s.border[3];
                    let least = definite(s.min_width, room.unwrap_or(INFINITE)).unwrap_or(0.0);
                    margin[1] + margin[3] + if s.border_box { least.max(frame) } else { least + frame }
                }
                _ => self.item_min_content(node, s, style),
            }
        });
        let used = |sizes: &[f32], gone: &[bool], gap: f32| sizes.iter().sum::<f32>() + gap * gone.iter().filter(|gone| !**gone).count().saturating_sub(1) as f32;
        let extent = used(&sizes, &gone, col_gap);
        let column_x = track_starts(&sizes, &gone, col_gap, if measure { extent } else { room.unwrap_or(extent) }, style.justify);
        let mut laid: Vec<Laid> = Vec::with_capacity(items.len());
        for ((node, s), span) in items.iter().zip(&column_spans) {
            let cell = column_x[span.end - 1] + sizes[span.end - 1] - column_x[span.start];
            let margins = resolve_edges(&s.margin, cell);
            let frame = resolve_edges(&s.padding, cell)[1] + resolve_edges(&s.padding, cell)[3] + s.border[1] + s.border[3];
            let open = (cell - margins[1] - margins[3]).max(0.0);
            let align = s.justify_self.or(style.justify_items);
            let size = match definite(s.width, cell) {
                Some(w) => Some(if s.border_box { w } else { w + frame }),
                None if align.is_none() && keeps_its_size(&tag(node)) => None,
                None => Some(self.content_width(node, s, 0, margins[1] + margins[3], cell).unwrap_or_else(|| {
                    if matches!(align, None | Some(Items::Stretch)) && !s.margin[1].is_auto() && !s.margin[3].is_auto() {
                        open
                    } else {
                        let edges = margins[1] + margins[3];
                        (self.item_max_content(node, s, style) - edges).min(open).max(self.item_min_content(node, s, style) - edges)
                    }
                })),
            };
            laid.push(self.flex_item(node, s, style, cell, Sizing { width: size, height: None, measure }));
        }
        let row_tracks = grid::all_tracks(&rows.tracks, &auto.rows, placed.before.1, placed.count.1);
        let rows_gone = collapsed(&rows, placed.before.1, placed.count.1, &row_spans);
        let axis = grid::Axis { tracks: &row_tracks, collapsed: &rows_gone, gap: row_gap, room: height, floor, measure: false, stretch: style.align_content == Justify::Normal && !measure };
        let heights = axis.sizes(&row_spans, &|i, want| {
            let (l, s) = (&laid[i], &items[i].1);
            let margins = l.margin[0] + l.margin[2];
            if want == grid::Want::Least && s.height.is_auto() && (s.overflow_hidden || s.overflow_scroll || !s.min_height.is_auto()) {
                margins + definite(s.min_height, INFINITE).unwrap_or(0.0)
            } else {
                margins + l.frag.h
            }
        });
        let content_h = used(&heights, &rows_gone, row_gap);
        let row_y = track_starts(&heights, &rows_gone, row_gap, height.unwrap_or(content_h.max(floor)), style.align_content);

        let mut baseline = None;
        for (((node, s), mut l), spot) in items.iter().zip(laid).zip(&placed.spots) {
            let area_h = row_y[spot.across.end - 1] + heights[spot.across.end - 1] - row_y[spot.across.start];
            let cell = column_x[spot.along.end - 1] + sizes[spot.along.end - 1] - column_x[spot.along.start];
            let align = s.align_self.unwrap_or(style.align_items);
            let auto_down = s.margin[0].is_auto() || s.margin[2].is_auto();
            if align == Items::Stretch && !measure && s.height.is_auto() && !s.content_height && !auto_down && s.aspect_ratio.is_none() && !keeps_its_size(&tag(node)) {
                let limit = definite(s.max_height, height.unwrap_or(INFINITE)).unwrap_or(f32::INFINITY);
                let least = definite(s.min_height, height.unwrap_or(INFINITE)).unwrap_or(0.0);
                let stretched = (area_h - l.margin[0] - l.margin[2]).min(limit).max(least).max(0.0);
                l = self.resized(node, s, style, l.frag.w, l, stretched);
            }
            let place = |align: Items, free: f32, before: bool, after: bool| match (before, after, align) {
                (true, true, _) => free.max(0.0) / 2.0,
                (true, false, _) => free.max(0.0),
                (false, true, _) => 0.0,
                (_, _, Items::Center) => free / 2.0,
                (_, _, Items::End) => free,
                _ => 0.0,
            };
            let dy = place(align, area_h - l.frag.h - l.margin[0] - l.margin[2], s.margin[0].is_auto(), s.margin[2].is_auto());
            let justify = s.justify_self.or(style.justify_items).unwrap_or(Items::Start);
            let dx = if measure { 0.0 } else { place(justify, cell - l.frag.w - l.margin[1] - l.margin[3], s.margin[3].is_auto(), s.margin[1].is_auto()) };
            l.frag.x = x + column_x[spot.along.start] + dx + l.margin[3];
            l.frag.y = y + row_y[spot.across.start] + dy + l.margin[0];
            self.offset_relative(&mut l.frag, s, width);
            if baseline.is_none() && spot.across.start == 0 {
                baseline = l.baseline.map(|b| b + row_y[0] + dy);
            }
            frag.children.push(l.frag);
        }
        if !measure {
            for (child, s) in absolutes {
                let across = match s.align_self.unwrap_or(style.align_items) {
                    Items::Center => 0.5,
                    Items::End => 1.0,
                    _ => 0.0,
                };
                let room = (width, height.unwrap_or(content_h));
                frag.overlays.push(Self::mark(child, (x, y + room.1 * across), [0.0, across]));
            }
        }
        (height.unwrap_or(content_h).max(if height.is_some() { 0.0 } else { content_h }), extent, baseline)
    }


    /// Lays out a flex item (an element, or text as an anonymous block).
    fn flex_item(&self, node: &Node, style: &Style, parent: &Style, cb: f32, sizing: Sizing) -> Laid {
        if let NodeType::Text(_) = node.node_type() {
            let (lines, h, used, baseline) = self.layout_inline(&[(node, None)], parent, sizing.width.unwrap_or(cb), sizing.measure, None, usize::MAX);
            let mut frag = Frag { w: sizing.width.unwrap_or(used), h, children: lines.into(), ..Frag::default() };
            if sizing.measure {
                frag.w = used;
            }
            return Laid { frag, margin: [0.0; 4], auto_margin: [false; 4], baseline };
        }
        let avail = sizing.width.map(|w| w + resolve_edges(&style.margin, cb)[1] + resolve_edges(&style.margin, cb)[3]).unwrap_or(cb);
        if sizing.measure || !self.follows_height(node, style) {
            return self.layout_box(node, style, cb, avail, sizing, true);
        }
        let bits = |v: Option<f32>| v.unwrap_or(f32::NAN).to_bits();
        // Percentage heights in it depend on the container's.
        let key = (node.id(), [bits(sizing.width), bits(sizing.height), cb.to_bits(), self.cb_height.get().to_bits()]);
        if let Some(laid) = self.items.borrow().get(&key) {
            return laid.clone();
        }
        let laid = self.layout_box(node, style, cb, avail, sizing, true);
        self.items.borrow_mut().insert(key, laid.clone());
        laid
    }

    /// Whether the content of a flex item is placed by the item's height.
    fn follows_height(&self, node: &Node, style: &Style) -> bool {
        matches!(node.node_type(), NodeType::Element { .. })
            && (style.display.is_flex()
                || style.display.is_grid()
                || style.overflow_hidden
                || style.position != Position::Static
                || style.clip_shape.is_some()
                || matches!(tag(node).as_str(), "button" | "input" | "select" | "textarea")
                || self.inside(node, style).into_iter().any(|(child, _)| {
                    matches!(child.node_type(), NodeType::Element { .. })
                        && self.style(child, style).height.has_percent()
                }))
    }

    /// A flex item laid out already, now `height` high (border box).
    fn resized(&self, node: &Node, style: &Style, parent: &Style, cb: f32, mut laid: Laid, height: f32) -> Laid {
        if (laid.frag.h - height).abs() < 0.01 {
            return laid;
        }
        if self.follows_height(node, style) {
            return self.flex_item(node, style, parent, cb, Sizing { width: Some(laid.frag.w), height: Some(height), measure: false });
        }
        laid.frag.h = height;
        laid.frag.decoration.clear();
        self.decorate(&mut laid.frag, style);
        laid
    }

    fn item_max_content(&self, node: &Node, style: &Style, parent: &Style) -> f32 {
        match node.node_type() {
            NodeType::Text(_) => self.flex_item(node, style, parent, INFINITE, Sizing::measure()).frag.w,
            _ => self.max_content(node, style),
        }
    }

    fn item_min_content(&self, node: &Node, style: &Style, parent: &Style) -> f32 {
        match node.node_type() {
            NodeType::Text(_) => self.flex_item(node, style, parent, 0.0, Sizing::measure()).frag.w,
            _ => self.min_content(node, style),
        }
    }

    /// The least width of a flex item's content, whatever width the item is given. A replaced
    /// element is its own content.
    fn item_floor(&self, node: &Node, style: &Style, parent: &Style) -> f32 {
        if style.width.is_auto() || is_replaced(&tag(node)) {
            return self.item_min_content(node, style, parent);
        }
        if let Some(w) = self.content_floor.borrow().get(&node.id()) {
            return *w;
        }
        let free = Style { width: Len::Auto, ..style.clone() };
        let laid = self.layout_box(node, &free, INFINITE, 0.0, Sizing::measure(), false);
        let w = laid.frag.w + laid.margin[1] + laid.margin[3];
        self.content_floor.borrow_mut().insert(node.id(), w);
        w
    }

    #[allow(clippy::too_many_arguments)]
    fn flex_row(&self, items: &[(&Node, Rc<Style>)], style: &Style, width: f32, height: Option<f32>, measure: bool, frag: &mut Frag, x: f32, y: f32) -> (f32, f32, Option<f32>) {
        let gap = style.column_gap;
        struct Item {
            base: f32,
            min: f32,
            max: f32,
            grow: f32,
            shrink: f32,
            margins: [f32; 4],
            auto: [bool; 4],
        }
        let mut sized: Vec<Item> = Vec::new();
        for (node, s) in items {
            let margins = resolve_edges(&s.margin, width);
            let auto = [s.margin[0].is_auto(), s.margin[1].is_auto(), s.margin[2].is_auto(), s.margin[3].is_auto()];
            let frame_w = resolve_edges(&s.padding, width)[1] + resolve_edges(&s.padding, width)[3] + s.border[1] + s.border[3];
            let to_border = |w: f32| if s.border_box { w } else { w + frame_w };
            let max = self.item_max_content(node, s, style) - margins[1] - margins[3];
            let basis = definite(s.basis, width).map(to_border);
            let base = if let (true, Some(basis)) = (measure, basis) {
                // In intrinsic sizing an item wants its content's width. The basis only limits
                // an item that cannot grow, or cannot shrink, away from it.
                let most = if s.grow > 0.0 { max } else { max.min(basis) };
                if s.shrink > 0.0 { most } else { most.max(basis) }
            } else {
                basis
                    .or_else(|| definite(s.width, width).map(to_border))
                    .or_else(|| self.content_width(node, s, 0, margins[1] + margins[3], width))
                    .unwrap_or(max)
            };
            let max_w = definite(s.max_width, width).map(to_border).unwrap_or(f32::INFINITY);
            let min = if let Some(min) = definite(s.min_width, width) {
                to_border(min)
            } else if let Some(min) = self.content_width(node, s, 1, margins[1] + margins[3], width) {
                min
            } else if s.overflow_hidden {
                0.0
            } else {
                // An item gets no narrower than its content, or than its width when that is less.
                let content = self.item_floor(node, s, style) - margins[1] - margins[3];
                definite(s.width, width).map_or(content, |w| content.min(to_border(w))).min(max_w)
            };
            let base = base.min(max_w);
            sized.push(Item { base: base.max(min), min, max: max_w.max(min), grow: s.grow, shrink: s.shrink, margins, auto });
        }
        // Lines.
        let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
        let mut start = 0;
        let mut used = 0.0f32;
        for (i, item) in sized.iter().enumerate() {
            let outer = item.base + item.margins[1] + item.margins[3];
            let with_gap = if i > start { gap } else { 0.0 };
            if style.wrap && i > start && used + with_gap + outer > width {
                lines.push(start..i);
                start = i;
                used = outer;
            } else {
                used += with_gap + outer;
            }
        }
        if start < sized.len() {
            lines.push(start..sized.len());
        }
        let mut cursor_y = 0.0f32;
        let mut extent = 0.0f32;
        let mut baseline = None;
        let line_count = lines.len();
        for (line_index, range) in lines.into_iter().enumerate() {
            let line_items = &sized[range.clone()];
            let gaps = gap * (line_items.len().saturating_sub(1)) as f32;
            let outer_sum: f32 = line_items.iter().map(|i| i.base + i.margins[1] + i.margins[3]).sum();
            extent = extent.max(outer_sum + gaps);
            let mut sizes: Vec<f32> = line_items.iter().map(|i| i.base).collect();
            let mut free = if measure || width >= UNBOUNDED { 0.0 } else { width - outer_sum - gaps };
            if free > 0.0 {
                // Grow; an item that reaches its max-width is frozen there and
                // the rest share what it could not take.
                let mut frozen: Vec<bool> = line_items.iter().map(|i| i.grow <= 0.0).collect();
                for _ in 0..line_items.len() {
                    let total: f32 = line_items.iter().zip(&frozen).filter(|(_, f)| !**f).map(|(i, _)| i.grow).sum();
                    if total <= 0.0 || free <= 0.0 {
                        break;
                    }
                    let share = free * total.min(1.0);
                    let mut clamped = false;
                    for ((size, item), f) in sizes.iter_mut().zip(line_items).zip(frozen.iter_mut()) {
                        if *f {
                            continue;
                        }
                        let wanted = *size + share * item.grow / total;
                        if wanted > item.max {
                            *size = item.max;
                            *f = true;
                            clamped = true;
                        } else {
                            *size = wanted;
                        }
                    }
                    let outer: f32 = sizes.iter().zip(line_items).map(|(s, i)| s + i.margins[1] + i.margins[3]).sum();
                    free = width - outer - gaps;
                    if !clamped {
                        // Grow factors under 1 leave part of the space free.
                        break;
                    }
                    // Undo the unclamped items' growth; redistribute next round.
                    for ((size, item), f) in sizes.iter_mut().zip(line_items).zip(&frozen) {
                        if !*f {
                            *size = item.base;
                        }
                    }
                    let outer: f32 = sizes.iter().zip(line_items).map(|(s, i)| s + i.margins[1] + i.margins[3]).sum();
                    free = width - outer - gaps;
                }
                free = free.max(0.0);
            } else if free < 0.0 {
                // Shrink; what an item at its min-width cannot give up, the others do.
                let mut frozen = vec![false; line_items.len()];
                let mut overflow = -free;
                loop {
                    let total: f32 = line_items.iter().zip(&frozen).filter(|(_, f)| !**f).map(|(i, _)| i.shrink * i.base).sum();
                    if total <= 0.0 {
                        break;
                    }
                    let mut stopped = None;
                    for ((size, item), f) in sizes.iter_mut().zip(line_items).zip(frozen.iter_mut()).filter(|(_, f)| !**f) {
                        *size = item.base - overflow * item.shrink * item.base / total;
                        if *size < item.min {
                            *size = item.min;
                            *stopped.get_or_insert(0.0) += item.base - item.min;
                            *f = true;
                        }
                    }
                    let Some(stopped) = stopped else { break };
                    overflow -= stopped;
                }
                free = 0.0;
            }
            // Lay out at the final widths.
            let mut laid: Vec<Laid> = Vec::new();
            for (k, size) in sizes.iter().enumerate() {
                let (node, s) = &items[range.start + k];
                let sizing = if measure { Sizing { width: Some(*size), height: None, measure: true } } else { Sizing::width(*size) };
                laid.push(self.flex_item(node, s, style, width, sizing));
            }
            let mut cross = laid.iter().map(|l| l.frag.h + l.margin[0] + l.margin[2]).fold(0.0f32, f32::max);
            if line_count == 1 {
                // A single line fills the container's definite height, or its min-height.
                let pad = resolve_edges(&style.padding, width);
                let frame_v = pad[0] + pad[2] + style.border[0] + style.border[2];
                let min_h = definite(style.min_height, 0.0)
                    .map(|h| if style.border_box { (h - frame_v).max(0.0) } else { h })
                    .filter(|h| *h > 0.0);
                if let Some(h) = height.or(min_h) {
                    cross = cross.max(h);
                }
            }
            // Main axis: auto margins take free space first.
            let autos: usize = line_items.iter().map(|i| usize::from(i.auto[1]) + usize::from(i.auto[3])).sum();
            // Items too wide for the line hang out of both sides, or of its start.
            let over = if measure || width >= UNBOUNDED {
                0.0
            } else {
                (width - gaps - laid.iter().map(|l| l.frag.w + l.margin[1] + l.margin[3]).sum::<f32>()).min(0.0)
            };
            let (mut lead, between) = if autos > 0 {
                (0.0, 0.0)
            } else if free <= 0.0 {
                match style.justify {
                    Justify::Center => (over / 2.0, 0.0),
                    Justify::End if !style.reverse => (over, 0.0),
                    _ => (0.0, 0.0),
                }
            } else {
                let n = laid.len() as f32;
                // `row-reverse` starts at the right.
                let justify = match style.justify {
                    Justify::Start | Justify::Normal if style.reverse => Justify::End,
                    Justify::End if style.reverse => Justify::Start,
                    other => other,
                };
                match justify {
                    Justify::Start | Justify::Normal => (0.0, 0.0),
                    Justify::End => (free, 0.0),
                    Justify::Center => (free / 2.0, 0.0),
                    Justify::SpaceBetween if n > 1.0 => (0.0, free / (n - 1.0)),
                    Justify::SpaceBetween => (0.0, 0.0),
                    Justify::SpaceAround => (free / n / 2.0, free / n),
                    Justify::SpaceEvenly => (free / (n + 1.0), free / (n + 1.0)),
                }
            };
            let per_auto = if autos > 0 && free > 0.0 { free / autos as f32 } else { 0.0 };
            let mut cursor = 0.0f32;
            let first_line_baseline = laid.iter().filter_map(|l| l.baseline).fold(None, |a: Option<f32>, b| Some(a.map_or(b, |a| a.max(b))));
            for (k, mut l) in laid.into_iter().enumerate() {
                let item = &line_items[k];
                let (node, s) = &items[range.start + k];
                if item.auto[3] {
                    cursor += per_auto;
                }
                cursor += lead;
                lead = 0.0;
                let item_x = cursor + l.margin[3];
                let outer_h = l.frag.h + l.margin[0] + l.margin[2];
                let align = s.align_self.unwrap_or(style.align_items);
                let item_y = match align {
                    Items::Center => (cross - outer_h) / 2.0,
                    Items::End => cross - outer_h,
                    Items::Baseline => first_line_baseline.zip(l.baseline).map(|(m, b)| m - b).unwrap_or(0.0),
                    Items::Stretch => {
                        if !measure && s.height.is_auto() && !(item.auto[0] || item.auto[2]) {
                            let stretched = cross - l.margin[0] - l.margin[2];
                            if stretched > l.frag.h {
                                l = self.resized(node, s, style, width, l, stretched);
                            }
                        }
                        0.0
                    }
                    Items::Start => 0.0,
                } + l.margin[0];
                let item_y = if item.auto[0] && item.auto[2] { (cross - outer_h) / 2.0 + l.margin[0] } else { item_y };
                l.frag.x = x + item_x;
                l.frag.y = y + cursor_y + item_y;
                self.offset_relative(&mut l.frag, s, width);
                if baseline.is_none() && line_index == 0 {
                    baseline = l.baseline.map(|b| b - l.margin[0] + item_y + cursor_y);
                }
                cursor = item_x + l.frag.w + l.margin[1] + gap + between;
                if item.auto[1] {
                    cursor += per_auto;
                }
                frag.children.push(l.frag);
            }
            cursor_y += cross + if line_index + 1 < line_count { style.row_gap } else { 0.0 };
        }
        (height.unwrap_or(cursor_y).max(if height.is_some() { 0.0 } else { cursor_y }), extent, baseline)
    }

    #[allow(clippy::too_many_arguments)]
    fn flex_column(&self, items: &[(&Node, Rc<Style>)], style: &Style, width: f32, height: Option<f32>, measure: bool, frag: &mut Frag, x: f32, y: f32) -> (f32, f32, Option<f32>) {
        let gap = style.row_gap;
        let mut laid: Vec<Laid> = Vec::new();
        let mut extent = 0.0f32;
        for (node, s) in items {
            let align = s.align_self.unwrap_or(style.align_items);
            let margins = resolve_edges(&s.margin, width);
            let stretch = align == Items::Stretch && s.width.is_auto() && s.content_widths[0].is_none() && !(s.margin[1].is_auto() || s.margin[3].is_auto());
            let sizing = if measure {
                Sizing::measure()
            } else if stretch {
                Sizing::width((width - margins[1] - margins[3]).max(0.0))
            } else if s.width.is_auto() && s.content_widths[0].is_none() {
                let max = self.item_max_content(node, s, style) - margins[1] - margins[3];
                Sizing::width(max.min(width - margins[1] - margins[3]).max(0.0))
            } else {
                Sizing::fill()
            };
            let l = self.flex_item(node, s, style, width, sizing);
            extent = extent.max(l.frag.w + l.margin[1] + l.margin[3]);
            laid.push(l);
        }
        let gaps = gap * laid.len().saturating_sub(1) as f32;
        // In a container of definite height the items flex from their bases.
        let mut flexed = false;
        if let Some(height) = height.filter(|_| !measure) {
            let targets = self.column_heights(items, &laid, width, height - gaps);
            flexed = items.iter().any(|(_, s)| s.grow > 0.0);
            laid = laid.into_iter().zip(targets).zip(items).map(|((l, target), (node, s))| self.resized(node, s, style, width, l, target)).collect();
        }
        let total: f32 = laid.iter().map(|l| l.frag.h + l.margin[0] + l.margin[2]).sum::<f32>() + gaps;
        // Free space is measured against the container's used height: its
        // definite height, or else its px min-height.
        let main = height.or_else(|| definite(style.min_height, 0.0).filter(|m| *m > 0.0));
        let over = main.map(|h| h - total).unwrap_or(0.0);
        let mut free = over.max(0.0);
        let grow: f32 = items.iter().map(|(_, s)| s.grow).sum();
        let mut grown = vec![0.0f32; laid.len()];
        if free > 0.0 && grow > 0.0 && !measure && !flexed {
            for (k, (_, s)) in items.iter().enumerate() {
                grown[k] = free * s.grow / grow.max(1.0);
            }
            free = 0.0;
        }
        let n = laid.len() as f32;
        let (mut cursor, between) = match style.justify {
            Justify::End => (if height.is_some() { over } else { free }, 0.0),
            Justify::Center => (if height.is_some() { over } else { free } / 2.0, 0.0),
            Justify::SpaceBetween if n > 1.0 => (0.0, free / (n - 1.0)),
            Justify::SpaceAround if n > 0.0 => (free / n / 2.0, free / n),
            Justify::SpaceEvenly => (free / (n + 1.0), free / (n + 1.0)),
            _ => (0.0, 0.0),
        };
        let mut baseline = None;
        for (k, mut l) in laid.into_iter().enumerate() {
            let (node, s) = &items[k];
            if grown[k] > 0.0 {
                let height = l.frag.h + grown[k];
                l = self.resized(node, s, style, width, l, height);
            }
            let align = s.align_self.unwrap_or(style.align_items);
            let outer_w = l.frag.w + l.margin[1] + l.margin[3];
            let room = if measure { 0.0 } else { (width - outer_w).max(0.0) };
            let offset = if s.margin[1].is_auto() && s.margin[3].is_auto() {
                room / 2.0
            } else if s.margin[3].is_auto() {
                room
            } else {
                match align {
                    Items::Center => room / 2.0,
                    Items::End => room,
                    _ => 0.0,
                }
            };
            cursor += l.margin[0];
            l.frag.x = x + l.margin[3] + offset;
            l.frag.y = y + cursor;
            self.offset_relative(&mut l.frag, s, width);
            if baseline.is_none() {
                baseline = l.baseline.map(|b| b - l.margin[0] + cursor);
            }
            cursor += l.frag.h + l.margin[2] + gap + between;
            frag.children.push(l.frag);
        }
        let used = (cursor - if n > 0.0 { gap + between } else { 0.0 }).max(0.0);
        (height.unwrap_or(used), extent, baseline)
    }

    /// The border-box heights of a column's items in `room` (the gaps taken off).
    fn column_heights(&self, items: &[(&Node, Rc<Style>)], laid: &[Laid], width: f32, room: f32) -> Vec<f32> {
        struct Item {
            base: f32,
            min: f32,
            max: f32,
            grow: f32,
            shrink: f32,
        }
        let sized: Vec<Item> = items
            .iter()
            .zip(laid)
            .map(|((node, s), l)| {
                if !matches!(node.node_type(), NodeType::Element { .. }) {
                    return Item { base: l.frag.h, min: l.frag.h, max: l.frag.h, grow: 0.0, shrink: 0.0 };
                }
                let padding = resolve_edges(&s.padding, width);
                let frame = padding[0] + padding[2] + s.border[0] + s.border[2];
                let to_border = |h: f32| if s.border_box { h.max(frame) } else { h + frame };
                let max = definite(s.max_height, room).map_or(f32::INFINITY, to_border);
                // No lower than its content, unless that can be scrolled or clipped.
                let min = match definite(s.min_height, room) {
                    Some(min) => to_border(min),
                    _ if s.overflow_hidden => frame,
                    _ => l.frag.h.min(max),
                };
                let base = definite(s.basis, room).map_or(l.frag.h, to_border);
                Item { base, min, max: max.max(min), grow: s.grow, shrink: s.shrink }
            })
            .collect();
        let margins: f32 = laid.iter().map(|l| l.margin[0] + l.margin[2]).sum();
        let room = room - margins;
        let clamped = |k: usize, h: f32| h.max(sized[k].min).min(sized[k].max);
        let mut sizes: Vec<f32> = (0..sized.len()).map(|k| clamped(k, sized[k].base)).collect();
        let growing = sizes.iter().sum::<f32>() < room;
        let factor = |item: &Item| if growing { item.grow } else { item.shrink * item.base };
        let mut frozen: Vec<bool> = sized.iter().zip(&sizes).map(|(i, size)| factor(i) <= 0.0 || if growing { i.base > *size } else { i.base < *size }).collect();
        for _ in 0..sized.len() {
            let total: f32 = sized.iter().zip(&frozen).filter(|(_, f)| !**f).map(|(i, _)| factor(i)).sum();
            if total <= 0.0 {
                break;
            }
            let taken: f32 = (0..sized.len()).map(|k| if frozen[k] { sizes[k] } else { sized[k].base }).sum();
            let share = (room - taken) * if growing { total.min(1.0) } else { 1.0 };
            let wanted: Vec<f32> = sized.iter().map(|i| i.base + share * factor(i) / total).collect();
            // The items their limits stop keep them, on the side that broke more of them.
            let broken: f32 = (0..sized.len()).filter(|k| !frozen[*k]).map(|k| clamped(k, wanted[k]) - wanted[k]).sum();
            let mut stopped = false;
            for k in 0..sized.len() {
                if frozen[k] {
                    continue;
                }
                sizes[k] = clamped(k, wanted[k]);
                let off = sizes[k] - wanted[k];
                if off != 0.0 && (broken == 0.0 || (off > 0.0) == (broken > 0.0)) {
                    frozen[k] = true;
                    stopped = true;
                }
            }
            if !stopped {
                break;
            }
        }
        sizes
    }

    /// Whether a block has cells or rows of a table and nothing else: they make up a table no element stands for.
    fn holds_only_cells(&self, node: &Node, style: &Style) -> bool {
        let mut found = false;
        for (child, _) in self.inside(node, style) {
            match child.node_type() {
                NodeType::Element { .. } => {
                    let own = self.style(child, style);
                    if own.display == Display::None {
                        continue;
                    }
                    if !matches!(own.display, Display::TableCell | Display::TableRow | Display::TableGroup) || own.float || own.is_out_of_flow() {
                        return false;
                    }
                    found = true;
                }
                NodeType::Text(text) if !text.trim().is_empty() => return false,
                _ => {}
            }
        }
        found
    }

    /// Rows of a table, cells sized by their content.
    #[allow(clippy::too_many_arguments)]
    fn layout_table(&self, node: &Node, style: &Style, width: f32, height: Option<f32>, measure: bool, frag: &mut Frag, x: f32, y: f32) -> (f32, f32, Option<f32>) {
        let spacing = if style.collapse { 0.0 } else { style.cell_spacing.unwrap_or(if node.is_element("table") { 2.0 } else { 0.0 }) };
        let mut rows: Vec<TableRow> = Vec::new();
        let mut captions: Vec<(&Node, Rc<Style>)> = Vec::new();
        // Widths the page gives columns (`<col>`, or the first row's cells in a fixed table).
        let mut given: Vec<Option<f32>> = Vec::new();
        for (child, _) in self.inside(node, style) {
            if !matches!(child.node_type(), NodeType::Element { .. }) {
                continue;
            }
            let s = self.style(child, style);
            if matches!(tag(child).as_str(), "col" | "colgroup") {
                let columns: Vec<&Node> = child.children().iter().filter(|c| c.is_element("col")).collect();
                for column in if columns.is_empty() { vec![child] } else { columns } {
                    let span = column.get_attribute("span").and_then(|v| v.parse().ok()).unwrap_or(1usize).clamp(1, 1000);
                    let width = definite(self.style(column, &s).width, width);
                    given.extend(std::iter::repeat_n(width, span));
                }
                continue;
            }
            if s.display == Display::TableCell {
                // Cells without a row share one of their own.
                match rows.last_mut() {
                    Some(row) if row.node.is_none() => row.cells.push(child),
                    _ => rows.push(TableRow { node: None, cells: vec![child], style: anonymous_row(style) }),
                }
                continue;
            }
            match s.display {
                Display::TableRow => rows.push(self.table_row(child, Rc::clone(&s))),
                Display::TableGroup => {
                    for (row, _) in self.inside(child, &s).into_iter().filter(|(row, _)| matches!(row.node_type(), NodeType::Element { .. })) {
                        let rs = self.style(row, &s);
                        if rs.display == Display::TableRow {
                            // A group's background shows behind its rows.
                            let behind = s.background.filter(|_| rs.background.is_none());
                            rows.push(self.table_row(row, if behind.is_some() { Rc::new(Style { background: behind, ..(*rs).clone() }) } else { rs }));
                        }
                    }
                }
                Display::None => {}
                _ if s.caption => captions.push((child, s)),
                _ if s.is_out_of_flow() => {}
                // Any other box is in a cell and a row of its own.
                _ => rows.push(TableRow { node: None, cells: vec![child], style: anonymous_row(style) }),
            }
        }
        let widest = |least: f32, (caption, cs): &(&Node, Rc<Style>)| least.max(self.min_content(caption, cs));
        let caption_w = captions.iter().fold(0.0f32, widest);
        if rows.iter().all(|row| row.node.is_none() && row.cells.iter().all(|cell| self.style(cell, &row.style).display != Display::TableCell)) {
            return self.layout_single_cell(node, style, &captions, caption_w, width, measure, frag, x, y);
        }
        let cells = self.table_cells(&rows, style);
        // Column widths from the cells' content: the cells of one column first, then the wider ones.
        let columns = cells.iter().map(|c| c.column + c.across).max().unwrap_or(0);
        given.resize(columns, None);
        let mut max_w = vec![0.0f32; columns];
        let mut min_w = vec![0.0f32; columns];
        let fixed_width = |cell: &TableCell| {
            let s = &cell.style;
            let padding = resolve_edges(&s.padding, width);
            definite(s.width, width).map(|w| if s.border_box { w } else { w + padding[1] + padding[3] + s.border[1] + s.border[3] })
        };
        let fixed_table = style.table_fixed && !style.width.is_auto() && !measure;
        if fixed_table {
            for cell in cells.iter().filter(|c| c.row == 0) {
                if let (Some(w), None) = (fixed_width(cell), given[cell.column]) {
                    let share = w / cell.across as f32;
                    given[cell.column..cell.column + cell.across].fill(Some(share));
                }
            }
        }
        let mut order: Vec<&TableCell> = if fixed_table { Vec::new() } else { cells.iter().collect() };
        order.sort_by_key(|c| c.across);
        // Columns a cell gives a width, for spare room to pass over.
        let mut sized: Vec<bool> = given.iter().map(Option::is_some).collect();
        for cell in order {
            let set = fixed_width(cell);
            if set.is_some() && cell.across == 1 {
                sized[cell.column] = true;
            }
            let least = self.min_content(cell.node, &cell.style);
            let min = set.map_or(least, |w| w.max(least));
            let max = set.map_or_else(|| self.max_content(cell.node, &cell.style), |w| w.max(least));
            let span = cell.column..cell.column + cell.across;
            let between = spacing * (cell.across as f32 - 1.0);
            for (wanted, columns) in [(max - between, &mut max_w[span.clone()]), (min - between, &mut min_w[span])] {
                let have: f32 = columns.iter().sum();
                if wanted > have {
                    let count = columns.len() as f32;
                    for w in columns.iter_mut() {
                        *w += (wanted - have) * if have > 0.0 { *w / have } else { 1.0 / count };
                    }
                }
            }
        }
        for (column, w) in given.iter().enumerate() {
            if let Some(w) = w {
                max_w[column] = w.max(min_w[column]);
                min_w[column] = max_w[column];
            }
        }
        let spacing_total = spacing * (columns as f32 + 1.0);
        let sum_max: f32 = max_w.iter().sum();
        let sum_min: f32 = min_w.iter().sum();
        // A column asking for a share of the table has it as wide as makes that share enough.
        let grown = if measure || !style.width.is_auto() {
            0.0
        } else {
            cells.iter().filter(|c| c.across == 1 && c.style.width.has_percent()).fold(0.0f32, |grown, c| {
                let share = definite(c.style.width, 1.0).unwrap_or(0.0);
                if share > 0.0 { grown.max(max_w[c.column] / share) } else { grown }
            })
        };
        let table_w = if measure || style.width.is_auto() { (sum_max.max(grown) + spacing_total).min(width).max(caption_w) } else { width };
        let room = (table_w - spacing_total).max(0.0);
        let widths: Vec<f32> = if fixed_table {
            let open = given.iter().filter(|w| w.is_none()).count();
            let share = (room - given.iter().flatten().sum::<f32>()).max(0.0) / open.max(1) as f32;
            given.iter().map(|w| w.unwrap_or(share)).collect()
        } else if sum_max <= room {
            if (style.width.is_auto() && grown <= sum_max) || columns == 0 {
                max_w
            } else {
                // Columns without a width of their own take the spare room.
                let free = |c: usize| !sized[c];
                let open: f32 = (0..columns).filter(|c| free(*c)).map(|c| max_w[c]).sum();
                let (total, open_only) = if open > 0.0 { (open, true) } else { (sum_max, false) };
                (0..columns)
                    .map(|c| {
                        let share = if total <= 0.0 { 1.0 / columns as f32 } else if open_only && !free(c) { 0.0 } else { max_w[c] / total };
                        max_w[c] + (room - sum_max) * share
                    })
                    .collect()
            }
        } else if sum_min >= room || sum_max <= sum_min {
            min_w
        } else {
            min_w.iter().zip(&max_w).map(|(lo, hi)| lo + (room - sum_min) * (hi - lo) / (sum_max - sum_min)).collect()
        };
        let table_w = table_w.max(widths.iter().sum::<f32>() + spacing_total);
        let mut cursor = self.layout_captions(&captions, false, table_w, measure, frag, x, y) + spacing;
        let mut lefts = Vec::with_capacity(columns);
        let mut left = spacing;
        for w in &widths {
            lefts.push(left);
            left += w + spacing;
        }
        // Each cell at its width, then the rows as high as their cells need.
        let mut laid: Vec<Laid> = Vec::with_capacity(cells.len());
        let mut heights: Vec<f32> = rows.iter().map(|row| definite(row.style.height, INFINITE).unwrap_or(0.0)).collect();
        for cell in &cells {
            let w = widths[cell.column..cell.column + cell.across].iter().sum::<f32>() + spacing * (cell.across as f32 - 1.0);
            let sizing = Sizing { width: Some(w), height: None, measure };
            laid.push(self.layout_box(cell.node, &cell.style, w, w, sizing, false));
        }
        for tall in [false, true] {
            for (cell, l) in cells.iter().zip(&laid).filter(|(c, _)| (c.down > 1) == tall) {
                let span = &mut heights[cell.row..cell.row + cell.down];
                let have = span.iter().sum::<f32>() + spacing * (cell.down as f32 - 1.0);
                if let Some(last) = span.last_mut() {
                    *last += (l.frag.h - have).max(0.0);
                }
            }
        }
        // A table taller than its rows shares the rest among the rows without a height.
        let used = cursor + heights.iter().map(|h| h + spacing).sum::<f32>();
        if let Some(rest) = height.map(|h| h - used).filter(|rest| *rest > 0.0 && !rows.is_empty() && !measure) {
            let mut open: Vec<usize> = (0..rows.len()).filter(|i| rows[*i].style.height.is_auto()).collect();
            if open.is_empty() {
                open = (0..rows.len()).collect();
            }
            let sum: f32 = open.iter().map(|i| heights[*i]).sum();
            let count = open.len() as f32;
            for i in open {
                heights[i] += rest * if sum > 0.0 { heights[i] / sum } else { 1.0 / count };
            }
        }
        let mut tops = Vec::with_capacity(rows.len());
        for (row, h) in rows.iter().zip(&heights) {
            tops.push(cursor);
            if let Some(node) = row.node {
                let rs = &row.style;
                let mut row_frag = Frag { element: Some(node.id()), node: (rs.visible && !rs.no_pointer).then(|| node.id()), x, y: y + cursor, w: table_w, h: *h, ..Frag::default() };
                self.decorate(&mut row_frag, rs);
                frag.children.push(row_frag);
            }
            cursor += h + spacing;
        }
        let mut baseline = None;
        let mut lowest = None;
        for (cell, mut l) in cells.iter().zip(laid) {
            let h = heights[cell.row..cell.row + cell.down].iter().sum::<f32>() + spacing * (cell.down as f32 - 1.0);
            if h > l.frag.h && !measure {
                if cell.style.vertical_middle {
                    let down = (h - l.frag.h) / 2.0;
                    shift_contents(&mut l.frag, down);
                }
                if let Some(clip) = &mut l.frag.clip {
                    clip[3] += h - l.frag.h;
                }
                l.frag.h = h;
                l.frag.decoration.clear();
                self.decorate(&mut l.frag, &cell.style);
            }
            // The table's baseline is its first row's: a cell on the baseline, else the lowest content edge.
            if cell.row == 0 {
                if cell.style.vertical_middle {
                    let edge = tops[0] + h - cell.style.border[2] - resolve_edges(&cell.style.padding, table_w)[2];
                    lowest = Some(lowest.map_or(edge, |b: f32| b.max(edge)));
                } else if baseline.is_none() {
                    baseline = l.baseline.map(|b| b + tops[0]);
                }
            }
            l.frag.x = x + lefts[cell.column];
            l.frag.y = y + tops[cell.row];
            frag.children.push(l.frag);
        }
        cursor += self.layout_captions(&captions, true, table_w, measure, frag, x, y + cursor);
        (cursor, table_w, baseline.or(lowest))
    }

    /// The captions above or below a table, under each other. Returns their height.
    #[allow(clippy::too_many_arguments)]
    fn layout_captions(&self, captions: &[(&Node, Rc<Style>)], below: bool, width: f32, measure: bool, frag: &mut Frag, x: f32, y: f32) -> f32 {
        let mut cursor = 0.0f32;
        for (caption, style) in captions.iter().filter(|(_, style)| style.caption_below == below) {
            let mut l = self.layout_box(caption, style, width, width, if measure { Sizing::measure() } else { Sizing::width(width) }, false);
            l.frag.x = x;
            l.frag.y = y + cursor + l.margin[0];
            cursor += l.frag.h + l.margin[0] + l.margin[2];
            frag.children.push(l.frag);
        }
        cursor
    }

    /// A table without rows or cells: its content is one cell.
    #[allow(clippy::too_many_arguments)]
    fn layout_single_cell(&self, node: &Node, style: &Style, captions: &[(&Node, Rc<Style>)], caption_w: f32, width: f32, measure: bool, frag: &mut Frag, x: f32, y: f32) -> (f32, f32, Option<f32>) {
        let flow = |width: f32, measure: bool, frag: &mut Frag| {
            let origin = self.origin.replace((0.0, 0.0));
            self.floats.borrow_mut().push(Vec::new());
            let (mut h, mut extent, baseline) = self.layout_flow(node, style, width, measure, frag, 0.0, 0.0);
            for float in self.floats.borrow_mut().pop().unwrap_or_default() {
                h = h.max(float.y + float.h);
                extent = extent.max(float.x + float.w);
            }
            self.origin.set(origin);
            (h, extent, baseline)
        };
        let mut cell = Frag::default();
        let (w, (h, _, baseline)) = if measure {
            let (h, extent, baseline) = flow(width, true, &mut cell);
            (extent.max(caption_w), (h, extent, baseline))
        } else {
            let w = if style.width.is_auto() {
                let wanted = |room: f32| flow(room, true, &mut Frag::default()).1;
                wanted(INFINITE).min(width).max(wanted(0.0)).max(caption_w)
            } else {
                width
            };
            (w, flow(w, false, &mut cell))
        };
        let above = self.layout_captions(captions, false, w, measure, frag, x, y);
        (cell.x, cell.y, cell.w, cell.h) = (x, y + above, w, h);
        frag.children.push(cell);
        let below = self.layout_captions(captions, true, w, measure, frag, x, y + above + h);
        (above + h + below, w, baseline.map(|b| b + above))
    }

    /// The shown cells of a table's rows at their places in its grid. In a collapsing table each
    /// cell keeps only the borders its neighbours above and before it do not already draw.
    fn table_cells<'n>(&self, rows: &[TableRow<'n>], table: &Style) -> Vec<TableCell<'n>> {
        let mut cells: Vec<TableCell> = Vec::new();
        // The rows each column is still taken for, by cells that reach down.
        let mut taken: Vec<usize> = Vec::new();
        for (row, TableRow { cells: row_cells, style: row_style, .. }) in rows.iter().enumerate() {
            let mut column = 0;
            for &child in row_cells {
                let style = self.style(child, row_style);
                if style.display == Display::None {
                    continue;
                }
                let span = |name: &str| child.get_attribute(name).and_then(|v| v.trim().parse::<usize>().ok());
                let across = span("colspan").unwrap_or(1).clamp(1, 1000);
                let left = rows.len() - row;
                let down = span("rowspan").map_or(1, |n| if n == 0 { left } else { n.min(left) });
                while taken.get(column).is_some_and(|rows| *rows > 0) {
                    column += 1;
                }
                if taken.len() < column + across {
                    taken.resize(column + across, 0);
                }
                taken[column..column + across].fill(down);
                cells.push(TableCell { node: child, style, row, column, across, down });
                column += across;
            }
            taken.iter_mut().for_each(|rows| *rows = rows.saturating_sub(1));
        }
        if table.collapse {
            let columns = cells.iter().map(|c| c.column + c.across).max().unwrap_or(0);
            let mut owner: HashMap<(usize, usize), usize> = HashMap::new();
            for (i, cell) in cells.iter().enumerate() {
                for row in cell.row..cell.row + cell.down {
                    for column in cell.column..cell.column + cell.across {
                        owner.insert((row, column), i);
                    }
                }
            }
            let own: Vec<([f32; 4], [Color; 4])> = cells.iter().map(|c| (c.style.border, c.style.border_color)).collect();
            for (i, cell) in cells.iter_mut().enumerate() {
                let (mut border, mut color) = own[i];
                // (side, the neighbour across it, that neighbour's side)
                let above = cell.row.checked_sub(1).and_then(|row| owner.get(&(row, cell.column)));
                let before = cell.column.checked_sub(1).and_then(|column| owner.get(&(cell.row, column)));
                for (side, neighbour, other) in [(0, above, 2), (3, before, 1)] {
                    if let Some(&n) = neighbour && own[n].0[other] > border[side] {
                        border[side] = own[n].0[other];
                        color[side] = own[n].1[other];
                    }
                }
                let last_column = cell.column + cell.across == columns;
                let last_row = cell.row + cell.down == rows.len();
                let edges = [cell.row == 0, last_column, last_row, cell.column == 0];
                for side in 0..4 {
                    let drawn_by_next = (side == 1 && !last_column) || (side == 2 && !last_row);
                    if drawn_by_next || (edges[side] && table.border[side] >= border[side]) {
                        border[side] = 0.0;
                    }
                }
                if border != cell.style.border || color != cell.style.border_color {
                    cell.style = Rc::new(Style { border, border_color: color, ..(*cell.style).clone() });
                }
            }
        }
        cells
    }

    fn table_row<'n>(&self, node: &'n Node, style: Rc<Style>) -> TableRow<'n> {
        let cells = self.inside(node, &style).into_iter().map(|(cell, _)| cell).filter(|c| matches!(c.node_type(), NodeType::Element { .. })).collect();
        TableRow { node: Some(node), cells, style }
    }

    /// A row outside a table: cells side by side.
    #[allow(clippy::too_many_arguments)]
    fn layout_row(&self, node: &Node, style: &Style, width: f32, measure: bool, frag: &mut Frag, x: f32, y: f32) -> (f32, f32, Option<f32>) {
        let mut cx = 0.0f32;
        let mut h = 0.0f32;
        for (child, _) in self.inside(node, style) {
            if !matches!(child.node_type(), NodeType::Element { .. }) {
                continue;
            }
            let s = self.style(child, style);
            if s.display == Display::None {
                continue;
            }
            let mut l = self.layout_box(child, &s, width, (width - cx).max(0.0), if measure { Sizing::measure() } else { Sizing::fill() }, true);
            l.frag.x = x + cx + l.margin[3];
            l.frag.y = y + l.margin[0];
            cx += l.frag.w + l.margin[1] + l.margin[3];
            h = h.max(l.frag.h + l.margin[0] + l.margin[2]);
            frag.children.push(l.frag);
        }
        (h, cx, None)
    }
}

/// A row of a table: a `<tr>` or the like, or cells the page gave no row.
struct TableRow<'n> {
    node: Option<&'n Node>,
    cells: Vec<&'n Node>,
    style: Rc<Style>,
}

/// The style of a row no element makes: the table's, for its cells to inherit from.
fn anonymous_row(table: &Style) -> Rc<Style> {
    Rc::new(Style { display: Display::TableRow, height: Len::Auto, ..table.clone() })
}

/// A table cell at its place in the grid.
struct TableCell<'n> {
    node: &'n Node,
    style: Rc<Style>,
    row: usize,
    column: usize,
    /// How many columns and rows it covers.
    across: usize,
    down: usize,
}

/// A replaced element, which fills no grid cell on its own.
fn keeps_its_size(tag: &str) -> bool {
    matches!(tag, "img" | "svg" | "video" | "canvas" | "iframe" | "embed" | "object")
}

/// Where each grid track starts, with the space left of `room` shared out as `justify` says.
fn track_starts(sizes: &[f32], gone: &[bool], gap: f32, room: f32, justify: Justify) -> Vec<f32> {
    let count = gone.iter().filter(|gone| !**gone).count();
    let free = room - sizes.iter().sum::<f32>() - gap * count.saturating_sub(1) as f32;
    let n = count as f32;
    let (mut at, between) = match justify {
        Justify::Center => (free / 2.0, 0.0),
        Justify::End => (free, 0.0),
        Justify::SpaceBetween if count > 1 => (0.0, free.max(0.0) / (n - 1.0)),
        Justify::SpaceAround if count > 0 => (free.max(0.0) / n / 2.0, free.max(0.0) / n),
        Justify::SpaceEvenly => (free.max(0.0) / (n + 1.0), free.max(0.0) / (n + 1.0)),
        _ => (0.0, 0.0),
    };
    sizes.iter().zip(gone).map(|(size, gone)| {
        let start = at;
        if !gone {
            at += size + gap + between;
        }
        start
    }).collect()
}

/// Two touching vertical margins as one: the larger, less any negative one.
fn join_margins(a: f32, b: f32) -> f32 {
    a.max(b).max(0.0) + a.min(b).min(0.0)
}

/// Whether nothing separates a block's top margin from its first child's.
fn joins_top(style: &Style) -> bool {
    matches!(style.display, Display::Block | Display::ListItem) && style.border[0] == 0.0 && style.padding[0].or_zero(0.0) == 0.0 && !style.padding[0].has_percent()
}

/// The number of columns, their width and the gap between them, for a multi-column block.
fn columns(style: &Style, width: f32) -> Option<(usize, f32, f32)> {
    let gap = if style.column_gap > 0.0 { style.column_gap } else { style.font_size };
    let fitting = definite(style.column_width, width).map(|w| (((width + gap) / (w.max(1.0) + gap)) as usize).max(1));
    let count = match (style.columns, fitting) {
        (Some(count), Some(fitting)) => count.min(fitting),
        (count, fitting) => count.or(fitting)?,
    };
    (width < UNBOUNDED).then(|| (count, ((width - gap * (count as f32 - 1.0)) / count as f32).max(1.0), gap))
}

/// Whether a box starts its own block formatting context.
fn establishes_context(style: &Style, tag: &str) -> bool {
    style.float
        || style.is_out_of_flow()
        || style.overflow_hidden
        || style.columns.is_some()
        || !style.column_width.is_auto()
        || matches!(style.display, Display::InlineBlock | Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid | Display::TableCell | Display::Table)
        || tag == "html"
        || tag == "#document"
}

fn style_for_text(parent: &Style) -> Style {
    let mut s = parent.clone();
    s.display = Display::Inline;
    s.translate = [Len::ZERO; 2];
    s.transform_ops.clear();
    s.margin = [Len::ZERO; 4];
    s.padding = [Len::ZERO; 4];
    s.border = [0.0; 4];
    s.background = None;
    s.width = Len::Auto;
    s.content_widths = [None; 3];
    s.height = Len::Auto;
    s.grow = 0.0;
    s.shrink = 1.0;
    s.basis = Len::Auto;
    s.align_self = None;
    s.position = Position::Static;
    s
}

fn collect_options(node: &Node, out: &mut Vec<(String, bool)>) {
    for child in node.children() {
        if child.is_element("option") {
            let mut text = String::new();
            child.collect_text(&mut text);
            out.push((text.split_whitespace().collect::<Vec<_>>().join(" "), child.get_attribute("selected").is_some()));
        } else if child.is_element("optgroup") {
            collect_options(child, out);
        }
    }
}

/// An inline element with a background, border or padding of its own.
struct InlineBox {
    style: Rc<Style>,
    padding: [f32; 4],
    margin_left: f32,
}

impl InlineBox {
    fn margin_left_if(&self, first: bool) -> f32 {
        if first { self.margin_left } else { 0.0 }
    }
}

enum Atom {
    /// `source` is the DOM text node and the character offset of the atom's first character in it.
    Word { text: String, width: f32, style: Rc<Style>, href: Option<String>, owners: Vec<usize>, glue: bool, owner: usize, source: (usize, usize) },
    Space { width: f32, style: Rc<Style>, href: Option<String>, owners: Vec<usize>, owner: usize, source: (usize, usize) },
    Break { style: Rc<Style> },
    Box { laid: Laid, href: Option<String>, owners: Vec<usize>, style: Rc<Style> },
    /// The start or end of an inline element's padding, border and margin.
    Edge { width: f32, owners: Vec<usize>, id: usize },
    /// An absolutely positioned box without insets, at its place in the line.
    /// `under`: a block, which would have come below the line.
    Placed { frag: Frag, under: bool },
}

struct Line {
    /// Atom index and x.
    placed: Vec<(usize, f32)>,
    width: f32,
    /// Left edge and room of the line beside floats.
    offset: f32,
    room: f32,
    /// Ended by a `<br>` or newline: present even when empty.
    forced: bool,
}

impl Line {
    fn start_of(&self, _id: usize, _atoms: &[Atom]) -> f32 {
        self.placed.first().map(|p| p.1).unwrap_or(0.0)
    }
}

/// Half-leading model: where a line's baseline sits for a font.
struct Strut {
    ascent: f32,
    descent: f32,
}

impl Strut {
    fn of(style: &Style) -> Self {
        let line = style.line_px();
        let font = style.font_line;
        // The odd pixel goes below the text, as other browsers place it.
        let half = ((line - font.ascent - font.descent) / 2.0).floor();
        Strut { ascent: half + font.ascent, descent: line - half - font.ascent }
    }
}

/// Greedy line breaking with collapsible spaces.
fn break_lines(atoms: &[Atom], room: &dyn Fn(f32) -> (f32, f32), line_estimate: f32, parent: &Style) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let (offset, width) = room(0.0);
    let mut line = Line { placed: Vec::new(), width: 0.0, offset, room: width, forced: false };
    let mut width = width;
    let mut x = 0.0f32;
    let mut pending_space: Option<(usize, f32)> = None;
    let nowrap = parent.nowrap;
    let finish = |line: &mut Line, x: f32, forced: bool, lines: &mut Vec<Line>, width: &mut f32| {
        line.width = x;
        line.forced = forced;
        let (offset, room_w) = room((lines.len() + 1) as f32 * line_estimate);
        *width = room_w;
        lines.push(std::mem::replace(line, Line { placed: Vec::new(), width: 0.0, offset, room: room_w, forced: false }));
    };
    let leads = |i: usize| matches!(atoms[i..].iter().find(|a| !matches!(a, Atom::Edge { .. })), Some(Atom::Word { .. } | Atom::Box { .. }));
    let mut i = 0;
    while i < atoms.len() {
        match &atoms[i] {
            Atom::Space { width: w, .. } => {
                // Collapse runs of spaces; none at the start of a line.
                if !line.placed.is_empty() && pending_space.is_none() {
                    pending_space = Some((i, *w));
                }
                i += 1;
            }
            Atom::Break { .. } => {
                pending_space = None;
                finish(&mut line, x, true, &mut lines, &mut width);
                x = 0.0;
                i += 1;
            }
            // The start of an inline box goes with what comes first in it.
            Atom::Edge { width: w, .. } if !leads(i) => {
                if let Some((si, sw)) = pending_space.take() {
                    line.placed.push((si, x));
                    x += sw;
                }
                line.placed.push((i, x));
                x += w;
                i += 1;
            }
            Atom::Placed { .. } => {
                let gap = pending_space.map_or(0.0, |(_, w)| w);
                line.placed.push((i, x + gap));
                i += 1;
            }
            Atom::Edge { .. } | Atom::Word { .. } | Atom::Box { .. } => {
                // A word and following glued pieces (no space between)
                // break as one unit.
                let mut j = i;
                let mut unit = 0.0f32;
                loop {
                    unit += match &atoms[j] {
                        Atom::Word { width, .. } => *width,
                        Atom::Box { laid, .. } => laid.frag.w + laid.margin[1] + laid.margin[3],
                        Atom::Edge { width, .. } => *width,
                        _ => 0.0,
                    };
                    j += 1;
                    let glued = j < atoms.len()
                        && (matches!(&atoms[j], Atom::Word { .. } | Atom::Edge { .. }) && !matches!(&atoms[j - 1], Atom::Box { .. })
                            || matches!(&atoms[j], Atom::Box { .. }) && atoms[i..j].iter().all(|a| matches!(a, Atom::Edge { .. })));
                    if !glued {
                        break;
                    }
                }
                let space = pending_space.map(|(_, w)| w).unwrap_or(0.0);
                if !nowrap && !line.placed.is_empty() && x + space + unit > width + 0.01 {
                    pending_space = None;
                    finish(&mut line, x, false, &mut lines, &mut width);
                    x = 0.0;
                }
                if let Some((si, sw)) = pending_space.take() {
                    line.placed.push((si, x));
                    x += sw;
                }
                for k in i..j {
                    let w = match &atoms[k] {
                        Atom::Word { width, .. } => *width,
                        Atom::Box { laid, .. } => laid.frag.w + laid.margin[1] + laid.margin[3],
                        Atom::Edge { width, .. } => *width,
                        _ => 0.0,
                    };
                    line.placed.push((k, x));
                    x += w;
                }
                i = j;
            }
        }
    }
    if !line.placed.is_empty() {
        finish(&mut line, x, false, &mut lines, &mut width);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::style::{Media, StyleEngine};

    struct Fixed;
    impl TextMeasure for Fixed {
        fn width(&self, text: &str, font_size: f32) -> f32 {
            text.chars().count() as f32 * font_size * 0.5
        }
    }

    /// The display list and the DOM node ids of the elements named by `ids`.
    fn laid_out(html: &str, css: &str, width: f32) -> (crate::rendering::DisplayList, std::collections::HashMap<String, usize>) {
        let dom = crate::html::parser::Parser::new(html.into()).parse();
        let root = dom.root().expect("root").clone();
        let mut ids = std::collections::HashMap::new();
        fn walk(node: &Node, ids: &mut std::collections::HashMap<String, usize>) {
            if let Some(id) = node.get_attribute("id") {
                ids.insert(id.to_string(), node.id());
            }
            for child in node.children() {
                walk(child, ids);
            }
        }
        walk(&root, &mut ids);
        let sheet = crate::css::parser::CssParser::new(css.into()).parse();
        let cascade = StyleEngine::new(sheet).cascade(&root, &Media { width, height: 600.0, dark: false });
        let list = layout(&root, &cascade, &Fixed, Viewport { width, height: 600.0 }, &ImageSizes::new(), &Frames::new(), &Default::default());
        (list, ids)
    }

    #[test]
    fn an_inline_box_on_a_later_line_is_painted_behind_its_own_text() {
        // Each letter is 5 wide: "aaaa bbbb" fills the first line, the box goes to the third with its padding.
        let (list, _) = laid_out("<p>aaaa bbbb cccc dddd <code>ee</code></p>", "body, p { margin: 0 } p { font-size: 10px; line-height: 20px } code { font-size: 10px; background: #ff0000; padding: 0 4px }", 48.0);
        let mut boxes = Vec::new();
        let mut text = None;
        for item in list.items() {
            match item {
                DisplayItem::Rectangle { x, y, width, height, .. } => boxes.push((*x, *y, *width, *height)),
                DisplayItem::Text { content, x, y, .. } if content == "ee" => text = Some((*x, *y)),
                _ => {}
            }
        }
        let (tx, ty) = text.expect("the box's text");
        assert_eq!(boxes.len(), 1, "{boxes:?}");
        let (x, y, w, h) = boxes[0];
        assert!(ty > 40.0 && x == 0.0 && tx == 4.0 && w == 18.0 && y < ty && y + h > ty + 8.0, "{boxes:?} {tx} {ty}");
    }

    #[test]
    fn kept_styles_follow_the_viewport_and_the_root() {
        let dom = crate::html::parser::Parser::new("<html><body><div><p>x</p></div></body></html>".into()).parse();
        let root = dom.root().expect("root").clone();
        let p = root.children()[0].children()[1].children()[0].children()[0].id();
        let mut kept = Kept::default();
        let mut width = |css: &str, view: f32| {
            let cascade = StyleEngine::new(crate::css::parser::CssParser::new(css.into()).parse()).cascade(&root, &Media { width: view, height: 600.0, dark: false });
            let list = with_kept(&mut kept, || layout(&root, &cascade, &Fixed, Viewport { width: view, height: 600.0 }, &ImageSizes::new(), &Frames::new(), &Default::default()));
            list.element_boxes().iter().find(|(id, _)| *id == p).map(|(_, b)| b[2])
        };
        let css = "html{font-size:2vw} p{width:10rem}";
        assert_eq!(width(css, 1000.0), Some(200.0));
        assert_eq!(width(css, 1000.0), Some(200.0));
        assert_eq!(width(css, 500.0), Some(100.0));
        assert_eq!(width("div{font-size:30px} p{width:1em}", 500.0), Some(30.0), "a parent's change reaches the child");
    }

    #[test]
    fn a_field_text_follows_padding_and_indent() {
        let (list, _) = laid_out(
            "<html><body style='margin:0'><input placeholder='find'><input type='submit' value='Go'></body></html>",
            "input{display:block;box-sizing:border-box;border:0;width:100px;height:40px;padding:5px 0 15px;font-size:10px;text-indent:8px}",
            300.0,
        );
        let at = |word: &str| list.items().iter().find_map(|item| match item {
            DisplayItem::Text { content, x, y, .. } if content == word => Some((*x, *y)),
            _ => None,
        });
        assert_eq!(at("find"), Some((8.0, 10.0)));
        assert_eq!(at("Go"), Some((53.0, 50.0)));
    }

    #[test]
    fn width_keywords_ask_the_content() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><ul id='row'><li id='a'></li><li></li><li id='c'></li></ul><p id='min'>aa bbbb</p><p id='max'>aa bbbb</p><p id='fit'>aa bbbb</p><div id='in'><p>aa bbbb</p></div></body></html>",
            "*{margin:0;padding:0} #row{width:max-content;height:10px} li{float:left;width:80px;height:10px} p{font-size:10px} #min,#in p{width:min-content} #max{width:max-content} #fit{width:fit-content} #in{float:left}",
            100.0,
        );
        let at = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| (h.x, h.width)).expect(id);
        assert_eq!(at("row").1, 240.0);
        assert_eq!(at("c").0, 160.0, "floats stay in one row");
        assert_eq!((at("min").1, at("max").1, at("fit").1, at("in").1), (20.0, 35.0, 35.0, 20.0));
    }

    #[test]
    fn empty_item_in_a_min_content_row_is_zero_high() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div id='g' class='g'><div id='empty' class='e'><div id='inner'></div></div><div id='main' style='height:300px'>x</div></div></body></html>",
            ".g{display:grid;grid-template-rows:min-content auto} .e{}",
            600.0,
        );
        let h = |id: &str| list.hits().iter().rev().find(|h| h.node == ids[id]).map(|h| h.height);
        assert_eq!(h("empty"), Some(0.0), "empty item height");
    }

    #[test]
    fn a_tiny_flex_basis_does_not_collapse_a_shrink_to_fit_row() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div id='outer' class='o'><div class='s'><div class='b'><div id='text' class='t'>hello</div></div></div></div></body></html>",
            ".o{display:inline-block} .s{display:flex;flex:1;flex-basis:0.000000001px} .b{display:flex;flex:1;flex-basis:0.000000001px;min-width:0} .t{flex:1 1 0.0001px;overflow:hidden}",
            600.0,
        );
        let width = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| h.width);
        assert_eq!(width("outer"), Some(40.0));
        assert_eq!(width("text"), Some(40.0));
    }

    #[test]
    fn fixed_boxes_inside_placed_boxes_are_laid_out() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div class='app'><div style='margin-top:56px'><div id='bar' class='bar'><div style='height:56px'>x<div id='inner' class='inner'>y</div></div></div></div></div></body></html>",
            ".app{position:absolute;top:0;left:0;right:0} .bar{position:fixed;top:0;width:100%;transform:translateY(0px)} .inner{position:fixed;top:200px;left:10px;width:50px;height:20px}",
            600.0,
        );
        let boxes = |id: &str| list.hits().iter().filter(|h| h.node == ids[id]).map(|h| (h.x, h.y, h.width, h.height)).collect::<Vec<_>>();
        assert_eq!(boxes("bar"), [(0.0, 0.0, 600.0, 56.0)]);
        assert_eq!(boxes("inner").first(), Some(&(10.0, 200.0, 50.0, 20.0)));
    }

    #[test]
    fn wikipedia_hiding_rule_hides_site_notice() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div id='wrap' class='wrap'><div id='siteNotice'></div><div id='after' style='height:10px'>x</div></div></body></html>",
            "#siteNotice{font-size:0.8em;margin:24px 0;position:relative;text-align:center} .mw-editsection,.mw-editsection-like,.mw-indicators,.mw-redirectedfrom,#siteNotice,.usermessage{display:none}",
            600.0,
        );
        let rect = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| (h.y, h.height));
        assert_eq!(rect("after").map(|r| r.0), Some(0.0));
    }

    #[test]
    fn display_none_in_a_long_selector_list_hides_an_id() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div id='wrap' class='wrap'><div id='siteNotice' style='height:40px'></div><div id='after' style='height:10px'>x</div></div></body></html>",
            ".mw-editsection,.mw-indicators,#siteNotice,.usermessage{display:none} #siteNotice{margin:24px 0}",
            600.0,
        );
        let rect = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| (h.y, h.height));
        assert_eq!(rect("after").map(|r| r.0), Some(0.0), "the hidden notice takes no room");
    }

    #[test]
    fn wikipedia_grid_puts_the_start_column_first() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div id='g' class='mw-page-container-inner'><div id='notice' class='vector-sitenotice-container'></div><div id='start' class='vector-column-start'><div id='menu' style='height:60px'>side</div></div><div id='page' class='mw-content-container' style='height:300px'>body</div><div id='foot' class='mw-footer-container' style='height:20px'>foot</div></div></body></html>",
            "@media screen and (min-width:1120px){.mw-page-container-inner{display:grid;column-gap:24px;grid-template:min-content 1fr min-content / 12.25rem minmax(0,1fr);grid-template-areas:'siteNotice siteNotice' 'columnStart pageContent' 'footer footer'}} .vector-sitenotice-container{grid-area:siteNotice} .vector-column-start{grid-area:columnStart;margin-left:-12px} .mw-content-container{grid-area:pageContent} .mw-footer-container{grid-area:footer}",
            1920.0,
        );
        let rect = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| (h.x, h.y, h.width, h.height));
        assert_eq!(rect("notice").map(|r| r.3), Some(0.0));
        assert!(rect("start").unwrap().0 < 16.0, "{:?}", rect("start"));
    }

    #[test]
    fn a_grid_of_fractions_takes_its_content_width_in_a_flex_row() {
        let css = "body{margin:0} .row{display:flex} .g{max-width:300px;margin:0 auto;display:grid;grid-template-columns:1fr 1fr} .c{position:relative;height:40px;overflow:hidden} .c i{position:absolute;left:-100%;top:0;width:100%;height:100%;background:#f00}";
        let items = render("<div class='row'><div class='g'><div>some words that are wide enough to fill it</div><div class='c'><i></i></div></div></div>", css, 400.0);
        assert_eq!(text_at(&items, "some words that").0, 50.0, "{items:?}");
        let red = items.iter().position(|i| matches!(i, DisplayItem::Rectangle { color, .. } if color.rgba() == (255, 0, 0, 255))).expect("the bar");
        assert!(matches!(items[red - 1], DisplayItem::Clip { x, width, .. } if (x, width) == (200.0, 150.0)), "{items:?}");
    }

    #[test]
    fn opacity_and_visibility_cover_the_content() {
        let html = "<div style='opacity:.5'><p style='background:#000'>a</p><img src='a.png' width='9' height='9'></div><img src='b.png' width='9' height='9' style='visibility:hidden'><p>x <b style='opacity:.5;color:#000'>half</b></p>";
        let items = render(html, "", 400.0);
        let at = |found: &dyn Fn(&DisplayItem) -> bool| items.iter().position(found);
        let start = at(&|i| matches!(i, DisplayItem::PushOpacity { opacity } if *opacity == 0.5)).expect("a group");
        let end = at(&|i| matches!(i, DisplayItem::PopOpacity)).expect("its end");
        let image = at(&|i| matches!(i, DisplayItem::Image { url, .. } if url == "a.png")).expect("the picture");
        assert!(start < image && image < end, "{items:?}");
        assert!(at(&|i| matches!(i, DisplayItem::Image { url, .. } if url == "b.png")).is_none(), "{items:?}");
        assert!(at(&|i| matches!(i, DisplayItem::Text { content, color, .. } if content == "half" && color.rgba().3 == 127)).is_some(), "{items:?}");
    }

    #[test]
    fn a_picture_uses_its_first_fitting_source() {
        let html = "<picture><source srcset='a.avif' type='image/avif'><source srcset='wide.webp' media='(min-width: 900px)'><source srcset='b.webp 1x, c.webp 2x' type='image/webp'><img src='old.png' width='10' height='10'></picture>";
        let items = render(html, "", 400.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::Image { url, .. } if url == "b.webp")), "{items:?}");
    }

    #[test]
    fn touching_margins_of_parents_and_children_join() {
        let (list, ids) = laid_out(
            "<html><body style='margin:8px'><div id='a' style='margin-top:10px'><h1 id='h' style='margin:20px 0;height:30px'></h1></div><p id='p' style='margin:12px 0;height:10px'></p><div id='n' style='margin-top:-4px;height:5px'></div></body></html>",
            "",
            600.0,
        );
        let y = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| h.y);
        // The heading's 20 is the largest of the body's 8, the div's 10 and its own.
        assert_eq!((y("a"), y("h")), (Some(20.0), Some(20.0)));
        assert_eq!(y("p"), Some(70.0));
        assert_eq!(y("n"), Some(88.0), "a negative margin pulls up");
    }

    #[test]
    fn limited_tracks_shrink_to_leave_room_for_the_others() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div style='display:grid;column-gap:20px;grid-template-columns:minmax(0,800px) min-content'><div id='a' style='height:9px'></div><div id='b' style='height:9px'><div style='width:100px'>b</div></div></div></body></html>",
            "",
            600.0,
        );
        let rect = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| (h.x, h.width));
        assert_eq!((rect("a"), rect("b")), (Some((0.0, 480.0)), Some((500.0, 100.0))));
    }

    #[test]
    fn a_custom_property_naming_itself_uses_the_fallback() {
        let items = render("<div class='a'></div>", "body{margin:0} body{--w:10px} .a{--w:var(--w,1rem);width:var(--w,2rem);height:10px;background:red}", 400.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::Rectangle { width, .. } if *width == 32.0)), "{items:?}");
    }

    #[test]
    fn a_rotated_or_moved_inline_block_is_drawn_so() {
        let items = render("<p><span class='r'>r</span> <span class='m'>m</span></p>", "span{display:inline-block} .r{transform:rotate(6deg)} .m{position:relative;top:30px}", 400.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::PushTransform { .. })), "{items:?}");
        assert!((text_at(&items, "m").1 - text_at(&items, "r").1 - 30.0).abs() < 0.01);
    }

    #[test]
    fn an_empty_block_collapses_its_own_margins() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div id='wrap'><div id='empty' style='margin:24px 0'></div><div id='after' style='height:10px'>x</div></div></body></html>",
            "",
            600.0,
        );
        let rect = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| (h.y, h.height));
        // Top and bottom margins of 24 collapse to one 24: the text starts at y 24, not 48.
        assert_eq!(rect("after").map(|r| r.0), Some(24.0));
    }

    #[test]
    fn named_areas_with_min_content_rows_keep_an_empty_top_area_empty() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div id='g' class='g'><div id='notice' class='n'></div><div id='start' class='s' style='height:100px'>side</div><div id='page' class='p' style='height:300px'>body</div><div id='foot' class='f' style='height:20px'>foot</div></div></body></html>",
            ".g{display:grid;grid-template:min-content 1fr min-content / 12.25rem minmax(0,1fr);grid-template-areas:'siteNotice siteNotice' 'columnStart pageContent' 'footer footer';column-gap:24px} .n{grid-area:siteNotice} .s{grid-area:columnStart} .p{grid-area:pageContent} .f{grid-area:footer}",
            1200.0,
        );
        let h = |id: &str| list.hits().iter().rev().find(|h| h.node == ids[id]).map(|h| (h.y, h.height));
        let rect = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| (h.x, h.y, h.width, h.height));
        // The empty notice spans both columns of its min-content row: no height.
        assert_eq!(rect("notice"), Some((0.0, 0.0, 1200.0, 0.0)));
        // The sidebar is in column one of the 1fr row, the body in column two.
        assert_eq!(rect("start").map(|r| (r.0, r.1)), Some((0.0, 0.0)));
        assert_eq!(rect("page").map(|r| r.0), Some(220.0));
    }

    #[test]
    fn hidden_and_clipped_content_takes_no_clicks() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div id='hidden' style='visibility:hidden;height:30px'><span id='hword'>hidden words</span></div><div id='clip' style='height:20px;overflow:hidden'><div id='tall' style='height:100px'>tall</div></div><div id='shown' style='height:30px'><span id='sword'>shown words</span></div></body></html>",
            "",
            400.0,
        );
        let hit_at = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| (h.x, h.y));
        // Words inside a visibility:hidden box take no clicks.
        assert_eq!(hit_at("hword"), None);
        // A child below an overflow:hidden box's clip is not clickable.
        assert!(list.hits().iter().all(|h| h.node != ids["tall"] || h.y + h.height <= 50.0 + 0.01));
        // Visible words still are.
        assert!(hit_at("sword").is_some());
    }

    #[test]
    fn hit_regions_name_the_element_under_each_point() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div id='box' style='width:200px;height:50px'><span id='word'>hello</span></div><div id='ghost' style='height:50px;pointer-events:none'></div><div id='hidden' style='visibility:hidden;height:20px'></div></body></html>",
            "",
            400.0,
        );
        // Text inside the span: the span's word is under the point, not the div.
        let word = list.hits().iter().find(|h| h.node == ids["word"]).expect("word region");
        assert_eq!(list.node_at((word.x + 2.0, word.y + 2.0)), Some(ids["word"]));
        // Empty space in the box: the box itself.
        assert_eq!(list.node_at((150.0, 10.0)), Some(ids["box"]));
        // pointer-events: none takes no click; the element behind it does (body).
        assert!(list.hits().iter().all(|h| h.node != ids["ghost"]));
        assert!(list.hits().iter().all(|h| h.node != ids["hidden"]));
    }

    fn render(html: &str, css: &str, width: f32) -> Vec<DisplayItem> {
        let dom = crate::html::parser::Parser::new(html.into()).parse();
        let root = dom.root().expect("root").clone();
        let mut sheet = crate::css::parser::CssParser::new(css.into()).parse();
        let mut inline = String::new();
        collect_styles(&root, &mut inline);
        for rule in crate::css::parser::CssParser::new(inline).parse().rules() {
            sheet.add_rule(rule.clone());
        }
        let viewport = Viewport { width, height: 600.0 };
        let cascade = StyleEngine::new(sheet).cascade(&root, &Media { width, height: 600.0, dark: false });
        layout(&root, &cascade, &Fixed, viewport, &ImageSizes::new(), &Frames::new(), &Default::default()).items().to_vec()
    }

    fn collect_styles(node: &Node, out: &mut String) {
        if node.is_element("style") {
            node.collect_text(out);
        }
        for child in node.children() {
            collect_styles(child, out);
        }
    }

    #[test]
    fn generated_content_adds_text_and_clearfix_boxes() {
        let items = render(
            "<html><body><p class='q'>mid</p><div class='wrap'><div class='f'>float</div></div><p class='after'>next</p></body></html>",
            r"body{margin:0} p{margin:0} .q::before{content:'[' attr(class) ']'} .q:after{content:'\201D'}
              .f{float:left;height:50px} .wrap:after{content:'';display:block;clear:both}",
            400.0,
        );
        let texts = texts(&items);
        let line: Vec<&str> = texts.iter().filter(|t| t.2 < 20.0).map(|t| t.0.as_str()).collect();
        assert!(line.join("").contains("[q]mid\u{201D}"), "{line:?}");
        let next_y = texts.iter().find(|t| t.0 == "next").map(|t| t.2).expect("next");
        assert!(next_y >= 50.0, "the clearfix makes the wrapper contain its float: {next_y}");
    }

    fn texts(items: &[DisplayItem]) -> Vec<(String, f32, f32)> {
        items.iter().filter_map(|i| match i {
            DisplayItem::Text { content, x, y, .. } => Some((content.clone(), *x, *y)),
            _ => None,
        }).collect()
    }

    fn text_at(items: &[DisplayItem], wanted: &str) -> (f32, f32) {
        texts(items).into_iter().find(|(t, ..)| t.contains(wanted)).map(|(_, x, y)| (x, y)).unwrap_or_else(|| panic!("no {wanted:?} in {:?}", texts(items)))
    }

    #[test]
    fn hidden_things_and_head_content_are_not_painted() {
        let items = render("<html><head><title>T</title><style>.x{display:none}</style></head><body><p>Shown</p><p class='x'>Gone</p><input type='hidden' value='secret'><script>var a;</script></body></html>", "", 800.0);
        let all = texts(&items);
        assert!(all.iter().any(|t| t.0 == "Shown"));
        assert!(!all.iter().any(|t| t.0.contains("Gone") || t.0.contains("secret") || t.0.contains("var") || t.0 == "T"), "{all:?}");
    }

    #[test]
    fn blocks_stack_with_margins_and_inline_text_wraps() {
        let items = render("<html><body><p>one two three four</p><p>next</p></body></html>", "body{margin:0} p{margin:10px 0}", 64.0);
        let all = texts(&items);
        // 16px text, 8px per char: "one two" (56px) fits 64, "three" wraps.
        assert_eq!(all[0].0, "one two");
        assert_eq!(all[1].0, "three four".split(' ').next().unwrap_or(""));
        let (_, first_y) = text_at(&items, "one");
        let (_, next_y) = text_at(&items, "next");
        assert!(next_y > first_y + 3.0 * 16.0, "{all:?}");
    }

    #[test]
    fn flex_rows_place_items_side_by_side_and_honour_justify_and_auto_margins() {
        let items = render("<html><body><div class='bar'><a href='/a'>Mail</a><a href='/b'>Images</a><span class='push'>Sign</span></div></body></html>",
            "body{margin:0} .bar{display:flex; gap:10px} .push{margin-left:auto}", 400.0);
        let (mx, my) = text_at(&items, "Mail");
        let (ix, iy) = text_at(&items, "Images");
        let (sx, sy) = text_at(&items, "Sign");
        assert_eq!(my, iy);
        assert_eq!(iy, sy);
        assert_eq!(mx, 0.0);
        assert_eq!(ix, 32.0 + 10.0);
        assert_eq!(sx, 400.0 - 32.0);
        let centered = render("<html><body><div class='c'><span>Hi</span></div></body></html>", "body{margin:0} .c{display:flex;justify-content:center;align-items:center;height:100px}", 400.0);
        let (cx, cy) = text_at(&centered, "Hi");
        assert_eq!(cx, 200.0 - 8.0);
        assert!(cy > 30.0 && cy < 60.0, "{cy}");
    }

    #[test]
    fn transforms_translate_boxes_by_length_or_own_size() {
        let html = "<html><body><div class='a'>A</div><div class='b'>B</div></body></html>";
        let css = "body{margin:0} div{margin:0;width:100px;height:20px} .a{transform:translate(10px, 5px)} .b{transform:translateX(-50%) translateY(100%)}";
        let plain = render(html, "body{margin:0} div{margin:0;width:100px;height:20px}", 400.0);
        let laid = render(html, css, 400.0);
        let (ax, ay) = text_at(&laid, "A");
        let (bx, by) = text_at(&laid, "B");
        assert_eq!((ax, (ay - text_at(&plain, "A").1).round()), (10.0, 5.0));
        assert_eq!((bx, (by - text_at(&plain, "B").1).round()), (-50.0, 20.0));
    }

    #[test]
    fn percentage_heights_resolve_against_definite_parents() {
        let html = "<html><body><div class='box'><div class='half'></div><svg viewBox='0 0 40 10'><path d='M0 0h40v10z'/></svg></div><div class='auto'><div class='half'></div></div></body></html>";
        let css = "body{margin:0} .box{height:200px} .half{height:50%;background:red} svg{height:10%;width:auto;display:block} .auto .half{background:blue}";
        let items = render(html, css, 400.0);
        let rects: Vec<(f32, Color)> = items.iter().filter_map(|i| match i {
            DisplayItem::Rectangle { height, color, .. } => Some((*height, *color)),
            _ => None,
        }).collect();
        assert!(rects.contains(&(100.0, Color::new(255, 0, 0, 255))), "{rects:?}");
        // Under an auto-height parent the percentage behaves as auto.
        assert!(rects.contains(&(0.0, Color::new(0, 0, 255, 255))), "{rects:?}");
        let svg = items.iter().find_map(|i| match i {
            DisplayItem::Vector { width, height, .. } => Some((*width, *height)),
            _ => None,
        });
        assert_eq!(svg, Some((80.0, 20.0)));
    }

    #[test]
    fn display_contents_children_join_the_parent_and_inherit() {
        let html = "<html><body><p>a <picture class='w'><b>b</b></picture> c</p><div class='w'><p>d</p></div></body></html>";
        let items = render(html, "body{margin:0} p{margin:0} .w{display:contents;color:#ff0000;margin:40px;padding:40px}", 400.0);
        let (ax, ay) = text_at(&items, "a");
        let (bx, by) = text_at(&items, "b");
        let (cx, cy) = text_at(&items, "c");
        assert!(ax < bx && bx < cx && ay == by && by == cy, "{items:?}");
        let red = |content: &str| items.iter().any(|i| matches!(i, DisplayItem::Text { content: t, color, .. } if t == content && color.rgba() == (255, 0, 0, 255)));
        assert!(red("b") && red("d") && !red("a"));
        // The element itself has no box: no margin or padding.
        assert_eq!(text_at(&items, "d").0, 0.0);
    }

    #[test]
    fn inline_replaced_elements_stay_atomic() {
        let items = render("<html><body><p>a <img src='x.png' width='30' height='10' style='display:inline'> b</p></body></html>", "body{margin:0} p{margin:0}", 400.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::Image { width, height, .. } if *width == 30.0 && *height == 10.0)), "{items:?}");
        assert!(text_at(&items, "b").0 > text_at(&items, "a").0 + 30.0);
    }

    #[test]
    fn flex_growth_stops_at_max_width_and_leaves_space_to_justify() {
        let html = "<html><body><ul class='f'><li>A</li></ul><ul class='f r'><li>B</li><li>C</li></ul></body></html>";
        let css = "body{margin:0} ul{margin:0;padding:0;list-style:none;display:flex;justify-content:center} li{flex:1 0 100px;max-width:200px} .r{flex-direction:row-reverse;justify-content:flex-start}";
        let items = render(html, css, 600.0);
        assert_eq!(text_at(&items, "A").0, 200.0);
        // Reversed, packed from the right: C then B.
        assert_eq!((text_at(&items, "C").0, text_at(&items, "B").0), (200.0, 400.0));
    }

    #[test]
    fn column_flex_centers_items_within_a_min_height() {
        fn text_y(items: &[DisplayItem]) -> f32 {
            items.iter().find_map(|i| match i {
                DisplayItem::Text { content, y, .. } if content == "x" => Some(*y),
                _ => None,
            }).expect("text")
        }
        let html = "<div class='c'><p>x</p></div>";
        let fixed = render(html, "body{margin:0} p{margin:0} .c{display:flex;flex-direction:column;justify-content:center;height:60px}", 300.0);
        let min = render(html, "body{margin:0} p{margin:0} .c{display:flex;flex-direction:column;justify-content:center;min-height:60px}", 300.0);
        assert!(text_y(&fixed) > 15.0, "{}", text_y(&fixed));
        assert_eq!(text_y(&min), text_y(&fixed));
    }

    #[test]
    fn named_grid_areas_place_items_across_their_cells() {
        let items = render("<html><body><div class='g'><div class='h'>H</div><div class='a'>A</div><div class='b'>B</div></div></body></html>",
            "body{margin:0} .g{display:grid;grid-template:\"h h\" 20px \"a b\" 30px / 100px 1fr;width:400px} .h{grid-area:h} .a{grid-area:a} .b{grid-area:b}", 400.0);
        let at = |label: &str| texts(&items).into_iter().find(|(c, _, _)| c == label).map(|(_, x, y)| (x, y)).expect("label");
        let (h, a, b) = (at("H"), at("A"), at("B"));
        assert_eq!(h.0, 0.0);
        assert_eq!(a.0, 0.0);
        assert_eq!(b.0, 100.0);
        assert_eq!(a.1, b.1);
        assert!(a.1 > h.1 + 10.0, "row two starts below the header: {h:?} {a:?}");
    }

    fn background(items: &[DisplayItem]) -> Vec<(&crate::rendering::BackgroundFill, [f32; 4], [bool; 2])> {
        items.iter().filter_map(|i| match i {
            DisplayItem::Background { fill, tile, repeat, .. } => Some((fill, *tile, *repeat)),
            _ => None,
        }).collect()
    }

    #[test]
    fn conic_gradients_place_their_stops_by_angle() {
        use crate::rendering::{BackgroundFill, GradientShape};
        let items = render("<div class='a'></div><div class='b'></div>", "body{margin:0} div{width:200px;height:100px} .a{background:conic-gradient(from 90deg at 25% 10px, red, blue 90deg 0.5turn, transparent 0)} .b{background:repeating-conic-gradient(#000 0% 25%, #fff 0 50%)}", 400.0);
        let layers = background(&items);
        let BackgroundFill::Gradient(gradient) = layers[0].0 else { panic!("{items:?}") };
        assert_eq!(gradient.shape, GradientShape::Conic { center: (50.0, 10.0), from: std::f32::consts::FRAC_PI_2 });
        let places: Vec<f32> = gradient.stops.iter().map(|s| (s.0 * 100.0).round() / 100.0).collect();
        assert_eq!(places, [0.0, 0.25, 0.5, 0.5]);
        let BackgroundFill::Gradient(checks) = layers[1].0 else { panic!("{items:?}") };
        assert_eq!(checks.stops.iter().filter(|s| s.0 == 0.75).count(), 2, "{checks:?}");
    }

    #[test]
    fn gradients_and_pictures_paint_as_layers_with_the_first_on_top() {
        use crate::rendering::{BackgroundFill, GradientShape};
        let items = render("<div class='a'></div>", "body{margin:0} .a{width:200px;height:100px;background:url(a.png) right 10px top 0/20px 10px no-repeat, linear-gradient(to right, red, blue 50%)}", 400.0);
        let layers = background(&items);
        assert_eq!(layers.len(), 2, "{items:?}");
        let BackgroundFill::Gradient(gradient) = layers[0].0 else { panic!("{items:?}") };
        assert_eq!(gradient.shape, GradientShape::Linear { start: (0.0, 50.0), end: (200.0, 50.0) });
        assert_eq!(gradient.stops.iter().map(|s| s.0).collect::<Vec<_>>(), [0.0, 0.5]);
        assert!(matches!(layers[1].0, BackgroundFill::Image { url, data: None, .. } if url == "a.png"));
        assert_eq!((layers[1].1, layers[1].2), ([170.0, 0.0, 20.0, 10.0], [false, false]));
    }

    #[test]
    fn background_longhands_after_a_shorthand_apply() {
        let items = render("<div class='a'></div>", "body{margin:0} .a{width:200px;height:100px;background-image:url(a.png);background-size:50% 20px;background-position:center;background-repeat:repeat-x}", 400.0);
        assert_eq!(background(&items).iter().map(|l| (l.1, l.2)).collect::<Vec<_>>(), [([50.0, 40.0, 100.0, 20.0], [true, false])]);
    }

    #[test]
    fn a_body_picture_covers_the_canvas_once() {
        let items = render("<p>x</p>", "body{background:linear-gradient(red, blue)}", 400.0);
        let boxes: Vec<_> = items.iter().filter_map(|i| match i {
            DisplayItem::Background { x, width, .. } => Some((*x, *width)),
            _ => None,
        }).collect();
        assert_eq!(boxes, [(0.0, 400.0)]);
    }

    #[test]
    fn percentage_corners_and_shadows_paint() {
        let items = render("<div class='a'></div>", "body{margin:0} .a{width:80px;height:80px;border-radius:50%;background:red;box-shadow:0 2px 4px rgba(0,0,0,.5), inset 0 0 0 1px blue}", 400.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::RoundedBox { radii, .. } if *radii == [40.0; 4])), "{items:?}");
        let shadows: Vec<bool> = items.iter().filter_map(|i| if let DisplayItem::Shadow { inset, .. } = i { Some(*inset) } else { None }).collect();
        assert_eq!(shadows, [false, true]);
    }

    #[test]
    fn image_height_attribute_gives_way_to_css_auto_and_max_width_keeps_the_ratio() {
        let size = |css: &str| {
            render("<div style='width:100px'><img src='a.png' width='400' height='200'></div>", css, 400.0).iter().find_map(|i| match i {
                DisplayItem::Image { width, height, .. } => Some((*width, *height)),
                _ => None,
            })
        };
        assert_eq!(size(""), Some((400.0, 200.0)));
        assert_eq!(size("img{max-width:100%;height:auto}"), Some((100.0, 50.0)));
        assert_eq!(size("img{width:60px;height:auto}"), Some((60.0, 30.0)));
        assert_eq!(size("img{width:60px;height:auto;aspect-ratio:1}"), Some((60.0, 60.0)));
    }

    #[test]
    fn superscript_sits_above_the_line_and_subscript_below() {
        let items = render("<p>a<sup>b</sup><sub>c</sub></p>", "", 400.0);
        let y = |t: &str| text_at(&items, t).1;
        assert!(y("b") < y("a"), "{items:?}");
        assert!(y("c") > y("b") + 6.0, "{items:?}");
    }

    #[test]
    fn masked_icon_without_background_colour_paints_its_background_image() {
        let items = render("<html><body><span class='i'></span></body></html>",
            "body{margin:0} .i{display:inline-block;width:20px;height:20px;background-image:url(https://example.test/icon.svg);mask-image:url(https://example.test/icon.svg)}", 400.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::Background { fill: crate::rendering::BackgroundFill::Image { url, .. }, width, height, .. } if url.ends_with("icon.svg") && *width == 20.0 && *height == 20.0)), "{items:?}");
        assert!(!items.iter().any(|i| matches!(i, DisplayItem::Mask { .. })), "{items:?}");
    }

    #[test]
    fn mask_image_paints_its_shape_in_the_background_colour_not_a_box() {
        let items = render("<html><body><span class='i'></span></body></html>",
            "body{margin:0} .i{display:inline-block;width:20px;height:20px;background-color:#36c;mask-image:url(https://example.test/icon.svg)}", 400.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::Mask { url, width, height, color, .. } if url.ends_with("icon.svg") && *width == 20.0 && *height == 20.0 && color.rgba() == (0x33, 0x66, 0xcc, 255))), "{items:?}");
        assert!(!items.iter().any(|i| matches!(i, DisplayItem::Rectangle { color, .. } if color.rgba() == (0x33, 0x66, 0xcc, 255))), "{items:?}");
    }

    #[test]
    fn single_flex_line_centers_items_within_min_height() {
        let items = render("<html><body><button class='b'><span>Search</span></button></body></html>",
            "body{margin:0} .b{display:inline-flex;align-items:center;min-height:32px;box-sizing:border-box;border:1px solid #888;padding:0 11px;font-size:14px;font-weight:700;line-height:normal}", 400.0);
        let (_, y) = texts(&items).into_iter().find(|(c, _, _)| c == "Search").map(|(_, _, y)| ("Search".to_string(), y)).expect("label");
        let top = items.iter().find_map(|i| match i {
            DisplayItem::RoundedBox { y, height, border, .. } if *height == 32.0 => Some((*y, *border)),
            _ => None,
        }).expect("button box");
        let line = 16.8;
        let centered = top.0 + top.1 + (32.0 - 2.0 * top.1 - line) / 2.0;
        assert!((y - centered).abs() < 2.0, "label y {y}, expected about {centered}");
    }

    #[test]
    fn flex_shorthand_reads_unitless_zero_as_grow_so_calc_basis_wraps() {
        fn columns(items: &[DisplayItem]) -> Vec<f32> {
            items.iter().filter_map(|i| match i {
                DisplayItem::Text { x, y, .. } if *y < 10.0 => Some(*x),
                _ => None,
            }).collect()
        }
        let row: String = (0..8).map(|n| format!("<div class='i'><p>{}</p></div>", (b'a' + n as u8) as char)).collect();
        let html = format!("<div class='w'>{row}</div>");
        let wrapped = render(&html, "body{margin:0} p{margin:0} .w{display:flex;flex-wrap:wrap} .i{flex:1 0 calc(25% - 12px)}", 800.0);
        assert_eq!(columns(&wrapped), [0.0, 200.0, 400.0, 600.0]);
    }

    #[test]
    fn grids_place_items_in_tracks_and_rows() {
        let html = "<html><body><div class='g'><p>A</p><p>B</p><p class='wide'>C</p><p>D</p></div></body></html>";
        let items = render(html, "body{margin:0} p{margin:0} .g{display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:10px} .wide{grid-column:span 2 / span 2}", 210.0);
        let (ax, ay) = text_at(&items, "A");
        let (bx, by) = text_at(&items, "B");
        let (cx, cy) = text_at(&items, "C");
        let (dx, dy) = text_at(&items, "D");
        assert_eq!((ax, bx), (0.0, 110.0));
        assert_eq!(ay, by);
        assert_eq!(cx, 0.0);
        assert!(cy > ay && dy > cy, "{ay} {cy} {dy}");
        assert_eq!(dx, 0.0);
        let filled = render(html, "body{margin:0} p{margin:0} .g{display:grid; grid-template-columns:repeat(auto-fill,minmax(100px,1fr))}", 350.0);
        let xs: Vec<f32> = ["A", "B", "C"].iter().map(|t| text_at(&filled, t).0).collect();
        assert_eq!(xs, [0.0, 350.0 / 3.0, 700.0 / 3.0]);
        let fixed = render(html, "body{margin:0} p{margin:0} .g{display:grid; grid-template-columns:50px 1fr auto}", 300.0);
        assert_eq!(text_at(&fixed, "B").0, 50.0);
    }

    #[test]
    fn backgrounds_borders_and_centered_blocks_paint() {
        let items = render("<html><body><div class='box'>x</div></body></html>", "body{margin:0} .box{width:100px;margin:0 auto;padding:5px;border:2px solid #f00;background:#00ff00}", 400.0);
        let rects: Vec<(f32, f32, f32, f32, (u8, u8, u8, u8))> = items.iter().filter_map(|i| match i {
            DisplayItem::Rectangle { x, y, width, height, color } => Some((*x, *y, *width, *height, color.rgba())),
            _ => None,
        }).collect();
        let bg = rects.iter().find(|r| r.4 == (0, 255, 0, 255)).expect("background");
        assert_eq!((bg.0, bg.2), ((400.0 - 114.0) / 2.0, 114.0));
        assert!(rects.iter().filter(|r| r.4 == (255, 0, 0, 255)).count() == 4);
        let (tx, _) = text_at(&items, "x");
        assert_eq!(tx, bg.0 + 7.0);
    }

    #[test]
    fn inline_blocks_and_controls_sit_in_the_line() {
        let items = render("<html><body><form><input type='text' placeholder='Search'> <button>Go</button></form></body></html>", "body{margin:0}", 600.0);
        let (sx, sy) = text_at(&items, "Search");
        let (gx, gy) = text_at(&items, "Go");
        assert!(gx > sx + 50.0, "button after the field: {:?}", texts(&items));
        assert!((sy - gy).abs() < 6.0);
    }

    #[test]
    fn cells_without_a_table_share_a_row_and_a_small_share_leaves_the_rest() {
        let css = "body{margin:0} .c{display:table-cell} .s{width:1%;white-space:nowrap} input{width:100%;box-sizing:border-box;border:0;padding:0}";
        let items = render("<div style='width:500px'><div class='c'><input></div> <span class='c s'>Go</span></div><p>after</p>", css, 600.0);
        let (x, y) = text_at(&items, "Go");
        assert!(x > 440.0 && y < 30.0, "the button ends the row: {x}, {y}");
    }

    #[test]
    fn a_missing_side_leaves_the_round_corners_of_the_others() {
        let items = render("<div></div>", "div{width:100px;height:40px;border:1px solid red;border-right:none;border-radius:20px 0 0 20px}", 400.0);
        let ring = items.iter().find_map(|i| match i {
            DisplayItem::RoundedBox { width, border, radii, .. } => Some((*width, *border, *radii)),
            _ => None,
        });
        assert_eq!(ring, Some((102.0, 1.0, [20.0, 0.0, 0.0, 20.0])));
    }

    #[test]
    fn lengths_are_rounded_to_a_step() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><p id='a'></p><p id='b'></p><p id='c'></p></body></html>",
            ":root{--w:253px} p{margin:0;height:9px} #a{width:round(var(--w) * var(--by, 1),10px)} #b{width:round(up, 41px, 10px)} #c{width:mod(47px, 10px)}",
            800.0,
        );
        let at = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| h.width);
        assert_eq!([at("a"), at("b"), at("c")], [Some(250.0), Some(50.0), Some(7.0)]);
    }

    #[test]
    fn math_functions_keep_their_parts_and_percentages() {
        let wide = |css: &str| {
            let (list, ids) = laid_out("<html><body style='margin:0'><div id='w' style='width:200px'><p id='a'></p></div></body></html>", &format!("p{{margin:0;height:9px;width:{css}}}"), 800.0);
            list.hits().iter().find(|h| h.node == ids["a"]).map(|h| h.width).unwrap_or(-1.0)
        };
        for (css, width) in [
            ("min(100% - 2rem, 500px)", 168.0),
            ("min(100%, 50px)", 50.0),
            ("max(10%, 1rem + 14px)", 30.0),
            ("max(50%, 1rem)", 100.0),
            ("clamp(1rem, 2vw + 1rem, 30px)", 30.0),
            ("clamp(10px, 25%, 80px)", 50.0),
            ("clamp(60px, 25%, 80px)", 60.0),
            ("calc(min(100%, 90px) + 10px)", 100.0),
            ("calc(100% - max(20px, 5%))", 180.0),
            ("calc(10px * max(1, 2) + 5px)", 25.0),
            ("min(max(5%, 20px), 3rem)", 20.0),
            ("min(50%, 100% - 150px)", 50.0),
        ] {
            assert!((wide(css) - width).abs() < 0.01, "{css}: {} is not {width}", wide(css));
        }
    }

    #[test]
    fn grid_columns_with_line_names_come_from_variables() {
        let (list, ids) = laid_out(
            "<html><body style='margin:0'><div id='g'><p id='a'></p><p id='b'></p><p id='c'></p></div></body></html>",
            ":root{--min:150px;--gap:20px;--two:[full-start left-start] minmax(var(--min),1fr) [left-end] var(--gap) [content-start] minmax(0,480px) [content-end] var(--gap) [right-start] minmax(var(--min),1fr) [full-end right-end]} #g{display:grid;grid-template-columns:var(--two);grid-template-areas:'left . content . right'} p{margin:0;height:9px} #a{grid-area:right} #b{grid-area:content} #c{grid-column:left-start/left-end;grid-row:1}",
            820.0,
        );
        let at = |id: &str| list.hits().iter().find(|h| h.node == ids[id]).map(|h| (h.x, h.y, h.width));
        assert_eq!([at("a"), at("b"), at("c")], [Some((670.0, 0.0, 150.0)), Some((170.0, 0.0, 480.0)), Some((0.0, 0.0, 150.0))]);
    }

    #[test]
    fn grid_items_sit_in_their_cells_as_asked() {
        let html = "<html><body style='margin:0'><div id='g'><p id='a'></p><p id='b'></p><p id='c'></p></div></body></html>";
        let boxes = |css: &str| {
            let (list, ids) = laid_out(html, &format!("p{{margin:0}} #g{{display:grid}} {css}"), 300.0);
            ["a", "b", "c"].map(|id| list.element_boxes().iter().find(|(node, _)| *node == ids[id]).map(|(_, b)| *b).unwrap_or_default())
        };
        // Rows share a definite height, a scroller gets no taller than its row.
        let [a, b, c] = boxes("#g{height:200px;grid-template-rows:auto 1fr 20px} #a{height:30px} #b{overflow:auto;padding-bottom:400px;height:auto}");
        assert_eq!((a[3], c[1], c[3]), (30.0, 180.0, 20.0), "{b:?}");
        let [a, b, _] = boxes("#g{min-height:200px;grid-template-rows:1fr 1fr 50px}");
        assert_eq!((a[3], b[1]), (75.0, 75.0));
        let [a, b, c] = boxes("#g{grid-template-columns:100px 100px;grid-auto-rows:40px;justify-items:center;align-items:end} p{width:20px;height:10px} #b{justify-self:end} #c{margin:auto}");
        assert_eq!((a, b, c), ([40.0, 30.0, 20.0, 10.0], [180.0, 30.0, 20.0, 10.0], [40.0, 55.0, 20.0, 10.0]));
        let [a, b, c] = boxes("#g{grid-template-columns:50px 50px;justify-content:space-between} p{height:10px}");
        assert_eq!((a[0], b[0], c[1]), (0.0, 250.0, 10.0));
        let [a, b, c] = boxes("#g{grid-auto-flow:column;grid-auto-columns:1fr} p{height:10px}");
        assert_eq!((a[0], b[0], c[0], c[2]), (0.0, 100.0, 200.0, 100.0));
        let [a, b, c] = boxes("#g{grid-template:'x y' 20px 'x z' auto / 1fr 200px} #a{grid-area:y} #b{grid-area:x} #c{grid-area:z;height:15px}");
        assert_eq!((a, b, c), ([100.0, 0.0, 200.0, 20.0], [0.0, 0.0, 100.0, 35.0], [100.0, 20.0, 200.0, 15.0]));
        let [a, b, c] = boxes("#g{grid-template-columns:repeat(auto-fit,minmax(60px,1fr))} p{height:10px} #a{grid-column:1/-1}");
        assert_eq!((a[2], b[2], c[0]), (300.0, 60.0, 60.0));
        let [a, b, _] = boxes("#g{grid-template-columns:repeat(auto-fit,minmax(60px,1fr))} p{height:10px} #c{display:none}");
        assert_eq!((a[2], b[0]), (150.0, 150.0));
    }

    #[test]
    fn a_page_in_one_column_keeps_it() {
        let html = "<html><body class='l'><ul style='position:absolute'><li>x</li></ul><div id='a'>one two three</div><div id='b'>head</div><div id='c'>main</div><div id='d'>foot</div></body></html>";
        let (list, ids) = laid_out(html, ".l{display:grid;grid-template-columns:minmax(0,1fr);grid-template-rows:min-content min-content 1fr min-content;margin:0;margin-inline:auto;min-height:100svh}", 300.0);
        let at = |id: &str| list.element_boxes().iter().find(|(node, _)| *node == ids[id]).map(|(_, b)| *b).unwrap_or_default();
        assert_eq!([at("a")[0], at("b")[0], at("c")[0], at("d")[0]], [0.0; 4]);
        assert_eq!(at("a")[2], 300.0);
        assert!(at("d")[1] > at("c")[1] + 100.0, "{:?} {:?}", at("c"), at("d"));
    }

    #[test]
    fn a_table_of_plain_content_is_as_wide_as_that_content() {
        let css = "body{margin:0;font-size:10px} figure{display:table;margin:0;float:right} a{display:block} figure img{max-width:calc(100% - 8px);height:auto;margin:4px;vertical-align:top} figcaption{display:table-caption;caption-side:bottom} #t{display:table;width:auto} #n{display:table}";
        let html = "<html><body><figure><a href='x'><img width=100 height=50></a><figcaption>some words that go on and on and wrap below</figcaption></figure><div id=t>plain<i> words</i></div><div id=n><p style='margin:0'>one</p><div style='display:table-row'><div style='display:table-cell'>two</div></div></div></body></html>";
        let items = render(html, css, 400.0);
        let image = items.iter().find_map(|i| match i {
            DisplayItem::Image { x, y, width, height, .. } => Some((*x, *y, *width, *height)),
            _ => None,
        });
        assert_eq!(image, Some((296.0, 4.0, 100.0, 50.0)));
        let (x, y) = text_at(&items, "some");
        assert!(x == 292.0 && y > 54.0, "{x} {y}");
        assert_eq!(text_at(&items, "plain").0, 0.0);
        assert!(text_at(&items, "one").1 < text_at(&items, "two").1);
    }

    #[test]
    fn css_table_cells_without_a_row_are_centred_and_sized() {
        let css = "body{margin:0} .i{display:inline-block;height:100px;vertical-align:top} .t{display:table;height:100%} .c{display:table-cell;vertical-align:middle} .box{width:30px;height:20px;background:#00ff00}";
        let html = "<html><body><div style='height:100px'><div class='i'><div class='t'><div class='c'><div class='box'></div></div></div></div><div class='i'><div class='t'><div class='c' style='width:80px'>label</div><div class='c'>next</div></div></div></div></body></html>";
        let items = render(html, css, 400.0);
        let (x, y) = items.iter().find_map(|i| match i {
            DisplayItem::Rectangle { x, y, width, height, .. } if (*width, *height) == (30.0, 20.0) => Some((*x, *y)),
            _ => None,
        }).expect("the box");
        assert_eq!((x, y), (0.0, 40.0));
        let (label_x, label_y) = text_at(&items, "label");
        assert_eq!(label_x, 30.0, "the second table sits beside the first");
        assert!((35.0..50.0).contains(&label_y), "{label_y}");
        assert_eq!(text_at(&items, "next").0, 110.0);
    }

    #[test]
    fn lists_get_markers_and_tables_get_columns() {
        let items = render("<html><body><ul><li>a</li><li>b</li></ul><ol><li>c</li><li>d</li></ol><table><tr><td>left</td><td>right</td></tr></table></body></html>", "", 600.0);
        let all = texts(&items);
        assert_eq!(all.iter().filter(|t| t.0 == "•").count(), 2);
        assert!(all.iter().any(|t| t.0 == "2."), "{all:?}");
        let (lx, ly) = text_at(&items, "left");
        let (rx, ry) = text_at(&items, "right");
        assert_eq!(ly, ry);
        assert!(rx > lx + 30.0);
    }

    #[test]
    fn links_keep_their_sentence_and_get_regions() {
        let items = render("<html><body><p>Go <a href='/x'>here</a> now</p></body></html>", "body{margin:0}", 600.0);
        let all = texts(&items);
        assert_eq!(all.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["Go", "here", "now"]);
        let link = items.iter().find_map(|i| match i {
            DisplayItem::Link { href, x, .. } => Some((href.clone(), *x)),
            _ => None,
        }).expect("link");
        assert_eq!(link, ("/x".to_string(), 3.0 * 8.0));
    }

    #[test]
    fn floats_sit_at_the_edges_and_text_wraps_beside_them() {
        let items = render("<html><body><div class='box'>B</div><p>aaa bbb ccc ddd</p><p class='c'>after</p></body></html>",
            "body{margin:0} p{margin:0} .box{float:right;width:100px;height:40px;background:#f00} .c{clear:both}", 200.0);
        let rects: Vec<(f32, f32)> = items.iter().filter_map(|i| match i {
            DisplayItem::Rectangle { x, y, color, .. } if color.rgba() == (255, 0, 0, 255) => Some((*x, *y)),
            _ => None,
        }).collect();
        assert_eq!(rects, [(100.0, 0.0)]);
        // 100px beside the float holds "aaa bbb ccc" (88px), not "ddd" too.
        let all = texts(&items);
        assert_eq!(all[1].0, "aaa bbb ccc", "{all:?}");
        assert_eq!(all[1].1, 0.0);
        let (_, after_y) = text_at(&items, "after");
        assert!(after_y >= 40.0, "cleared below the float: {after_y}");
    }

    #[test]
    fn absolute_boxes_use_the_nearest_positioned_ancestor() {
        let items = render("<html><body><div class='outer'><div><span class='tag'>X</span></div></div></body></html>",
            "body{margin:0} .outer{position:relative;margin-left:50px;margin-top:30px;width:200px;height:100px} .tag{position:absolute;right:10px;top:5px}", 400.0);
        let (x, y) = text_at(&items, "X");
        assert_eq!(x, 50.0 + 200.0 - 10.0 - 8.0);
        assert!((y - 35.0).abs() < 6.0, "{y}");
    }

    #[test]
    fn border_box_min_height_counts_padding() {
        let items = render("<html><body><a class='b' href='/x'>Login</a></body></html>",
            "body{margin:0} .b{display:inline-block;box-sizing:border-box;min-height:40px;padding:10px 24px;line-height:18px;background:#00f}", 400.0);
        let h = items.iter().find_map(|i| match i {
            DisplayItem::Rectangle { height, color, .. } if color.rgba() == (0, 0, 255, 255) => Some(*height),
            _ => None,
        }).expect("button");
        assert_eq!(h, 40.0);
    }

    #[test]
    fn block_level_anchors_are_links_over_their_box() {
        let items = render("<html><body><a href='/next' style='display:block;width:200px;height:40px'>go</a></body></html>", "body{margin:0}", 600.0);
        let link = items.iter().find_map(|i| match i {
            DisplayItem::Link { href, x, y, width, height } => Some((href.clone(), *x, *y, *width, *height)),
            _ => None,
        });
        assert_eq!(link, Some(("/next".to_string(), 0.0, 0.0, 200.0, 40.0)));
    }

    #[test]
    fn a_table_of_an_old_page_does_not_centre_its_text() {
        let left = |quirks: bool| {
            let items = computed::with_quirks(quirks, || render("<center><table width='300'><tr><td>a</td></tr></table></center>", "body { margin: 0 }", 400.0));
            items.iter().find_map(|i| if let DisplayItem::Text { x, .. } = i { Some(*x) } else { None }).expect("text")
        };
        assert!(left(true) + 100.0 < left(false), "{} {}", left(true), left(false));
    }

    #[test]
    fn a_cell_made_taller_by_its_row_clips_at_its_new_height() {
        let items = render("<table><tr><td id='a' style='overflow:hidden'>a</td><td style='height:80px'>b</td></tr></table>", "body { margin: 0 } td { padding: 0 }", 400.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::Clip { height, .. } if *height == 80.0)), "{items:?}");
    }

    #[test]
    fn a_table_grows_past_its_width_for_its_content() {
        let (list, ids) = laid_out(
            "<table id='t' style='float:right;width:200px;border:1px solid;padding:3px'><tr><td style='padding:0'><img id='i' width='250' height='30'></td></tr></table><p id='p' style='margin:0'>text</p>",
            "body { margin: 0 }",
            800.0,
        );
        let boxes = |id: &str| list.boxes.iter().find(|(node, _)| *node == ids[id]).expect(id).1;
        assert_eq!(boxes("t")[0], 800.0 - 262.0);
        assert_eq!(boxes("t")[2], 262.0);
        assert_eq!(boxes("i")[0], 800.0 - 262.0 + 6.0);
    }

    #[test]
    fn spare_table_width_goes_to_the_columns_without_one() {
        let (list, ids) = laid_out(
            "<table cellpadding='0' cellspacing='0' width='100%' style='padding:2px'><tr><td id='a' style='width:18px;padding-right:4px'>a</td><td id='b'>b</td><td id='c' style='text-align:right;padding-right:4px'><span id='s'>c</span></td></tr></table>",
            "body { margin: 0 }",
            400.0,
        );
        let boxes = |id: &str| list.boxes.iter().chain(&list.inline).find(|(node, _)| *node == ids[id]).expect(id).1;
        assert_eq!(boxes("a")[2], 22.0);
        let (cell, text) = (boxes("c"), boxes("s"));
        assert_eq!(cell[0] + cell[2], 398.0);
        assert_eq!(text[0] + text[2], 394.0);
    }

    #[test]
    fn transformed_boxes_hold_positioned_ones() {
        let (list, ids) = laid_out(
            "<body><div style='height:50px'></div><div style='transform:translateY(1px);height:40px;margin-left:20px'><i id='a' style='position:absolute;top:0;left:0;width:5px;height:5px'></i></div><div style='will-change:transform;height:40px'><i id='f' style='position:fixed;top:2px;left:3px;width:5px;height:5px'></i></div><span style='transform:scale(2)'><i id='s' style='position:absolute;top:0;left:0;width:5px;height:5px'></i></span></body>",
            "body { margin: 0 }",
            400.0,
        );
        let at = |id: &str| list.boxes.iter().find(|(node, _)| *node == ids[id]).map(|(_, b)| (b[0], b[1]));
        assert_eq!(at("a"), Some((20.0, 51.0)));
        assert_eq!(at("f"), Some((3.0, 92.0)));
        assert_eq!(at("s"), Some((0.0, 0.0)), "an inline box is not transformed");
    }

    #[test]
    fn background_sizes_may_touch_the_slash() {
        let shown = |css: &str| {
            let items = render("<a></a>", &format!("a {{ display: block; width: 36px; height: 36px; background: {css} }}"), 400.0);
            items.iter().filter(|i| matches!(i, DisplayItem::Background { .. })).map(|i| format!("{i:?}")).collect::<Vec<_>>()
        };
        let spaced = shown("no-repeat center / auto 36px url('/a.svg'), linear-gradient(red, blue)");
        assert_eq!(spaced.len(), 2, "{spaced:?}");
        assert_eq!(shown("no-repeat center/auto 36px url('/a.svg'), linear-gradient(red, blue)"), spaced);
    }

    #[test]
    fn rem_counts_the_root_font_size() {
        let (list, ids) = laid_out("<html><body><div id='a'></div></body></html>", "html{font-size:62.5%} #a{width:4rem;height:2.5rem}", 400.0);
        let a = list.element_boxes().iter().find(|(id, _)| *id == ids["a"]).unwrap().1;
        assert_eq!([a[2], a[3]], [40.0, 25.0]);
    }

    #[test]
    fn what_a_flex_item_cannot_give_up_the_others_do() {
        let html = "<html><body><div id='row'><div id='side'><i></i></div><div id='main'></div><div id='last'></div></div></body></html>";
        let css = "body{margin:0} #row{display:flex;width:1000px} i{display:block;width:250px;height:10px} #side{width:250px} #main{width:1000px;min-width:0} #last{width:250px;min-width:100px}";
        let (list, ids) = laid_out(html, css, 1000.0);
        let at = |id: &str| list.element_boxes().iter().find(|(node, _)| *node == ids[id]).unwrap().1;
        assert_eq!((at("side")[2], at("main")[2], at("last")[2]), (250.0, 600.0, 150.0));
    }

    #[test]
    fn absolute_boxes_without_an_inset_stay_at_their_place() {
        let html = "<html><body><div id='flex'><b id='a'></b><b id='b'></b></div><div id='pop'><p></p><button id='btn'></button><div id='menu'></div></div>\
            <div id='scroller'><p></p><section><b id='c'></b></section></div><p></p><b id='page'></b></body></html>";
        let css = "body{margin:0} p{margin:0;height:50px} b{position:absolute;display:block;width:10px;height:10px} #flex{display:flex;align-items:center;justify-content:center;position:relative;height:30px;width:100px} #b{left:4px}\
            #pop{position:relative;padding:5px;line-height:20px;width:300px} button{border:0;padding:0;width:40px;height:20px;vertical-align:top} #menu{position:absolute;right:0;width:80px;height:10px}\
            #scroller{position:relative;height:60px;border-top:2px solid} section{padding-top:3px} #c{right:0} #page{left:7px}";
        let (list, ids) = laid_out(html, css, 400.0);
        let at = |id: &str| list.element_boxes().iter().find(|(node, _)| *node == ids[id]).map(|b| [b.1[0], b.1[1]]).unwrap();
        assert_eq!(at("a"), [45.0, 10.0]);
        assert_eq!(at("b"), [4.0, 10.0]);
        let bottom = at("btn")[1] + 20.0;
        assert_eq!(at("btn"), [5.0, 85.0]);
        assert_eq!(at("menu"), [230.0, bottom]);
        assert_eq!(at("c"), [390.0, 110.0 + 2.0 + 50.0 + 3.0]);
        assert_eq!(at("page"), [7.0, 110.0 + 62.0 + 50.0]);
    }

    #[test]
    fn absolute_boxes_without_an_inset_are_sized_by_their_containing_block() {
        let html = "<html><body><div id='outer'><section><div id='fill'><i id='in'></i></div></section></div></body></html>";
        let css = "body{margin:0} #outer{position:relative;width:200px;height:0;padding-top:100px} section{width:50px} #fill{position:absolute;width:100%;height:100%} #in{display:block;height:50%}";
        let (list, ids) = laid_out(html, css, 400.0);
        let at = |id: &str| list.element_boxes().iter().find(|(node, _)| *node == ids[id]).map(|b| b.1).unwrap();
        assert_eq!(at("fill"), [0.0, 100.0, 200.0, 100.0]);
        assert_eq!(at("in"), [0.0, 100.0, 200.0, 50.0]);
    }

    #[test]
    fn absolute_boxes_stretch_and_centre_between_their_insets() {
        let html = "<html><body><div id='outer'><div id='fill'><i id='in'></i></div><div id='mid'></div><div id='fit'><p></p></div><button id='btn'>a</button></div></body></html>";
        let css = "body{margin:0} p{margin:0;height:20px} #outer{position:relative;width:200px;height:100px} #outer div{position:absolute;inset:10px} #fill{margin-top:5px;padding:5px} #in{display:block;height:100%} #mid{width:40px;height:30px;margin:auto} #fit{height:fit-content;margin:auto} #btn{position:absolute;left:0;right:0}";
        let (list, ids) = laid_out(html, css, 400.0);
        let at = |id: &str| list.element_boxes().iter().find(|(node, _)| *node == ids[id]).map(|b| b.1).unwrap();
        assert_eq!(at("fill"), [10.0, 15.0, 180.0, 75.0]);
        assert_eq!(at("in"), [15.0, 20.0, 170.0, 65.0]);
        assert_eq!(at("mid"), [80.0, 35.0, 40.0, 30.0]);
        assert_eq!(at("fit"), [10.0, 40.0, 180.0, 20.0]);
        assert!(at("btn")[2] < 60.0);
    }

    #[test]
    fn a_body_that_scrolls_the_window_is_no_container() {
        let (list, ids) = laid_out("<html><body><div id='app'></div></body></html>", "body{margin:0;overflow:auto} #app{position:absolute;inset:0}", 400.0);
        assert!(list.containers().is_empty() && ids.contains_key("app"));
    }

    #[test]
    fn loose_text_in_a_flex_box_moves_with_it_once() {
        let items = render("<html><body><div>word</div></body></html>", "body{margin:0} div{display:flex;height:20px;transform:translateY(40px)}", 400.0);
        let y = |items: &[DisplayItem]| texts(items).into_iter().find(|(text, _, _)| text == "word").unwrap().2;
        let still = render("<html><body><div>word</div></body></html>", "body{margin:0} div{display:flex;height:20px}", 400.0);
        assert_eq!(y(&items), y(&still) + 40.0);
        let turned = render("<html><body><div>word</div></body></html>", "body{margin:0} div{display:flex;height:20px;transform:translateY(40px) scale(2)}", 400.0);
        assert_eq!(turned.iter().filter(|i| matches!(i, DisplayItem::PushTransform { .. })).count(), 1);
    }

    #[test]
    fn a_stretched_field_keeps_its_text_in_its_middle() {
        let y = |css: &str| {
            let items = render("<html><body><div><input placeholder='go'></div></body></html>", &format!("body{{margin:0}} input{{border:0;padding:0;font-size:14px}} div{{height:40px;{css}}}"), 400.0);
            texts(&items).into_iter().find(|(text, _, _)| text == "go").unwrap().2
        };
        assert_eq!((y("display:flex"), y("display:grid;grid-template-rows:40px")), (13.0, 13.0));
    }

    #[test]
    fn resized_flex_items_place_their_content_again() {
        let html = "<html><body><div id='row'><div id='tall'></div><div id='mid'><i id='dot'></i></div><button id='b'><i id='icon'></i></button></div>\
            <div id='app'><header></header><main id='main'><section id='fill'><i id='foot'></i></section></main></div>\
            <div id='over'><i id='wide'></i></div></body></html>";
        let css = "body{margin:0} i{display:block;width:10px;height:10px;flex:none} #row{display:flex} #tall{width:10px;height:50px} #mid{display:flex;align-items:center} #b{border:0;padding:0}\
            #app{display:flex;flex-direction:column;height:300px} header{height:40px} main{flex:1;min-height:0;display:flex;flex-direction:column} #fill{flex:1;height:900px;min-height:0;display:flex;flex-direction:column;justify-content:flex-end}\
            #over{display:flex;justify-content:center;width:20px;margin-left:100px} #wide{width:40px}";
        let (list, ids) = laid_out(html, css, 400.0);
        let at = |id: &str| list.element_boxes().iter().find(|(node, _)| *node == ids[id]).unwrap().1;
        assert_eq!(at("mid")[3], 50.0);
        assert_eq!(at("dot")[1], 20.0);
        assert_eq!((at("b")[3], at("icon")[1]), (50.0, 20.0));
        assert_eq!((at("main")[1], at("main")[3]), (90.0, 260.0));
        assert_eq!(at("fill")[3], 260.0);
        assert_eq!(at("foot")[1], 340.0);
        assert_eq!(at("wide")[0], 90.0);
    }

    #[test]
    fn a_clipping_inline_block_sits_on_its_bottom_edge() {
        let heights = |css: &str| -> Vec<f32> {
            let (list, _) = laid_out("<div><span>x</span></div>", &format!("body{{margin:0}} div{{font-size:20px;line-height:25px}} span{{display:inline-block}} {css}"), 400.0);
            list.element_boxes().iter().map(|(_, b)| b[3]).collect()
        };
        assert!(!heights("").contains(&32.0));
        // Text 16 up and 4 down in a 25 px line: 2 px above it and 3 px below.
        assert!(heights("span{overflow:hidden}").contains(&32.0), "{:?}", heights("span{overflow:hidden}"));
    }

    #[test]
    fn rounded_boxes_clips_and_inline_svg_reach_the_display_list() {
        let items = render("<html><body><a class='pill' href='/l'>Go</a><div class='skip'>Skip me</div><svg viewBox='0 0 24 12' width='48'><path d='M0 0h24v12z'/></svg></body></html>",
            "body{margin:0} .pill{display:inline-block;border-radius:100px;background:#0b57d0;padding:4px} .skip{overflow:hidden;width:1px;height:1px}", 400.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::RoundedBox { radii, fill: Some(_), .. } if radii[0] > 0.0)));
        let clip = items.iter().position(|i| matches!(i, DisplayItem::Clip { width, height, .. } if *width == 1.0 && *height == 1.0)).expect("clip");
        let skip = items.iter().position(|i| matches!(i, DisplayItem::Text { content, .. } if content.contains("Skip"))).expect("text");
        let unclip = items.iter().position(|i| matches!(i, DisplayItem::Unclip)).expect("unclip");
        assert!(clip < skip && skip < unclip);
        let svg = items.iter().find_map(|i| match i {
            DisplayItem::Vector { markup, width, height, .. } => Some((markup.to_string(), *width, *height)),
            _ => None,
        }).expect("vector");
        assert!(svg.0.contains("viewBox=") && svg.0.contains("<path"), "{}", svg.0);
        assert_eq!((svg.1, svg.2), (48.0, 24.0));
    }

    fn words(items: &[DisplayItem]) -> Vec<String> {
        texts(items).into_iter().map(|(text, _, _)| text).collect()
    }

    #[test]
    fn list_items_are_numbered_in_their_style() {
        let items = render("<ol class=r><li>a<li value=9>b<li>c</ol><ol reversed><li>d<li>e</ol><ul><li>f</ul>", ".r { list-style: upper-roman } ul li::marker { content: '> '; color: #f00 }", 300.0);
        let shown = words(&items);
        for marker in ["I.", "IX.", "X.", "2.", "1.", "> "] {
            assert!(shown.iter().any(|t| t == marker), "{marker} in {shown:?}");
        }
        assert!(items.iter().any(|i| matches!(i, DisplayItem::Text { content, color, .. } if content == "> " && color.rgba().0 == 255)));
    }

    #[test]
    fn counters_number_generated_content_and_start_over_in_nested_scopes() {
        let css = ".l { counter-reset: n } .l > p::before { counter-increment: n; content: counters(n, '.') ' ' }";
        let shown = words(&render("<div class=l><p>a</p><p>b</p><div class=l><p>c</p></div><p>d</p></div>", css, 300.0)).join("|");
        assert_eq!(shown, "1|a|2|b|2.1|c|2.2|d");
    }

    #[test]
    fn kept_white_space_wraps_unless_it_is_pre() {
        let lines = |css: &str, text: &str| {
            let mut lines: Vec<(f32, String)> = Vec::new();
            for (word, _, y) in texts(&render(&format!("<div>{text}</div>"), &format!("body {{ margin: 0 }} div {{ width: 60px; font-size: 10px; {css} }}"), 300.0)) {
                match lines.last_mut() {
                    Some((at, line)) if *at == y => line.push_str(&word),
                    _ => lines.push((y, word)),
                }
            }
            lines.into_iter().map(|(_, line)| line).collect::<Vec<_>>()
        };
        assert_eq!(lines("white-space: pre-wrap", "one  two three\nfour"), ["one  two", "three", "four"]);
        assert_eq!(lines("white-space: pre-wrap", "  a b "), ["  a b"]);
        assert_eq!(lines("white-space: pre", "one  two three\nfour"), ["one  two three", "four"]);
        assert_eq!(lines("white-space: pre-line", " one   two three\n four"), ["one two", "three", "four"]);
        assert_eq!(lines("white-space: pre-wrap; text-wrap: nowrap", "one two three four"), ["one two three four"]);
        assert_eq!(lines("white-space: pre; white-space: normal", "one two\nthree"), ["one two", "three"]);
    }

    #[test]
    fn a_flex_item_takes_its_z_index_without_a_position() {
        let order = |css: &str| texts(&render("<div><b>over</b><i>shade</i></div>", &format!("div {{ {css} }} b {{ z-index: 1 }} i {{ position: absolute; inset: 0 }}"), 300.0)).into_iter().map(|(text, ..)| text).collect::<Vec<_>>();
        assert_eq!(order("position: relative; display: flex"), ["shade", "over"]);
        assert_eq!(order("position: relative"), ["over", "shade"]);
    }

    #[test]
    fn layers_are_ordered_over_the_whole_stacking_context() {
        let order = |html: &str, css: &str| texts(&render(html, &format!("body {{ margin: 0 }} {css}"), 300.0)).into_iter().map(|(text, ..)| text).collect::<Vec<_>>().join(" ");
        let menu = "<nav><div><b>menu</b></div></nav><main>page</main>";
        assert_eq!(order(menu, "div { position: relative; z-index: 9 }"), "page menu", "a level reaches out of its parent");
        assert_eq!(order(menu, "div { position: relative } b { position: absolute }"), "page menu");
        assert_eq!(order(menu, "nav { opacity: 0.5 } div { position: relative; z-index: 9 } main { position: relative; z-index: 1 }"), "menu page", "but not out of its context");
        assert_eq!(order(menu, "nav { background: #fff } div { position: relative; z-index: -1 } main { position: relative; z-index: -2 }"), "page menu");
        let hero = "<div><i>shade</i><b>title</b></div>";
        assert_eq!(order(hero, "i { position: absolute; inset: 0 } b { position: relative; display: block }"), "shade title", "equal levels go by the document");
        assert_eq!(order("<div><b>title</b><i>shade</i></div>", "i { position: absolute; inset: 0 } b { position: relative; display: block }"), "title shade");
    }

    #[test]
    fn a_layer_keeps_the_overflow_of_the_boxes_around_it() {
        let items = render("<div><p><b>in</b></p></div>", "div { overflow: hidden; height: 20px } p { margin: 0 } b { position: relative; z-index: 3; display: block }", 300.0);
        let at = items.iter().position(|item| matches!(item, DisplayItem::Text { content, .. } if content == "in")).unwrap();
        let depth = |items: &[DisplayItem]| items.iter().map(|item| match item { DisplayItem::Clip { .. } => 1, DisplayItem::Unclip => -1, _ => 0 }).sum::<i32>();
        assert_eq!((depth(&items[..at]), depth(&items)), (1, 0));
    }

    #[test]
    fn underlines_do_not_enter_boxes_of_their_own() {
        let underlined = |css: &str| render("<a href=x><span>text</span></a>", css, 300.0).iter().any(|item| matches!(item, DisplayItem::Rectangle { .. }));
        assert!(underlined("") && underlined("span { display: inline-block; text-decoration: underline }"));
        for css in ["display: inline-block", "position: absolute", "float: left"] {
            assert!(!underlined(&format!("span {{ {css} }}")), "{css}");
        }
        assert!(underlined("a { display: inline-block }"));
    }

    #[test]
    fn long_text_ends_in_an_ellipsis() {
        let css = "p { width: 60px; overflow: hidden; white-space: nowrap; text-overflow: ellipsis } div { width: 60px; overflow: hidden; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2 }";
        let shown = words(&render("<p>one two three four five</p><div>one two three four five six seven eight</div>", css, 300.0));
        assert_eq!(shown.len(), 3, "{shown:?}");
        assert!(shown[0].ends_with('…') && !shown[1].ends_with('…') && shown[2].ends_with('…'), "{shown:?}");
    }

    #[test]
    fn indents_and_letter_spacing_move_text() {
        let items = render("<p>first</p><div>wide</div><span>wide</span>", "body { margin: 0 } p { text-indent: 20px } div { letter-spacing: 5px; float: left }", 300.0);
        assert_eq!(text_at(&items, "first").0, 20.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::Text { style, .. } if style.tracking == 5.0)));
        assert!(text_at(&render("<p>gone</p>", "p { text-indent: -999px }", 300.0), "gone").0 < -900.0);
    }

    #[test]
    fn a_float_inside_an_inline_element_floats_in_the_block() {
        let items = render("<div><span>text<b>right</b></span></div>", "body { margin: 0 } b { float: right; width: 50px }", 300.0);
        assert_eq!(text_at(&items, "right").0, 250.0);
        assert_eq!(text_at(&items, "text").0, 0.0);
    }

    #[test]
    fn a_cleared_block_starts_at_the_floats_bottom_whatever_its_margin() {
        let items = render("<i></i><p>below</p>", "body { margin: 0 } i { float: left; width: 20px; height: 40px } p { clear: both; margin: 10px 0; background: #123456 }", 300.0);
        assert!(items.iter().any(|i| matches!(i, DisplayItem::Rectangle { y, .. } if *y == 40.0)));
    }

    #[test]
    fn cells_span_rows_and_columns() {
        let css = "body { margin: 0 } table { border-collapse: collapse } td { padding: 0; width: 50px; height: 20px; border: 1px solid #000 }";
        let items = render("<table><tr><td rowspan=2>a<td colspan=2>b<tr><td>c<td>d</table>", css, 400.0);
        let (a, b, c, d) = (text_at(&items, "a"), text_at(&items, "b"), text_at(&items, "c"), text_at(&items, "d"));
        assert!(c.0 == b.0 && d.0 > c.0 + 49.0, "c starts under b: {b:?} {c:?} {d:?}");
        assert!(a.1 > b.1 && a.1 < c.1, "a sits between the rows it spans");
        // One line between neighbours: the left border of b's column is drawn once.
        let bars = items.iter().filter(|i| matches!(i, DisplayItem::Rectangle { width, x, .. } if *width == 1.0 && *x > 40.0 && *x < 60.0)).count();
        assert_eq!(bars, 2, "b's and c's left borders");
    }

    #[test]
    fn columns_share_the_lines_evenly() {
        let items = render("<div><p>a</p><p>b</p><p>c</p><p>d</p></div>", "body, p { margin: 0 } div { columns: 2; column-gap: 20px }", 220.0);
        assert_eq!(text_at(&items, "b").0, 0.0);
        assert_eq!((text_at(&items, "c").0, text_at(&items, "c").1), (120.0, text_at(&items, "a").1));
    }

    #[test]
    fn a_clip_path_wraps_the_whole_box() {
        let items = render("<div>x</div>", "body { margin: 0 } div { width: 100px; height: 50px; background: #123456; clip-path: polygon(50% 0, 100% 100%, 0 100%) }", 300.0);
        let clip = items.iter().position(|i| matches!(i, DisplayItem::ClipPath { points } if points[..] == [(50.0, 0.0), (100.0, 50.0), (0.0, 50.0)])).expect("the clip");
        assert!(matches!(items[clip + 1], DisplayItem::Rectangle { .. }), "the background is inside it");
        assert!(matches!(items.last(), Some(DisplayItem::Unclip)));
    }

    #[test]
    fn a_legend_sits_in_the_top_border() {
        let items = render("<fieldset><legend>Title</legend>body</fieldset>", "body { margin: 0; font: 16px/20px serif }", 300.0);
        let tops: Vec<(f32, f32)> = items.iter().filter_map(|i| match i { DisplayItem::Rectangle { y, height, width, .. } if *height == 2.0 && *width > 2.0 => Some((*y, *width)), _ => None }).collect();
        assert_eq!(tops.len(), 3, "two parts of the top border and the bottom one: {tops:?}");
        assert_eq!(tops[0].0, 9.0);
        assert!(text_at(&items, "body").1 > text_at(&items, "Title").1 + 19.0);
    }

    #[test]
    fn a_flex_item_with_a_width_shrinks_to_its_content() {
        let (list, _) = laid_out("<div style='display:flex;width:200px'><div id='a' style='width:100%;height:9px'>ab</div><div id='b' style='width:50px;height:9px;flex-shrink:0'></div></div><div style='display:flex;width:60px'><div style='width:90px;min-width:80px;height:7px'></div></div>", "", 400.0);
        let widths = |height: f32| list.element_boxes().iter().filter(|(_, b)| b[3] == height).map(|(_, b)| b[2]).collect::<Vec<_>>();
        assert_eq!(widths(9.0), [200.0, 150.0, 50.0]);
        assert_eq!(widths(7.0), [60.0, 80.0]);
    }

    #[test]
    fn margins_collapse_through_a_box_with_only_empty_boxes() {
        let (list, _) = laid_out("<div style='margin:24px 0'><div></div></div><div style='height:9px'></div>", "", 400.0);
        let top = list.element_boxes().iter().find(|(_, b)| b[3] == 9.0).unwrap().1[1];
        let (plain, _) = laid_out("<div style='margin:24px 0'></div><div style='height:9px'></div>", "", 400.0);
        assert_eq!(top, plain.element_boxes().iter().find(|(_, b)| b[3] == 9.0).unwrap().1[1]);
    }

    #[test]
    fn a_transform_origin_may_name_a_depth() {
        let (list, _) = laid_out("<div style='width:10px;height:10px;transform:rotate(45deg);transform-origin:top left 0'></div><div style='transform:scale(2);transform-origin:50% 50% 0'>a</div>", "", 400.0);
        assert!(!list.items().is_empty());
    }

    #[test]
    fn preformatted_text_keeps_lines() {
        let items = render("<html><body><pre>a  b\n  c</pre></body></html>", "", 600.0);
        let all = texts(&items);
        assert_eq!(all[0].0, "a  b");
        assert_eq!(all[1].0, "  c");
    }
}
