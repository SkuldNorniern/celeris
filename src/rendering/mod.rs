use crate::css::style::StyledNode;
use std::collections::HashMap;
use std::error::Error;

pub mod linebreak;
pub mod transform;
pub(crate) mod animation;
mod background;
pub mod computed;
pub mod flow;
pub mod layout;
pub mod painter;
mod pins;
mod resolved;
mod stacking;
pub(crate) mod vector;
mod grid;
pub mod shadow;
pub(crate) mod widths;


use std::sync::Arc;

/// How wide text is when drawn. The embedder that paints the page knows its
/// fonts; giving layout the same measurements keeps placement and painting
/// in step. Called from the thread that lays the page out.
pub trait TextMeasure: Send + Sync {
    /// Width of `text` in pixels at `font_size`.
    fn width(&self, text: &str, font_size: f32) -> f32;

    /// Embedders can use the same family and weight as their painter.
    fn width_styled(&self, text: &str, style: &TextStyle) -> f32 {
        self.width(text, style.size)
    }

    /// The vertical metrics of the style's font.
    fn font_line(&self, style: &TextStyle) -> FontLine {
        FontLine::estimated(style.size)
    }

    /// Takes a font a page brought, a whole TrueType or OpenType file, to measure and draw the
    /// family `name` with from now on. The style's families then hold that name, and
    /// [`crate::fonts::pieces`] tells what to draw in it. Called on another thread than the
    /// page's. Without an answer of `true` the page's text stays in the embedder's fonts.
    fn add_font(&self, name: &str, data: Vec<u8>) -> bool {
        let _ = (name, data);
        false
    }

    /// Drops a font of [`add_font`](Self::add_font) that no page has any more.
    fn remove_font(&self, name: &str) {
        let _ = name;
    }
}

/// How far a font reaches above and below the baseline, and how high its lines are when the page
/// does not say (`line-height: normal`), in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontLine {
    pub ascent: f32,
    pub descent: f32,
    pub height: f32,
}

impl FontLine {
    pub fn estimated(size: f32) -> Self {
        Self { ascent: size * 0.8, descent: size * 0.2, height: size * 1.2 }
    }
}

/// Font settings shared by layout and the embedder's text painter.
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    pub families: std::sync::Arc<[String]>,
    pub size: f32,
    pub weight: u16,
    pub line_height: f32,
    pub italic: bool,
    /// Extra room after each character (`letter-spacing`).
    pub tracking: f32,
}

impl From<&layout::ComputedStyle> for TextStyle {
    fn from(style: &layout::ComputedStyle) -> Self {
        use layout::{FontWeight, LineHeight};
        Self {
            families: style.font_family.clone().into(),
            size: style.font_size,
            weight: match style.font_weight {
                FontWeight::Bold | FontWeight::Bolder => 700,
                FontWeight::Lighter => 300,
                FontWeight::Number(n) => n,
                FontWeight::Normal => 400,
            },
            line_height: match style.line_height {
                LineHeight::Normal => style.font_size * 1.5,
                LineHeight::Number(n) => style.font_size * n,
                LineHeight::Length(h) => h,
            },
            italic: false,
            tracking: 0.0,
        }
    }
}

/// A guess from character count, for when nothing better is given.
pub struct EstimatedMeasure;

impl TextMeasure for EstimatedMeasure {
    fn width(&self, text: &str, font_size: f32) -> f32 {
        text.chars().count() as f32 * font_size * 0.55
    }
}

pub fn estimated_measure() -> Arc<dyn TextMeasure> {
    Arc::new(EstimatedMeasure)
}

pub struct Renderer {
    headless: bool,
    layout_engine: layout::LayoutEngine,
    painter: Painter,
}

struct Painter {
    headless: bool,
    // Add rendering backend specific fields
}

#[derive(Debug, Clone)]
pub struct DisplayList {
    items: Vec<DisplayItem>,
    /// Where DOM elements are, in paint order: the last region under a point is
    /// the element a click there is on.
    hits: Vec<HitRegion>,
    /// The clip rectangle (x, y, width, height) the regions being added sit in, if any.
    hit_clip: Option<(f32, f32, f32, f32)>,
    /// The border boxes of the DOM elements laid out, in paint order, one per
    /// line or fragment an element occupies (unclipped).
    boxes: Vec<(usize, [f32; 4])>,
    /// Where the text of inline elements is, which have no box of their own.
    inline: Vec<(usize, [f32; 4])>,
    /// The overflow containers laid out, outer ones before the boxes inside them.
    containers: Vec<ScrollContainer>,
    /// The text runs laid out, for caret and selection geometry (see [`TextRun`]).
    text_runs: Vec<TextRun>,
    /// The transform in effect for each text run (parallel to `text_runs`), if any.
    run_transforms: Vec<Option<[f32; 6]>>,
    /// The composed transforms of the open `PushTransform` groups, innermost last.
    transforms: Vec<[f32; 6]>,
    /// The boxes that keep their place on screen while the document scrolls.
    pins: Vec<pins::Pin>,
    /// Whether a pinned box is being added, and whether it is a fixed one.
    pinning: bool,
    in_fixed: bool,
    /// The border widths and the padding (top, right, bottom, left) of the elements that have any.
    edges: HashMap<usize, [f32; 8]>,
    /// How far down the page's boxes reach.
    extent: f32,
    /// The top and bottom of the box around the one being added, and of the overflow container it scrolls in.
    within: (f32, f32),
    port: Option<(f32, f32)>,
    /// The colour painted behind the whole page, if it sets one.
    canvas: Option<Color>,
}

/// A run of text of one DOM text node (or one text field's value): the page position of its
/// first character, the x of every character boundary (`boundaries[i]` is the left edge of the
/// character at `start + i`, and the last is the right edge of the run), and its line box.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    pub node: usize,
    /// The character offset in the node's text of the run's first character.
    pub start: usize,
    pub x: f32,
    pub y: f32,
    pub height: f32,
    pub boundaries: Vec<f32>,
}

/// A box that scrolls its content: its border box and the height its content reaches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollContainer {
    pub node: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub content_height: f32,
}

/// A region of the page that belongs to one DOM node.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitRegion {
    pub node: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// The transform in effect where the region was added (layout space to window px), if any:
    /// `(x, y, width, height)` are in layout space, and a point is tested after its inverse.
    pub transform: Option<[f32; 6]>,
}

#[derive(Debug, Clone)]
pub enum DisplayItem {
    Text {
        content: String,
        x: f32,
        y: f32,
        color: Color,
        style: Arc<TextStyle>,
    },
    Rectangle {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
    },
    Image {
        url: String,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        alt: String,
        /// The encoded file once it has loaded; the painter decodes it.
        data: Option<Arc<[u8]>>,
    },
    /// The picture of a player of the embedder's [`MediaBackend`](crate::media::MediaBackend).
    Video {
        player: u64,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    /// A `<canvas>`, with its pixels as they are when the list is asked for.
    Canvas {
        node: usize,
        pixels: Option<Arc<crate::canvas::Pixels>>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    Button {
        text: String,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    /// A box with rounded corners: optional fill, then a border of one width.
    RoundedBox {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        /// Top left, top right, bottom right, bottom left.
        radii: [f32; 4],
        fill: Option<Color>,
        border: f32,
        border_color: Color,
    },
    /// One background layer: `tile` (x, y, width, height, relative to the box) filled with
    /// `fill` and repeated along x and y as `repeat` says, cut to the box and its corners.
    Background {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radii: [f32; 4],
        tile: [f32; 4],
        repeat: [bool; 2],
        fill: BackgroundFill,
    },
    /// The shadow of a box: outside it, or inside its edges when `inset`. The rectangle is the
    /// box itself; the shadow is moved by `offset` and grown by `spread`.
    Shadow {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radii: [f32; 4],
        offset: (f32, f32),
        blur: f32,
        spread: f32,
        color: Color,
        inset: bool,
    },
    /// Like `Clip`, with rounded corners. Ends with `Unclip` too.
    ClipRound {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radii: [f32; 4],
    },
    /// Like `Clip`, inside a closed shape of straight sides. Ends with `Unclip` too.
    ClipPath {
        points: Arc<[(f32, f32)]>,
    },
    /// Vector artwork (an inline `<svg>`), with `currentColor` as `color`.
    /// An image's shape painted in `color`: `mask-image` on a box with a background.
    Mask {
        url: String,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
        data: Option<Arc<[u8]>>,
    },
    Vector {
        markup: Arc<str>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
    },
    /// Items until the matching `Unclip` only show inside this rectangle.
    Clip {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    Unclip,
    /// Starts a transformed group: the items up to the matching `PopTransform` are drawn under
    /// `matrix`, a 2D affine `[a, b, c, d, e, f]` mapping `(x, y)` to `(a*x + c*y + e, b*x + d*y + f)`.
    /// Coordinates inside the group are the layout's (window px, transform-origin folded in), and the
    /// matrix is relative to the enclosing group: a point `p` of the group is drawn at
    /// `enclosing(matrix(p))`. Groups nest; the innermost one is popped first.
    PushTransform { matrix: [f32; 6] },
    /// Ends the innermost transformed group started by `PushTransform`.
    PopTransform,
    /// Items up to the matching `PopOpacity` show at `opacity` (0 to 1), times that of the groups
    /// around this one. At 0 none of them paint, but links and controls still work.
    PushOpacity { opacity: f32 },
    PopOpacity,
    /// Where a link's text is; clicking there follows `href`, which is as
    /// written in the page (relative URLs are the embedder's to resolve).
    Link {
        href: String,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    /// Where a form control is, for the embedder to let the user use it
    /// (see [`crate::Browser::activate`]). Paints nothing.
    Control {
        node: usize,
        kind: ControlKind,
        /// The current value of a text field.
        value: String,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
}

/// What fills a background tile.
#[derive(Debug, Clone)]
pub enum BackgroundFill {
    Image {
        url: String,
        data: Option<Arc<[u8]>>,
        opacity: f32,
    },
    Gradient(Arc<Gradient>),
}

/// A gradient with every length resolved, relative to its tile.
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub shape: GradientShape,
    /// Places from 0 to 1 in rising order, with their colours. They mix premultiplied.
    pub stops: Vec<(f32, Color)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GradientShape {
    Linear { start: (f32, f32), end: (f32, f32) },
    Radial { center: (f32, f32), radius: (f32, f32) },
    /// One turn, clockwise. `from` is in radians from the top.
    Conic { center: (f32, f32), from: f32 },
}

/// What a form control does when used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
    /// One line of text (`text`, `search`, `email`, `url`, `tel`, `number`).
    Text,
    Password,
    /// Several lines (`<textarea>`).
    TextArea,
    Checkbox,
    Radio,
    /// `<input type=button>` / `<button type=button>`: only its click event.
    Button,
    /// Submits its form.
    Submit,
    /// `<select>`.
    Select,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl Renderer {
    pub fn new(headless: bool) -> Result<Self, Box<dyn Error>> {
        // Default viewport size - needed for layout calculations even in headless mode
        // In headless mode, this is a reasonable default for text extraction and layout
        // The viewport can be changed via set_viewport_size() if needed
        const DEFAULT_VIEWPORT_WIDTH: u32 = 800;
        const DEFAULT_VIEWPORT_HEIGHT: u32 = 600;
        
        Ok(Self {
            headless,
            layout_engine: layout::LayoutEngine::new(DEFAULT_VIEWPORT_WIDTH, DEFAULT_VIEWPORT_HEIGHT),
            painter: Painter::new(headless)?,
        })
    }
    
    pub fn set_viewport_size(&mut self, width: u32, height: u32) {
        self.layout_engine.set_viewport_size(width, height);
    }

    pub fn set_text_measure(&mut self, measure: Arc<dyn TextMeasure>) {
        self.layout_engine.set_text_measure(measure);
    }

    pub fn layout(&mut self, styled_node: &StyledNode) -> DisplayList {
        self.layout_engine.compute_layout(styled_node)
    }
    

    pub fn paint(&mut self, display_list: &DisplayList) -> Result<(), Box<dyn Error>> {
        self.painter.paint(display_list)
    }

    /// Lays out a document for the current viewport.
    pub fn layout_document(
        &self,
        root: &crate::dom::Node,
        styles: &crate::css::style::StyleEngine,
        images: &flow::ImageSizes,
        frames: &flow::Frames,
    ) -> DisplayList {
        let viewport = (self.layout_engine.viewport_width(), self.layout_engine.viewport_height());
        layout_page(root, styles, images, frames, self.layout_engine.measure(), viewport, false, &HashMap::new(), &mut HashMap::new(), None, &shadow::Names::new()).0
    }

    /// The text measure layout uses, shared so a layout service can lay out with it too.
    pub fn measure_handle(&self) -> Arc<dyn TextMeasure> {
        self.layout_engine.measure_handle()
    }
}

/// Layout passes at most when container queries keep changing the sizes they read.
const MAX_CONTAINER_PASSES: usize = 3;

/// The query containers of a layout: each element whose `container-type` is set, with its
/// `container-name` and its laid-out box (border box, in CSS pixels).
fn container_sizes(
    cascade: &crate::css::style::Cascade,
    list: &DisplayList,
) -> HashMap<usize, crate::css::container::ContainerBox> {
    use crate::css::values::Value;
    let mut boxes: HashMap<usize, [f32; 4]> = HashMap::new();
    for (node, rect) in list.element_boxes() {
        boxes.entry(*node).or_insert(*rect);
    }
    let mut sizes = HashMap::new();
    for (node, declarations) in cascade {
        let mut kind = None;
        let mut name = None;
        for declaration in declarations.iter() {
            let value = match &declaration.value {
                Value::Keyword(word) => Some(word.clone()),
                Value::String(text) => Some(text.clone()),
                _ => None,
            };
            match (declaration.property.as_str(), value) {
                ("container-type", Some(value)) => kind = Some(value),
                ("container-name", Some(value)) => name = Some(value),
                _ => {}
            }
        }
        let queries_height = match kind.as_deref() {
            Some("size") => true,
            Some("inline-size") => false,
            _ => continue,
        };
        let Some(rect) = boxes.get(node) else { continue };
        let name = name.and_then(|n| n.split_whitespace().next().map(str::to_string)).filter(|n| n != "none");
        sizes.insert(*node, crate::css::container::ContainerBox { name, queries_height, width: rect[2], height: if queries_height { rect[3] } else { 0.0 } });
    }
    sizes
}

/// Lays out a document for a viewport of `(width, height)` pixels.
pub fn layout_page(
    root: &crate::dom::Node,
    styles: &crate::css::style::StyleEngine,
    images: &flow::ImageSizes,
    frames: &flow::Frames,
    measure: &dyn TextMeasure,
    (width, height): (u32, u32),
    dark: bool,
    scrolls: &HashMap<usize, f32>,
    sizes: &mut HashMap<usize, crate::css::container::ContainerBox>,
    known: Option<crate::css::style::Cascade>,
    scopes: &shadow::Names,
) -> (DisplayList, crate::css::style::Cascade) {
    let viewport = computed::Viewport { width: width as f32, height: height as f32 };
    let media = crate::css::style::Media { width: viewport.width, height: viewport.height, dark };
    let composed = crate::script::profile::part(crate::script::profile::COMPOSE, || shadow::compose(root, scopes));
    let root: &crate::dom::Node = &composed;
    let style = |sizes: &HashMap<usize, crate::css::container::ContainerBox>| {
        let cascading = crate::script::profile::enabled().then(std::time::Instant::now);
        let cascade = styles.cascade_sized(root, &media, sizes);
        if let Some(cascading) = cascading {
            crate::script::profile::record(crate::script::profile::CASCADE, cascading.elapsed());
        }
        cascade
    };
    let place = |cascade: &crate::css::style::Cascade| flow::layout(root, cascade, measure, viewport, images, frames, scrolls);
    let mut cascade = known.unwrap_or_else(|| style(sizes));
    let mut list = place(&cascade);
    // Container queries: a layout gives each query container its size, which can change which
    // `@container` rules apply, so the page is laid out again until its styles settle.
    if styles.has_container_rules() {
        for _ in 0..MAX_CONTAINER_PASSES {
            let next = container_sizes(&cascade, &list);
            if next == *sizes {
                break;
            }
            *sizes = next;
            let restyled = style(sizes);
            if restyled == cascade {
                break;
            }
            cascade = restyled;
            list = place(&cascade);
        }
    }
    (list, cascade)
}

/// A page's layout, shared by the browser and the page's script host. Geometry
/// reads lay the page out again first when the page changed since the last
/// layout, so a script that mutates and then measures sees the new geometry.
pub struct LayoutService {
    pub root: std::rc::Rc<std::cell::RefCell<crate::dom::Node>>,
    pub styles: std::cell::RefCell<crate::css::style::StyleEngine>,
    pub images: std::cell::RefCell<flow::ImageSizes>,
    /// `<img>` elements whose source a script set, with that source.
    /// With whether another site's image is asked for so that the page may read it.
    pub image_changes: std::cell::RefCell<Vec<(usize, String, bool)>>,
    pub frames: std::cell::RefCell<flow::Frames>,
    measure: std::cell::RefCell<Arc<dyn TextMeasure>>,
    pub(crate) fonts: std::rc::Rc<crate::fonts::PageFonts>,
    viewport: std::cell::Cell<(u32, u32)>,
    dirty: std::cell::Cell<bool>,
    current: std::cell::RefCell<Option<DisplayList>>,
    /// The declarations that applied to each element in the last layout.
    cascade: std::cell::RefCell<crate::css::style::Cascade>,
    /// The scroll offset (y, in page pixels) of each overflow container, by element.
    scrolls: std::cell::RefCell<HashMap<usize, f32>>,
    /// The focused text field's caret (node, character offset), set by the browser.
    field_caret: std::cell::Cell<Option<(usize, usize)>>,
    /// The nodes whose text cannot be selected (`user-select: none`, buttons).
    unselectable: std::cell::RefCell<std::collections::HashSet<usize>>,
    /// The horizontal scroll of each text field, kept between layouts.
    field_scrolls: std::cell::RefCell<HashMap<usize, f32>>,
    kept: std::cell::RefCell<flow::Kept>,
    /// The `value` attribute of each text field whose value was typed or set by script. From then
    /// on the element's attribute holds that value, which is what is painted, and the page's own
    /// attribute lives here: writing it no longer changes what the field shows.
    pub(crate) field_defaults: std::cell::RefCell<HashMap<usize, Option<String>>>,
    /// The controls the page gave a message of its own.
    messaged: std::cell::RefCell<std::collections::HashSet<usize>>,
    /// The page's own sheets, in document order.
    sheets: std::cell::RefCell<Vec<SheetEntry>>,
    /// A script changed a sheet's rules since `styles` was built.
    sheets_edited: std::cell::Cell<bool>,
    /// The text of the stylesheet links inserted after load, by element.
    link_texts: std::cell::RefCell<std::collections::HashMap<usize, String>>,
    /// The `media` of the sheets the rules were last built from, by element.
    sheet_media: std::cell::RefCell<HashMap<usize, String>>,
    /// The document's scroll offset, in page pixels, kept within the page.
    scroll: std::cell::Cell<(f32, f32)>,
    /// The overflow containers scrolled since the page was last told.
    pub(crate) scrolled: std::cell::RefCell<Vec<usize>>,
    /// The border widths and the padding of the elements that have any, in the current layout.
    edges: std::cell::RefCell<HashMap<usize, [f32; 8]>>,
    /// How many layouts there have been.
    layouts: std::cell::Cell<u64>,
    /// The page zoom: layout runs at the viewport divided by this, and the display list is scaled by it.
    zoom: std::cell::Cell<f32>,
    /// The page has no doctype or an old one.
    quirks: std::cell::Cell<bool>,
    /// Whether the page prefers a dark colour scheme.
    dark: std::cell::Cell<bool>,
    /// The sheets the page and its shadow roots adopted, each as one text, after their own.
    adopted: std::cell::RefCell<Vec<Adopted>>,
    /// The adopted sheets changed since `styles` was built.
    adopted_changed: std::cell::Cell<bool>,
    scopes: std::cell::RefCell<shadow::Names>,
    /// What `styles` was built from.
    built_from: std::cell::RefCell<Vec<String>>,
    /// Whether the page had a shadow root then.
    shadowed: std::cell::Cell<bool>,
    /// The border box of each element in the current layout (the union of its fragments).
    element_index: std::cell::RefCell<ElementIndex>,
    /// Whether `cascade` matches the page as it is now. A change clears it; a restyle or a layout sets it.
    style_fresh: std::cell::Cell<bool>,
    /// The computed styles asked for since `cascade` was made.
    resolved: std::cell::RefCell<HashMap<usize, resolved::Resolved>>,
    /// The query container sizes of the last layout, which a restyle reuses.
    container_sizes: std::cell::RefCell<HashMap<usize, crate::css::container::ContainerBox>>,
    motion: std::cell::RefCell<animation::Motion>,
    /// An animation has something new to show.
    motion_due: std::cell::Cell<bool>,
    /// When the next step of an animation may be laid out, in milliseconds since `started`.
    motion_next: std::cell::Cell<f64>,
    motion_told: std::cell::Cell<f64>,
    started: std::time::Instant,
}

/// One of the page's own stylesheets: the `<style>` or `<link>` element it
/// came from, the text it is keyed by (the style's text, or the link's href),
/// and its rules.
#[derive(Clone)]
pub struct SheetEntry {
    pub owner: usize,
    pub key: String,
    pub rules: Vec<crate::css::rules::Rule>,
    /// The shadow root it is in.
    pub scope: Option<usize>,
    /// A script changed the rules, which the text no longer tells.
    pub edited: bool,
    /// Its file did not come.
    pub failed: bool,
}

/// A `<style>` or stylesheet link of the page: its text or address, and the `media` it is for.
struct SheetNode {
    owner: usize,
    key: String,
    is_style: bool,
    scope: Option<usize>,
    media: Option<String>,
}

fn sheet_media(node: &crate::dom::Node) -> Option<String> {
    if node.is_element("link") && node.get_attribute("disabled").is_some() {
        return Some("not all".into());
    }
    node.get_attribute("media").map(str::trim).filter(|media| !media.is_empty() && !media.eq_ignore_ascii_case("all")).map(str::to_string)
}

/// What a document (`None`) or a shadow root adopted.
struct Adopted {
    scope: Option<usize>,
    text: String,
    rules: std::rc::Rc<Vec<crate::css::rules::Rule>>,
}

/// A CSSOM change to a sheet's top-level rules.
pub enum SheetEdit<'a> {
    Insert(usize, &'a str),
    Delete(usize),
    Replace(usize, &'a str),
}

/// Parses CSS text into its rules (none if the parser fails).
pub(crate) fn parse_css(text: &str) -> Vec<crate::css::rules::Rule> {
    let mut parser = crate::css::parser::CssParser::new(text.to_string());
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parser.parse())) {
        Ok(parsed) => parsed.rules().to_vec(),
        Err(_) => Vec::new(),
    }
}

/// The `<style>` elements (keyed by their text) and `<link rel=stylesheet>`
/// elements (keyed by their href) under `node`, in document order.
fn collect_sheet_nodes(node: &crate::dom::Node, scope: Option<usize>, out: &mut Vec<SheetNode>) {
    if node.is_element("template") {
        return;
    }
    let scope = if node.is_element(shadow::SHADOW_ROOT_TAG) { Some(node.id()) } else { scope };
    if let crate::dom::NodeType::Element { tag_name, attributes, .. } = node.node_type() {
        if tag_name.eq_ignore_ascii_case("style") {
            let text: String = node
                .children()
                .iter()
                .filter_map(|child| match child.node_type() {
                    crate::dom::NodeType::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            out.push(SheetNode { owner: node.id(), key: text, is_style: true, scope, media: sheet_media(node) });
        } else if tag_name.eq_ignore_ascii_case("link") {
            let stylesheet = attributes.iter().any(|a| {
                a.name.eq_ignore_ascii_case("rel")
                    && a.value.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("stylesheet"))
            });
            if let Some(href) = attributes.iter().find(|a| a.name.eq_ignore_ascii_case("href")).filter(|_| stylesheet) {
                out.push(SheetNode { owner: node.id(), key: href.value.clone(), is_style: false, scope, media: sheet_media(node) });
            }
        }
    }
    for child in node.children() {
        collect_sheet_nodes(child, scope, out);
    }
}

impl Drop for LayoutService {
    fn drop(&mut self) {
        crate::forms::forget(self.field_defaults.get_mut().keys().copied().chain(self.messaged.get_mut().drain()));
    }
}

impl LayoutService {
    pub fn new(
        root: std::rc::Rc<std::cell::RefCell<crate::dom::Node>>,
        styles: crate::css::style::StyleEngine,
        images: flow::ImageSizes,
        frames: flow::Frames,
        measure: Arc<dyn TextMeasure>,
        viewport: (u32, u32),
    ) -> std::rc::Rc<Self> {
        std::rc::Rc::new(Self {
            root,
            styles: std::cell::RefCell::new(styles),
            images: std::cell::RefCell::new(images),
            frames: std::cell::RefCell::new(frames),
            measure: std::cell::RefCell::new(measure),
            fonts: Default::default(),
            viewport: std::cell::Cell::new(viewport),
            dirty: std::cell::Cell::new(true),
            current: std::cell::RefCell::new(None),
            cascade: std::cell::RefCell::new(Default::default()),
            scrolls: std::cell::RefCell::new(HashMap::new()),
            field_caret: std::cell::Cell::new(None),
            unselectable: Default::default(),
            field_scrolls: std::cell::RefCell::new(HashMap::new()),
            kept: Default::default(),
            field_defaults: Default::default(),
            messaged: Default::default(),
            sheets: std::cell::RefCell::new(Vec::new()),
            sheets_edited: Default::default(),
            link_texts: std::cell::RefCell::new(std::collections::HashMap::new()),
            sheet_media: Default::default(),
            image_changes: std::cell::RefCell::new(Vec::new()),
            scroll: std::cell::Cell::new((0.0, 0.0)),
            scrolled: std::cell::RefCell::new(Vec::new()),
            edges: std::cell::RefCell::new(HashMap::new()),
            layouts: std::cell::Cell::new(0),
            zoom: std::cell::Cell::new(1.0),
            quirks: std::cell::Cell::new(false),
            dark: std::cell::Cell::new(false),
            adopted: std::cell::RefCell::new(Vec::new()),
            adopted_changed: Default::default(),
            scopes: Default::default(),
            built_from: Default::default(),
            shadowed: Default::default(),
            element_index: Default::default(),
            style_fresh: std::cell::Cell::new(false),
            resolved: Default::default(),
            container_sizes: std::cell::RefCell::new(HashMap::new()),
            motion: Default::default(),
            motion_due: Default::default(),
            motion_next: Default::default(),
            motion_told: Default::default(),
            started: std::time::Instant::now(),
        })
    }

    /// Sets the page's own sheets (its `<style>` and `<link>` elements, in
    /// document order). Adopted sheets apply after them.
    pub fn set_sheets(&self, sheets: Vec<SheetEntry>) {
        *self.sheets.borrow_mut() = sheets;
        self.rebuild_styles(true);
    }

    /// The page's own sheets as they are now.
    pub(crate) fn sheets(&self) -> Vec<SheetEntry> {
        self.sheets.borrow().clone()
    }

    /// Every rule of the page as the cascade sees it, by sheet.
    pub(crate) fn rule_sources(&self) -> Vec<crate::inspect::RuleSource> {
        self.refresh_sheets();
        let (shadowed, scopes) = (self.shadowed.get(), self.scopes.borrow());
        let named = |scope: Option<usize>| scope.map(|scope| scopes.get(&scope).copied().unwrap_or(scope));
        let mut out: Vec<_> = self.sheets.borrow().iter().map(|entry| crate::inspect::RuleSource { owner: Some(entry.owner), rules: shadow::stylesheet_rules(&entry.rules, named(entry.scope), shadowed) }).collect();
        out.extend(self.adopted.borrow().iter().map(|entry| crate::inspect::RuleSource { owner: None, rules: shadow::stylesheet_rules(&entry.rules, named(entry.scope), shadowed) }));
        out
    }

    /// The tree the cascade runs on: shadow trees in place of their hosts' children.
    pub(crate) fn composed<'a>(&self, root: &'a crate::dom::Node) -> std::borrow::Cow<'a, crate::dom::Node> {
        shadow::compose(root, &self.scopes.borrow())
    }

    /// Replaces what the page, or the shadow root `scope`, adopted (the CSS text of every adopted
    /// sheet, in order). Returns how many rules the adopted CSS has.
    pub fn set_adopted_css(&self, scope: Option<usize>, text: &str) -> usize {
        let mut adopted = self.adopted.borrow_mut();
        let known = adopted.iter().find(|entry| entry.text == text).map(|entry| std::rc::Rc::clone(&entry.rules));
        let rules = known.unwrap_or_else(|| std::rc::Rc::new(parse_css(text)));
        let count = rules.len();
        adopted.retain(|entry| entry.scope != scope);
        if !text.is_empty() {
            adopted.push(Adopted { scope, text: text.to_string(), rules });
        }
        self.adopted_changed.set(true);
        self.mark_dirty();
        count
    }

    /// Changes the rules of the `<style>` element `owner` without touching its text, as CSSOM does.
    /// They hold until the text changes. False when the page has no such sheet.
    pub fn edit_sheet(&self, owner: usize, edit: SheetEdit) -> bool {
        let position = || self.sheets.borrow().iter().position(|entry| entry.owner == owner);
        let found = position().or_else(|| {
            self.refresh_sheets();
            position()
        });
        let Some(at) = found else { return false };
        {
            let entry = &mut self.sheets.borrow_mut()[at];
            entry.edited = true;
            let rules = &mut entry.rules;
            match edit {
                SheetEdit::Insert(index, text) => {
                    let index = index.min(rules.len());
                    rules.splice(index..index, parse_css(text).into_iter().take(1));
                }
                SheetEdit::Delete(index) if index < rules.len() => drop(rules.remove(index)),
                SheetEdit::Delete(_) => {}
                SheetEdit::Replace(index, text) if index < rules.len() => {
                    rules.splice(index..index + 1, parse_css(text).into_iter().take(1));
                }
                SheetEdit::Replace(..) => {}
            }
        }
        self.sheets_edited.set(true);
        self.mark_dirty();
        true
    }

    /// Rebuilds the rules: those of each shadow tree, limited to it, then the page's own, which
    /// win over what a tree says of its host. Trees with the same styles share their rules. Without
    /// `force` nothing is done when the texts are the ones the rules were built from.
    fn rebuild_styles(&self, force: bool) {
        self.sheets_edited.set(false);
        self.adopted_changed.set(false);
        let shadowed = shadow::has_shadow_root_in(&self.root.borrow());
        let sheets = self.sheets.borrow();
        let adopted = self.adopted.borrow();
        struct Tree<'a> {
            scope: Option<usize>,
            text: String,
            rules: Vec<&'a [crate::css::rules::Rule]>,
        }
        let mut trees: Vec<Tree> = vec![Tree { scope: None, text: String::new(), rules: Vec::new() }];
        let mut at: HashMap<Option<usize>, usize> = HashMap::from([(None, 0)]);
        let mut nodes = Vec::new();
        collect_sheet_nodes(&self.root.borrow(), None, &mut nodes);
        let media: HashMap<usize, String> = nodes.into_iter().filter_map(|node| Some((node.owner, node.media?))).collect();
        // A sheet for some media only is one `@media` group.
        let grouped: HashMap<usize, [crate::css::rules::Rule; 1]> = sheets
            .iter()
            .filter_map(|entry| {
                let condition = media.get(&entry.owner)?.clone();
                let rules = entry.rules.iter().cloned().map(Box::new).collect();
                Some((entry.owner, [crate::css::rules::Rule::AtRule(crate::css::rules::AtRule::Media { condition, rules })]))
            })
            .collect();
        let own = sheets.iter().map(|entry| {
            let mark = if entry.edited { format!("{}:", entry.owner) } else { String::new() };
            let only = media.get(&entry.owner).map_or("", String::as_str);
            let rules = grouped.get(&entry.owner).map_or(entry.rules.as_slice(), |group| group.as_slice());
            (entry.scope, format!("{mark}{}:{only}:{}", entry.rules.len(), entry.key), rules)
        });
        for (scope, text, rules) in own.chain(adopted.iter().map(|entry| (entry.scope, entry.text.clone(), entry.rules.as_slice()))) {
            let index = *at.entry(scope).or_insert_with(|| {
                trees.push(Tree { scope, text: String::new(), rules: Vec::new() });
                trees.len() - 1
            });
            trees[index].text.push_str(&text);
            trees[index].text.push('\0');
            trees[index].rules.push(rules);
        }
        let mut scopes = shadow::Names::new();
        let mut first: HashMap<&str, usize> = HashMap::new();
        for tree in &trees[1..] {
            if let Some(scope) = tree.scope {
                scopes.insert(scope, *first.entry(tree.text.as_str()).or_insert(scope));
            }
        }
        let is_first = |tree: &&Tree| tree.scope.is_none_or(|scope| scopes.get(&scope) == Some(&scope));
        let mut texts: Vec<String> = trees.iter().filter(is_first).map(|tree| format!("{:?}{}", tree.scope, tree.text)).collect();
        texts.push(shadowed.to_string());
        let same = !force && *self.built_from.borrow() == texts;
        if !same {
            let mut sheet = crate::css::StyleSheet::new();
            for tree in trees[1..].iter().filter(is_first).chain(&trees[..1]) {
                for rule in tree.rules.iter().flat_map(|rules| shadow::stylesheet_rules(rules, tree.scope, shadowed)) {
                    sheet.add_rule(rule);
                }
            }
            *self.styles.borrow_mut() = crate::css::style::StyleEngine::new(sheet);
            *self.built_from.borrow_mut() = texts;
        }
        *self.sheet_media.borrow_mut() = media.clone();
        self.shadowed.set(shadowed);
        *self.scopes.borrow_mut() = scopes;
        self.mark_dirty();
    }

    /// Brings the sheets up to date with the DOM: `<style>` elements inserted
    /// or changed since the last layout are parsed, removed ones are dropped,
    /// and `<link>` sheets keep what was loaded for them. The rules are rebuilt
    /// in document order only when a sheet changed.
    fn refresh_sheets(&self) {
        let mut found = Vec::new();
        collect_sheet_nodes(&self.root.borrow(), None, &mut found);
        let previous = std::mem::take(&mut *self.sheets.borrow_mut());
        let before: Vec<usize> = previous.iter().map(|entry| entry.owner).collect();
        let mut previous: Vec<Option<SheetEntry>> = previous.into_iter().map(Some).collect();
        let mut changed = found.len() != before.len();
        let mut next = Vec::new();
        for (at, SheetNode { owner, key, is_style, scope, media }) in found.into_iter().enumerate() {
            changed |= self.sheet_media.borrow().get(&owner) != media.as_ref();
            let same = |entry: &Option<SheetEntry>| entry.as_ref().is_some_and(|entry| entry.owner == owner && entry.key == key);
            let known = previous.iter().position(same);
            changed |= known != Some(at);
            match known.and_then(|index| previous[index].take()) {
                Some(entry) => {
                    changed |= entry.scope != scope;
                    next.push(SheetEntry { scope, ..entry });
                }
                None if is_style => {
                    // Components repeat their styles in every instance.
                    let twin = next.iter().find(|entry: &&SheetEntry| entry.key == key && !entry.edited).map(|entry| entry.rules.clone());
                    next.push(SheetEntry { owner, rules: twin.unwrap_or_else(|| parse_css(&key)), key, scope, edited: false, failed: false });
                }
                // A stylesheet link whose text arrived (inserted after load): its rules.
                None => {
                    let rules = self.link_texts.borrow().get(&owner).map(|text| parse_css(text)).unwrap_or_default();
                    next.push(SheetEntry { owner, rules, key, scope, edited: false, failed: false });
                }
            }
        }
        *self.sheets.borrow_mut() = next;
        if self.sheets_edited.get() {
            self.rebuild_styles(true);
        } else if changed || self.adopted_changed.get() || self.shadowed.get() != shadow::has_shadow_root_in(&self.root.borrow()) {
            self.rebuild_styles(false);
        }
    }

    /// Applies a stylesheet link the page inserted after load, once its text is fetched.
    pub fn set_link_sheet(&self, node: usize, text: &str) {
        self.link_texts.borrow_mut().insert(node, text.to_string());
        let rules = parse_css(text);
        let existed = {
            let mut sheets = self.sheets.borrow_mut();
            match sheets.iter_mut().find(|entry| entry.owner == node) {
                Some(entry) => {
                    entry.rules = rules;
                    true
                }
                None => false,
            }
        };
        if existed {
            self.rebuild_styles(true);
        } else {
            self.refresh_sheets();
        }
    }

    /// Whether an animation has something new to show, so the page is due to be painted again.
    /// Nothing out of sight counts until it starts or ends.
    pub fn tick_motion(&self) -> bool {
        if self.motion_due.get() {
            return true;
        }
        let now = self.motion_now();
        if self.dirty.get() || now < self.motion_next.get() {
            return false;
        }
        let motion = self.motion.borrow();
        let due = motion.wake.is_some_and(|at| at <= now) || motion.moving.iter().any(|node| self.near_view(crate::css::style::host_of(*node)));
        self.motion_due.set(due);
        due
    }

    /// Starts an animation of a script on an element, or changes how it runs.
    pub(crate) fn animate(&self, node: usize, key: u32, css: &str, timing: animation::Timing) {
        self.motion.borrow_mut().script(node, key, self.motion_now(), css, timing);
        self.mark_dirty();
    }

    pub(crate) fn stop_animating(&self, node: usize, key: u32) {
        if self.motion.borrow_mut().unscript(node, key) {
            self.mark_dirty();
        }
    }

    /// Whether the page is waiting for an animation or transition.
    pub fn has_motion(&self) -> bool {
        let motion = self.motion.borrow();
        !motion.moving.is_empty() || motion.wake.is_some()
    }

    pub(crate) fn take_motion_events(&self) -> Vec<animation::MotionEvent> {
        std::mem::take(&mut self.motion.borrow_mut().events)
    }

    fn motion_now(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }

    /// Whether an element is on screen or up to a screen above or below it.
    fn near_view(&self, node: usize) -> bool {
        let index = self.element_index.borrow();
        let Some([_, y, _, h]) = index.boxes.get(&node).or_else(|| index.inline.get(&node)) else { return true };
        let height = self.viewport.get().1 as f32;
        let top = self.scroll.get().1;
        y + h >= top - height && *y <= top + 2.0 * height
    }

    #[cfg(test)]
    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty.get()
    }

    /// Notes the `value` attribute of a control the first time its value goes its own way.
    pub fn note_default(&self, node: usize, default: Option<String>) {
        if let std::collections::hash_map::Entry::Vacant(own) = self.field_defaults.borrow_mut().entry(node) {
            crate::forms::note_default(node, own.insert(default).clone());
        }
    }

    /// Sets the message a page gives a control. Whether that changed it.
    pub fn set_message(&self, node: usize, message: &str) -> bool {
        self.messaged.borrow_mut().insert(node);
        crate::forms::set_message(node, message)
    }

    /// Keeps what a custom element submits or the states it is in, until the page is gone.
    pub fn set_internals(&self, node: usize, set: impl FnOnce(usize)) {
        self.messaged.borrow_mut().insert(node);
        set(node);
    }

    /// Records that the page changed, so the next geometry read lays it out again.
    pub fn mark_dirty(&self) {
        if crate::script::profile::enabled() {
            crate::script::profile::record(crate::script::profile::DIRTY, std::time::Duration::ZERO);
        }
        self.dirty.set(true);
        self.style_fresh.set(false);
    }

    /// The node under `point` in the current layout, laying the page out first when it changed.
    /// The innermost overflow container under `point` in the current layout.
    pub fn scroll_container_at(&self, point: (f32, f32)) -> Option<ScrollContainer> {
        if self.dirty.get() || self.current.borrow().is_none() {
            self.relayout();
        }
        self.current.borrow().as_ref().and_then(|list| list.scroll_container_at(point))
    }

    /// The scroll offset of an overflow container (0 when never scrolled).
    pub fn container_scroll(&self, node: usize) -> f32 {
        self.scrolls.borrow().get(&node).copied().unwrap_or(0.0)
    }

    /// Scrolls an overflow container's content to `y`; the page lays out again on the next read.
    pub fn set_container_scroll(&self, node: usize, y: f32) {
        let y = y.max(0.0);
        if self.scrolls.borrow_mut().insert(node, y).unwrap_or(0.0) != y {
            self.scrolled.borrow_mut().push(node);
            self.mark_dirty();
        }
    }

    /// The text position under `point` (page content coordinates): the DOM node and the character
    /// offset in its text (see [`DisplayList::text_offset_at`]).
    pub fn text_offset_at(&self, point: (f32, f32)) -> Option<(usize, usize)> {
        if self.dirty.get() || self.current.borrow().is_none() {
            self.relayout();
        }
        self.current.borrow().as_ref().and_then(|list| list.text_offset_at(point))
    }

    /// Whether the text of `node` cannot be selected in the last layout.
    pub fn is_unselectable(&self, node: usize) -> bool {
        self.unselectable.borrow().contains(&node)
    }

    /// The display list of the current layout (laid out first if the page changed).
    /// The background and mask images the last layout paints that have not loaded.
    pub fn missing_pictures(&self) -> Vec<String> {
        let current = self.current.borrow();
        let items = current.iter().flat_map(|list| list.items());
        items
            .filter_map(|item| match item {
                DisplayItem::Background { fill: BackgroundFill::Image { url, data: None, .. }, .. } | DisplayItem::Mask { url, data: None, .. } => Some(url.clone()),
                _ => None,
            })
            .collect()
    }

    /// What media queries see: the viewport in page pixels and the colour scheme.
    pub fn media(&self) -> crate::css::style::Media {
        let (width, height) = self.viewport.get();
        let zoom = self.zoom.get();
        crate::css::style::Media { width: width as f32 / zoom, height: height as f32 / zoom, dark: self.dark.get() }
    }

    /// The natural size of an image source once it has loaded.
    pub fn image_size(&self, source: &str) -> Option<(f32, f32)> {
        self.images.borrow().get(source).map(|image| (image.width, image.height))
    }

    pub fn current_list(&self) -> DisplayList {
        if self.dirty.get() || self.motion_due.get() || self.current.borrow().is_none() {
            self.relayout();
        }
        let mut list = self.current.borrow().clone().unwrap_or_else(DisplayList::new);
        crate::canvas::fill_in(&mut list.items);
        list
    }

    /// The node under `point` in the list last painted. A page with a change not yet laid out is
    /// hit-tested on what is on screen, so a pointer move does not lay the page out again.
    pub fn painted_hit(&self, point: (f32, f32)) -> Option<usize> {
        if self.current.borrow().is_none() {
            return self.hit_test(point);
        }
        self.current.borrow().as_ref().and_then(|list| list.node_at(point))
    }

    /// Where `node` takes clicks in the list last painted.
    pub fn painted_region(&self, node: usize) -> Option<HitRegion> {
        self.current.borrow().as_ref()?.hits.iter().find(|h| h.node == node).copied()
    }

    /// The text position nearest `point`, however far from the text it is.
    pub fn nearest_text(&self, point: (f32, f32)) -> Option<(usize, usize)> {
        let unselectable = self.unselectable.borrow();
        self.current.borrow().as_ref()?.text_near(point, f32::INFINITY, |node| !unselectable.contains(&node))
    }

    /// The background of the page last painted.
    pub fn painted_canvas(&self) -> Option<Color> {
        self.current.borrow().as_ref().and_then(|list| list.canvas)
    }

    pub fn hit_test(&self, point: (f32, f32)) -> Option<usize> {
        if self.dirty.get() || self.current.borrow().is_none() {
            self.relayout();
        }
        self.current.borrow().as_ref().and_then(|list| list.node_at(point))
    }

    /// Records the user's interaction (the hovered, pressed and focused elements) for the
    /// cascade. The page is laid out again on the next read when a rule follows the change.
    pub fn set_interaction(&self, hover: Option<usize>, active: Option<usize>, focus: Option<usize>, focus_visible: bool) {
        let state = {
            let root = self.root.borrow();
            crate::css::style::Interaction {
                hover: hover.map(|id| ancestry(&root, id)).unwrap_or_default(),
                active: active.map(|id| ancestry(&root, id)).unwrap_or_default(),
                focus,
                focus_chain: focus.map(|id| ancestry(&root, id)).unwrap_or_default(),
                focus_visible,
            }
        };
        let matters = self.styles.borrow().interaction_matters(&self.root.borrow(), &state);
        crate::css::style::set_interaction(state);
        if matters {
            self.mark_dirty();
        }
    }

    /// A number that changes with each layout, or None when the page changed since the last one.
    pub fn layout_number(&self) -> Option<u64> {
        (!self.dirty.get()).then(|| self.layouts.get())
    }

    /// The overflow container an element is in the current layout, if it is one.
    pub fn container(&self, node: usize) -> Option<ScrollContainer> {
        self.ensure_layout();
        self.current.borrow().as_ref()?.containers.iter().find(|c| c.node == node).copied()
    }

    /// The border widths and the padding (top, right, bottom, left) of an element.
    pub fn edges(&self, node: usize) -> [f32; 8] {
        self.ensure_layout();
        self.edges.borrow().get(&node).copied().unwrap_or_default()
    }

    /// The elements that are overflow containers in the current layout.
    pub fn containers(&self) -> Vec<usize> {
        self.ensure_layout();
        self.current.borrow().as_ref().map(|list| list.containers.iter().map(|c| c.node).collect()).unwrap_or_default()
    }

    /// The height of the document in page pixels.
    pub fn page_height(&self) -> f32 {
        self.ensure_layout();
        self.current.borrow().as_ref().map_or(0.0, DisplayList::height)
    }

    /// Lays the page out if it changed since the last layout.
    pub fn ensure_layout(&self) {
        if self.dirty.get() || self.current.borrow().is_none() {
            self.relayout();
        }
    }

    /// The document's scroll offset (x, y) in page pixels.
    pub fn scroll(&self) -> (f32, f32) {
        self.scroll.get()
    }

    /// Scrolls the document to (x, y), kept within the page: the offset stays at or
    /// after the top-left and no further than the page's height past the viewport.
    pub fn set_scroll(&self, x: f32, y: f32) {
        if self.dirty.get() || self.current.borrow().is_none() {
            self.relayout();
        }
        let (width, height) = self.viewport.get();
        let mut current = self.current.borrow_mut();
        let max_y = (current.as_ref().map_or(0.0, DisplayList::height) - height as f32).max(0.0);
        let max_x = (width as f32).max(0.0);
        self.scroll.set((x.clamp(0.0, max_x), y.clamp(0.0, max_y)));
        if let Some(list) = current.as_mut() {
            list.place_pins(self.scroll.get(), height as f32, &mut self.element_index.borrow_mut());
        }
    }

    /// Sets the page zoom. Layout runs at the viewport divided by `factor` and the result is
    /// scaled back up, so window coordinates keep working for hits and geometry.
    pub fn set_zoom(&self, factor: f32) {
        self.zoom.set(factor);
        self.mark_dirty();
    }

    /// Lays the page out by the rules old pages count on.
    pub fn set_quirks(&self, quirks: bool) {
        self.quirks.set(quirks);
        self.mark_dirty();
    }

    /// The page zoom factor (1.0 unless set).
    pub fn zoom(&self) -> f32 {
        self.zoom.get()
    }

    /// Sets whether the page prefers a dark colour scheme. Styles match again at the next read.
    pub fn set_dark(&self, dark: bool) {
        if self.dark.get() != dark {
            self.dark.set(dark);
            self.mark_dirty();
        }
    }

    /// The size of the view in page pixels.
    pub fn viewport(&self) -> (u32, u32) {
        self.viewport.get()
    }

    pub fn set_viewport(&self, width: u32, height: u32) {
        self.viewport.set((width, height));
        self.mark_dirty();
    }

    pub fn set_measure(&self, measure: Arc<dyn TextMeasure>) {
        *self.measure.borrow_mut() = measure;
        *self.kept.borrow_mut() = flow::Kept::default();
        self.mark_dirty();
    }

    pub(crate) fn measure(&self) -> Arc<dyn TextMeasure> {
        Arc::clone(&self.measure.borrow())
    }

    /// Takes the font rules of the sheets as they are now. Whether they are others.
    pub(crate) fn sync_fonts(&self) -> bool {
        self.refresh_sheets();
        let changed = self.fonts.set_rules(self.styles.borrow().font_faces(&self.media()));
        if changed {
            self.fonts_changed();
        }
        changed
    }

    /// The width and line of a text in a font a script names.
    pub(crate) fn measure_text(&self, text: &str, size: f32, weight: u16, italic: bool, families: &str) -> (f32, FontLine) {
        self.sync_fonts();
        crate::fonts::with_fonts(&self.fonts, || {
            let families = crate::fonts::family_list(families).into();
            let style = TextStyle { families: crate::fonts::resolve(&families, weight, italic), size, weight, line_height: size, italic, tracking: 0.0 };
            crate::fonts::note(text, &style);
            let measure = self.measure();
            (measure.width_styled(text, &style), measure.font_line(&style))
        })
    }

    /// The letters of `text` as shapes, by `backend`, in the page's fonts.
    pub(crate) fn outline_text(&self, backend: &dyn crate::canvas::CanvasBackend, text: &str, style: TextStyle) -> crate::canvas::Outline {
        self.sync_fonts();
        crate::fonts::with_fonts(&self.fonts, || {
            let style = TextStyle { families: crate::fonts::resolve(&style.families, style.weight, style.italic), ..style };
            crate::fonts::note(text, &style);
            backend.outline(text, &style)
        })
    }

    /// Lays all text out again: the page's fonts are others now.
    pub(crate) fn fonts_changed(&self) {
        *self.kept.borrow_mut() = flow::Kept::default();
        self.mark_dirty();
    }

    /// Lays the page out now and keeps the result for geometry reads.
    /// Sets the focused text field's caret. A change lays the page out again at the next read.
    pub fn set_field_caret(&self, caret: Option<(usize, usize)>) {
        if self.field_caret.get() != caret {
            self.field_caret.set(caret);
            self.mark_dirty();
        }
    }

    pub fn relayout(&self) {
        let started = crate::script::profile::enabled().then(std::time::Instant::now);
        let laying = std::time::Instant::now();
        let step = self.motion_due.get() && !self.dirty.get();
        let mut motion = std::mem::take(&mut *self.motion.borrow_mut());
        motion.begin(self.motion_now(), self.styles.borrow().keyframes(&self.media()));
        let mut view = flow::FieldView { caret: self.field_caret.get(), scrolls: self.field_scrolls.borrow().clone() };
        let mut kept = std::mem::take(&mut *self.kept.borrow_mut());
        self.refresh_sheets();
        if self.fonts.set_rules(self.styles.borrow().font_faces(&self.media())) {
            kept = Default::default();
        }
        crate::fonts::with_fonts(&self.fonts, || flow::with_motion(&mut motion, || flow::with_field_view(&mut view, || flow::with_kept(&mut kept, || self.relayout_now()))));
        motion.end();
        *self.motion.borrow_mut() = motion;
        self.motion_due.set(false);
        // A page that takes long to lay out moves in fewer steps, so it stays responsive.
        // Only the steps themselves tell what one costs: a first layout also loads the fonts.
        let cost = if step { laying.elapsed().as_secs_f64() * 1000.0 } else { 0.0 };
        self.motion_next.set(self.motion_now() + if cost < 25.0 { (15.0 - cost).max(cost) } else { (cost * 5.0).min(400.0) });
        *self.kept.borrow_mut() = kept;
        *self.field_scrolls.borrow_mut() = view.scrolls;
        if let Some(started) = started {
            crate::script::profile::record(crate::script::profile::LAYOUT, started.elapsed());
        }
    }

    fn relayout_now(&self) {
        let zoom = self.zoom.get();
        let (width, height) = self.viewport.get();
        let css_viewport = ((width as f32 / zoom).round() as u32, (height as f32 / zoom).round() as u32);
        // The last sizes of the query containers are most likely still right.
        let mut sizes = self.container_sizes.borrow().clone();
        // When only an animation went on, the rules that apply are the same.
        let only_motion = self.motion_due.get() && !self.dirty.get() && self.style_fresh.get() && self.current.borrow().is_some();
        let known = only_motion.then(|| std::mem::take(&mut *self.cascade.borrow_mut()));
        let (list, cascade) = {
            let root = self.root.borrow();
            let styles = self.styles.borrow();
            let images = self.images.borrow();
            let frames = self.frames.borrow();
            let measure = self.measure.borrow().clone();
            let scrolls = self.scrolls.borrow();
            computed::with_quirks(self.quirks.get(), || {
                layout_page(&root, &styles, &images, &frames, measure.as_ref(), css_viewport, self.dark.get(), &scrolls, &mut sizes, known, &self.scopes.borrow())
            })
        };
        let after = crate::script::profile::enabled().then(std::time::Instant::now);
        let mut list = if zoom == 1.0 { list } else { list.scaled(zoom) };
        let ignored = inheriting_none(&self.root.borrow(), &cascade, &["pointer-events"], &[]);
        *self.unselectable.borrow_mut() = inheriting_none(&self.root.borrow(), &cascade, &["user-select", "-webkit-user-select"], &["button"]);
        if !ignored.is_empty() {
            list.drop_hits(|node| ignored.contains(&node));
        }
        self.dirty.set(false);
        self.style_fresh.set(true);
        *self.container_sizes.borrow_mut() = sizes;
        let mut index = ElementIndex { boxes: element_union_boxes(&list.boxes), inline: element_union_boxes(&list.inline) };
        // A page that got shorter scrolls back to its end.
        let (x, y) = self.scroll.get();
        self.scroll.set((x, y.min((list.height() - height as f32).max(0.0))));
        list.place_pins(self.scroll.get(), height as f32, &mut index);
        *self.element_index.borrow_mut() = index;
        *self.edges.borrow_mut() = std::mem::take(&mut list.edges);
        // The page's observers hear of an animation's steps now and then only.
        let now = self.motion_now();
        if !only_motion || now - self.motion_told.get() > 100.0 {
            self.motion_told.set(now);
            self.layouts.set(self.layouts.get() + 1);
        }
        *self.current.borrow_mut() = Some(list);
        *self.cascade.borrow_mut() = cascade;
        self.resolved.borrow_mut().clear();
        if let Some(after) = after {
            crate::script::profile::record(crate::script::profile::AFTER, after.elapsed());
        }
    }

    /// The value of a property the page declares for an element (its cascaded
    /// value, `!important` first), in CSS text, laying the page out again first
    /// if it changed. `None` when no rule sets it.
    pub fn declared(&self, node: usize, property: &str) -> Option<String> {
        self.cascade_value(node, property).map(|value| value.css_text())
    }

    /// The value the page's rules give an element for a property, `!important`
    /// first, laying the page out again first if it changed.
    fn cascade_value(&self, node: usize, property: &str) -> Option<crate::css::values::Value> {
        self.freshen_cascade();
        let cascade = self.cascade.borrow();
        let declarations = cascade.get(&node)?;
        declarations
            .iter()
            .rev()
            .find(|d| d.property == property && d.important)
            .or_else(|| declarations.iter().rev().find(|d| d.property == property))
            .map(|d| d.value.clone())
    }

    fn freshen_cascade(&self) {
        if self.current.borrow().is_none() {
            self.relayout();
        } else if !self.style_fresh.get() {
            self.restyle();
        }
    }

    /// Matches the rules again without laying the page out: a declared value does not need geometry.
    /// The page stays dirty, so the next geometry read still lays it out.
    fn restyle(&self) {
        self.refresh_sheets();
        let zoom = self.zoom.get();
        let (width, height) = self.viewport.get();
        let css_viewport = ((width as f32 / zoom).round() as u32, (height as f32 / zoom).round() as u32);
        let media = crate::css::style::Media { width: css_viewport.0 as f32, height: css_viewport.1 as f32, dark: self.dark.get() };
        let cascade = {
            let root = self.root.borrow();
            let composed = shadow::compose(&root, &self.scopes.borrow());
            let styles = self.styles.borrow();
            styles.cascade_sized(&composed, &media, &self.container_sizes.borrow())
        };
        *self.cascade.borrow_mut() = cascade;
        self.resolved.borrow_mut().clear();
        self.style_fresh.set(true);
    }

    /// The resolved value of a property the page declares for an element, in
    /// the form `getComputedStyle` reports: named colors as `rgb()`, `em` and
    /// `rem` lengths in pixels, and `currentcolor` as the element's color.
    /// `None` when no rule sets the property (or it is `inherit`).
    /// The invalid controls a form would check on submit.
    pub fn invalid_controls(&self, form: usize) -> Vec<usize> {
        crate::forms::invalid_controls(&self.root.borrow(), form)
    }

    pub fn computed_text(&self, node: usize, property: &str) -> Option<String> {
        use crate::css::values::{Color, Unit, Value};
        let value = self.cascade_value(node, property)?;
        let color_property = matches!(property, "color" | "background-color" | "border-color" | "outline-color");
        Some(match value {
            Value::Keyword(ref keyword) if keyword.eq_ignore_ascii_case("inherit") => return None,
            Value::Keyword(ref keyword) if keyword.eq_ignore_ascii_case("currentcolor") && property != "color" => {
                self.computed_text(node, "color").unwrap_or_else(|| "rgb(0, 0, 0)".to_string())
            }
            Value::Keyword(ref keyword) if color_property && Color::from_named(keyword).is_some() => {
                Value::Color(Color::from_named(keyword)?).css_text()
            }
            Value::Length(number, Unit::Em) => format!("{}px", number * 16.0),
            Value::Length(number, Unit::Rem) => format!("{}px", number * 16.0),
            other => other.css_text(),
        })
    }

    /// The border box `(x, y, width, height)` of an element in the current
    /// layout, laid out again first if the page changed. Elements with several
    /// fragments give their union, and one with none of its own (an inline element around others)
    /// that of what is in it. The layout must be up to date.
    pub fn node_box(&self, node: &crate::dom::Node) -> Option<[f32; 4]> {
        fn find(node: &crate::dom::Node, index: &ElementIndex) -> Option<[f32; 4]> {
            index.boxes.get(&node.id()).copied().or_else(|| {
                let own = index.inline.get(&node.id()).copied();
                own.into_iter().chain(node.children().iter().filter_map(|child| find(child, index))).reduce(|a, b| {
                    let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
                    [x, y, (a[0] + a[2]).max(b[0] + b[2]) - x, (a[1] + a[3]).max(b[1] + b[3]) - y]
                })
            })
        }
        find(node, &self.element_index.borrow())
    }

    /// How far right and down the boxes of the elements inside `node` go.
    pub fn reach(&self, node: &crate::dom::Node) -> (f32, f32) {
        self.ensure_layout();
        let index = self.element_index.borrow();
        let (mut right, mut bottom) = (0.0f32, 0.0f32);
        let mut left: Vec<_> = node.children().iter().collect();
        while let Some(node) = left.pop() {
            for [x, y, width, height] in [index.boxes.get(&node.id()), index.inline.get(&node.id())].into_iter().flatten() {
                if *width != 0.0 || *height != 0.0 {
                    (right, bottom) = (right.max(x + width), bottom.max(y + height));
                }
            }
            left.extend(node.children());
        }
        (right, bottom)
    }

    /// The box of an element the layout gave one (see [`LayoutService::node_box`] for the others).
    pub fn element_box(&self, node: usize) -> Option<[f32; 4]> {
        if self.dirty.get() || self.current.borrow().is_none() {
            self.relayout();
        }
        self.element_index.borrow().boxes.get(&node).copied()
    }
}

/// Where the elements are in the current layout.
#[derive(Default)]
pub(crate) struct ElementIndex {
    /// The border box of each element that has one.
    pub boxes: HashMap<usize, [f32; 4]>,
    /// The text directly in an inline element.
    pub inline: HashMap<usize, [f32; 4]>,
}

/// The border box of each element that has boxes: the union of its fragments' rectangles.
fn element_union_boxes(boxes: &[(usize, [f32; 4])]) -> HashMap<usize, [f32; 4]> {
    let mut union: HashMap<usize, [f32; 4]> = HashMap::with_capacity(boxes.len());
    for (element, [x, y, width, height]) in boxes {
        union
            .entry(*element)
            .and_modify(|[ex, ey, ew, eh]| {
                let (left, top) = (ex.min(*x), ey.min(*y));
                let (right, bottom) = ((*ex + *ew).max(x + width), (*ey + *eh).max(y + height));
                *ex = left;
                *ey = top;
                *ew = right - left;
                *eh = bottom - top;
            })
            .or_insert([*x, *y, *width, *height]);
    }
    union
}

impl Painter {
    fn new(headless: bool) -> Result<Self, Box<dyn Error>> {
        Ok(Self { headless })
    }

    fn paint(&mut self, display_list: &DisplayList) -> Result<(), Box<dyn Error>> {
        // Implement painting logic based on headless mode
        Ok(())
    }
}

impl Color {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn rgba(&self) -> (u8, u8, u8, u8) {
        (self.r, self.g, self.b, self.a)
    }
}

impl DisplayList {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            hits: Vec::new(),
            hit_clip: None,
            boxes: Vec::new(),
            inline: Vec::new(),
            containers: Vec::new(),
            text_runs: Vec::new(),
            run_transforms: Vec::new(),
            transforms: Vec::new(),
            pins: Vec::new(),
            pinning: false,
            in_fixed: false,
            edges: HashMap::new(),
            extent: 0.0,
            within: (0.0, 0.0),
            port: None,
            canvas: None,
        }
    }

    /// The items moved up by `y`, for a document scrolled inside the page that shows it.
    pub(crate) fn scrolled(mut self, y: f32) -> Self {
        if y != 0.0 {
            self.items.insert(0, DisplayItem::PushTransform { matrix: [1.0, 0.0, 0.0, 1.0, 0.0, -y] });
            self.items.push(DisplayItem::PopTransform);
        }
        self
    }

    /// The same list with every position, size and font scaled by `factor`.
    pub fn scaled(&self, factor: f32) -> Self {
        let s = |v: &mut f32| *v *= factor;
        let mut items = self.items.clone();
        for item in &mut items {
            match item {
                DisplayItem::Text { x, y, style, .. } => {
                    s(x);
                    s(y);
                    let mut scaled_style = (**style).clone();
                    scaled_style.size *= factor;
                    scaled_style.line_height *= factor;
                    scaled_style.tracking *= factor;
                    *style = Arc::new(scaled_style);
                }
                DisplayItem::Rectangle { x, y, width, height, .. }
                | DisplayItem::Image { x, y, width, height, .. }
                | DisplayItem::Video { x, y, width, height, .. }
                | DisplayItem::Canvas { x, y, width, height, .. }
                | DisplayItem::Button { x, y, width, height, .. }
                | DisplayItem::Mask { x, y, width, height, .. }
                | DisplayItem::Vector { x, y, width, height, .. }
                | DisplayItem::Clip { x, y, width, height }
                | DisplayItem::Link { x, y, width, height, .. }
                | DisplayItem::Control { x, y, width, height, .. } => {
                    s(x);
                    s(y);
                    s(width);
                    s(height);
                }
                DisplayItem::RoundedBox { x, y, width, height, radii, border, .. } => {
                    s(x);
                    s(y);
                    s(width);
                    s(height);
                    radii.iter_mut().for_each(s);
                    s(border);
                }
                DisplayItem::ClipPath { points } => *points = points.iter().map(|(x, y)| (x * factor, y * factor)).collect(),
                DisplayItem::ClipRound { x, y, width, height, radii } => {
                    [x, y, width, height].into_iter().for_each(s);
                    radii.iter_mut().for_each(s);
                }
                DisplayItem::Shadow { x, y, width, height, radii, offset, blur, spread, .. } => {
                    [x, y, width, height, blur, spread, &mut offset.0, &mut offset.1].into_iter().for_each(s);
                    radii.iter_mut().for_each(s);
                }
                DisplayItem::Background { x, y, width, height, radii, tile, fill, .. } => {
                    [x, y, width, height].into_iter().for_each(s);
                    radii.iter_mut().for_each(s);
                    tile.iter_mut().for_each(s);
                    if let BackgroundFill::Gradient(gradient) = fill {
                        let mut scaled = (**gradient).clone();
                        match &mut scaled.shape {
                            GradientShape::Linear { start: a, end: b } | GradientShape::Radial { center: a, radius: b } => [&mut a.0, &mut a.1, &mut b.0, &mut b.1].into_iter().for_each(s),
                            GradientShape::Conic { center, .. } => [&mut center.0, &mut center.1].into_iter().for_each(s),
                        }
                        *gradient = Arc::new(scaled);
                    }
                }
                DisplayItem::PushTransform { matrix } => *matrix = transform::scaled(*matrix, factor),
                DisplayItem::Unclip | DisplayItem::PopTransform | DisplayItem::PushOpacity { .. } | DisplayItem::PopOpacity => {}
            }
        }
        let hits = self.hits.iter().map(|h| HitRegion { node: h.node, x: h.x * factor, y: h.y * factor, width: h.width * factor, height: h.height * factor, transform: h.transform.map(|m| transform::scaled(m, factor)) }).collect();
        let run_transforms = self.run_transforms.iter().map(|t| t.map(|m| transform::scaled(m, factor))).collect();
        let hit_clip = self.hit_clip.map(|(x, y, w, h)| (x * factor, y * factor, w * factor, h * factor));
        let scaled_boxes = |boxes: &[(usize, [f32; 4])]| boxes.iter().map(|(node, rect)| (*node, rect.map(|v| v * factor))).collect();
        let (boxes, inline) = (scaled_boxes(&self.boxes), scaled_boxes(&self.inline));
        let containers = self.containers.iter().map(|c| ScrollContainer { node: c.node, x: c.x * factor, y: c.y * factor, width: c.width * factor, height: c.height * factor, content_height: c.content_height * factor }).collect();
        let text_runs = self
            .text_runs
            .iter()
            .map(|run| TextRun {
                node: run.node,
                start: run.start,
                x: run.x * factor,
                y: run.y * factor,
                height: run.height * factor,
                boundaries: run.boundaries.iter().map(|b| b * factor).collect(),
            })
            .collect();
        Self { items, hits, hit_clip, boxes, inline, containers, text_runs, run_transforms, canvas: self.canvas, transforms: Vec::new(), pins: self.scaled_pins(factor), pinning: false, in_fixed: false, edges: self.edges.iter().map(|(node, edges)| (*node, edges.map(|v| v * factor))).collect(), extent: self.extent * factor, within: (0.0, 0.0), port: None }
    }

    /// Records an overflow container's border box and how far its content reaches.
    /// Records a run of text of one DOM text node (or one text field), at page position `(x, y)`.
    pub fn add_text_run(&mut self, run: TextRun) {
        self.text_runs.push(run);
        self.run_transforms.push(self.current_transform());
    }

    /// The transform in effect at this point of the list (the innermost group's), if any.
    fn current_transform(&self) -> Option<[f32; 6]> {
        self.transforms.last().copied()
    }

    /// Maps a window point into the layout space of a region drawn under `transform`.
    fn to_layout(point: (f32, f32), transform: Option<[f32; 6]>) -> Option<(f32, f32)> {
        match transform {
            None => Some(point),
            Some(m) => transform::inverse(m).map(|inverse| transform::apply(inverse, point)),
        }
    }

    /// The text runs laid out, in paint order.
    pub fn text_runs(&self) -> &[TextRun] {
        &self.text_runs
    }

    /// The text position under `point` (page content coordinates): the DOM node and the character
    /// offset in its text, the nearest boundary of the run on that line. `None` when no text is there.
    pub fn text_offset_at(&self, point: (f32, f32)) -> Option<(usize, usize)> {
        self.text_near(point, 0.5, |_| true)
    }

    /// The text position nearest `point` in a line at most `reach` line heights above or below it,
    /// of the nodes that `counts` accepts.
    fn text_near(&self, point: (f32, f32), reach: f32, counts: impl Fn(usize) -> bool) -> Option<(usize, usize)> {
        // The run whose line holds the point (in the run's own space, under its transform), then the
        // nearest boundary within it. Between two lines, or a little above or below one, the nearest
        // line counts.
        let mut best: Option<((f32, f32), &TextRun, (f32, f32))> = None;
        for (i, run) in self.text_runs.iter().enumerate() {
            let Some((px, py)) = Self::to_layout(point, self.run_transforms.get(i).copied().flatten()) else { continue };
            let above = (run.y - py).max(py - (run.y + run.height)).max(0.0);
            if above > run.height * reach || !counts(run.node) {
                continue;
            }
            let left = run.x;
            let right = run.boundaries.last().copied().unwrap_or(run.x);
            let distance = if px < left { left - px } else if px > right { px - right } else { 0.0 };
            if best.map_or(true, |(d, _, _)| (above, distance) < d) {
                best = Some(((above, distance), run, (px, py)));
            }
        }
        let (_, run, (px, _)) = best?;
        let mut index = 0;
        let mut nearest = f32::MAX;
        for (i, boundary) in run.boundaries.iter().enumerate() {
            let d = (boundary - px).abs();
            if d < nearest {
                nearest = d;
                index = i;
            }
        }
        Some((run.node, run.start + index))
    }

    #[cfg(test)]
    pub fn containers(&self) -> &[ScrollContainer] {
        &self.containers
    }

    pub fn add_container(&mut self, node: usize, x: f32, y: f32, width: f32, height: f32, content_height: f32) {
        self.containers.push(ScrollContainer { node, x, y, width, height, content_height });
    }

    /// The innermost scroll container under `point`, if any.
    pub fn scroll_container_at(&self, point: (f32, f32)) -> Option<ScrollContainer> {
        self.containers
            .iter()
            .rev()
            .find(|c| point.0 >= c.x && point.0 < c.x + c.width && point.1 >= c.y && point.1 < c.y + c.height)
            .copied()
    }

    /// Records the border box of a DOM element at `(x, y, width, height)`.
    pub fn add_box(&mut self, node: usize, x: f32, y: f32, width: f32, height: f32) {
        self.boxes.push((node, self.transformed([x, y, width, height])));
    }

    /// Records where a part of an inline element's text is.
    fn add_inline(&mut self, node: usize, x: f32, y: f32, width: f32, height: f32) {
        self.inline.push((node, self.transformed([x, y, width, height])));
    }

    /// A box under a transform is recorded by its transformed bounds (window px).
    fn transformed(&self, rect: [f32; 4]) -> [f32; 4] {
        self.current_transform().map_or(rect, |m| transform::bounds(m, rect))
    }

    /// The element boxes laid out, in paint order.
    pub fn element_boxes(&self) -> &[(usize, [f32; 4])] {
        &self.boxes
    }

    /// The DOM node under `point` (page content coordinates), if any.
    pub fn node_at(&self, point: (f32, f32)) -> Option<usize> {
        self.hits.iter().rev().find_map(|h| {
            let (px, py) = Self::to_layout(point, h.transform)?;
            (px >= h.x && px < h.x + h.width && py >= h.y && py < h.y + h.height).then_some(h.node)
        })
    }

    pub fn hits(&self) -> &[HitRegion] {
        &self.hits
    }

    pub fn add_hit(&mut self, node: usize, x: f32, y: f32, width: f32, height: f32) {
        // A region outside the clip of its ancestors is not on screen, so takes no clicks.
        let (x, y, width, height) = match self.hit_clip {
            Some((cx, cy, cw, ch)) => {
                let (x0, y0) = (x.max(cx), y.max(cy));
                let (x1, y1) = ((x + width).min(cx + cw), (y + height).min(cy + ch));
                if x1 <= x0 || y1 <= y0 {
                    return;
                }
                (x0, y0, x1 - x0, y1 - y0)
            }
            None => (x, y, width, height),
        };
        self.hits.push(HitRegion { node, x, y, width, height, transform: self.current_transform() });
    }

    /// Sets the clip the next regions are cut to (the intersection with any clip already set).
    pub fn set_hit_clip(&mut self, x: f32, y: f32, width: f32, height: f32) {
        self.hit_clip = Some(match self.hit_clip {
            None => (x, y, width, height),
            Some((cx, cy, cw, ch)) => {
                let (x0, y0) = (x.max(cx), y.max(cy));
                let (x1, y1) = ((x + width).min(cx + cw), (y + height).min(cy + ch));
                (x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
            }
        });
    }

    /// The colour of the root's background, or else the body's, for what shows beyond the page.
    pub fn canvas(&self) -> Option<Color> {
        self.canvas
    }

    pub fn items(&self) -> &[DisplayItem] {
        &self.items
    }
    
    pub fn add_item(&mut self, item: DisplayItem) {
        match item {
            DisplayItem::PushTransform { matrix } => {
                let composed = match self.transforms.last() {
                    Some(enclosing) => transform::mul(*enclosing, matrix),
                    None => matrix,
                };
                self.transforms.push(composed);
            }
            DisplayItem::PopTransform => {
                self.transforms.pop();
            }
            _ => {}
        }
        self.items.push(item);
    }
}

/// The ids from the element \`id\` up to the document root, nearest first (\`id\` included),
/// or an empty list when \`id\` is not in \`root\`.
fn ancestry(root: &crate::dom::Node, id: usize) -> Vec<usize> {
    fn walk(node: &crate::dom::Node, id: usize, path: &mut Vec<usize>) -> bool {
        if node.id() == id {
            path.push(id);
            return true;
        }
        for child in node.children() {
            if walk(child, id, path) {
                path.push(node.id());
                return true;
            }
        }
        false
    }
    let mut path = Vec::new();
    if walk(root, id, &mut path) { path } else { Vec::new() }
}

/// The nodes for which the nearest declaration of one of `properties`, on the node or an
/// ancestor (they inherit), says `none`. Elements named in `tags` have `none` by default.
fn inheriting_none(root: &crate::dom::Node, cascade: &crate::css::style::Cascade, properties: &[&str], tags: &[&str]) -> std::collections::HashSet<usize> {
    let mut ignored = std::collections::HashSet::new();
    let declared: HashMap<usize, bool> = cascade
        .iter()
        .filter_map(|(id, declarations)| {
            let mut own = declarations.iter().rev().filter(|d| properties.contains(&d.property.as_str()));
            let last = own.clone().next()?;
            let value = own.find(|d| d.important).unwrap_or(last).value.css_text();
            // `auto` follows the parent.
            (value != "auto" || properties == ["pointer-events"]).then_some((*id, value == "none"))
        })
        .collect();
    if !tags.is_empty() || declared.values().any(|none| *none) {
        let mut stack = vec![(root, false)];
        while let Some((node, inherited)) = stack.pop() {
            let none = declared.get(&node.id()).copied().unwrap_or(inherited || tags.iter().any(|tag| node.is_element(tag)));
            if none {
                ignored.insert(node.id());
            }
            stack.extend(node.children().iter().map(|child| (child, none)));
        }
    }
    ignored
}
